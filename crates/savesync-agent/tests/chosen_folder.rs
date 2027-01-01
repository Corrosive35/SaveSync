use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use savesync_agent::custom;
use savesync_agent::detect::chosen::{self, ChosenFolder};
use savesync_agent::detect::shared::confirm;
use savesync_agent::detect::{Confidence, DetectedGame, Host, Manifest, ScanOptions, WindowsDirs, scan_remembering};
use savesync_agent::engine::{BackupOutcome, SkipReason};
use savesync_agent::restore::Blocker;
use savesync_agent::sync::{CheckReport, Checker, SyncMode, SyncOutcome, Syncer};
use savesync_core::api::GameSummary;
use savesync_core::save_location::LocationSource;
use savesync_core::{GameKey, SnapshotReason};
use savesync_server::RunningServer;

mod common;

use common::{Linked, SteamTree, add_shortcut, find, idle, link, sent, start_server, stop, versions, write_old};

const GAME: &str = "nonsteam:petit-jeu";
const APPID: u32 = 3_987_654_321;
const PATTERN: &str = "<winLocalAppData>/Studio/Petit Jeu";

/// Un raccourci Steam que le manifeste ne connaît pas.
struct Device {
    linked: Linked,
    tree: SteamTree,
    host: Host,
    game_dir: PathBuf,
    app_data: PathBuf,
    manifest: Manifest,
    max_files: usize,
    checker: Checker,
}

impl Device {
    async fn windows(server: &RunningServer) -> Self {
        let linked = link(server, "PC").await;
        let drive = linked.dir.path().join("C");
        let dirs = WindowsDirs::under_profile(&drive.join("Users/Ana"), &drive, "Ana");
        let tree = SteamTree::at(&drive.join("Program Files (x86)/Steam"), &dirs.profile);
        let game_dir = drive.join("Jeux/Petit Jeu");
        let app_data = dirs.local_app_data.clone();
        Self::with(linked, tree, Host::Windows(dirs), game_dir, app_data)
    }

    async fn proton(server: &RunningServer) -> Self {
        let linked = link(server, "Deck").await;
        let tree = SteamTree::new(&linked.dir.path().join("home"));
        let app_data = tree.prefix(APPID).join("pfx/drive_c/users/steamuser/AppData/Local");
        fs::create_dir_all(&app_data).unwrap();
        let game_dir = tree.home.join("Games/Petit Jeu");
        let host = tree.host();
        Self::with(linked, tree, host, game_dir, app_data)
    }

    fn with(linked: Linked, tree: SteamTree, host: Host, game_dir: PathBuf, app_data: PathBuf) -> Self {
        write_old(&game_dir.join("jeu.exe"), b"MZ");
        add_shortcut(&tree.root, APPID, "Petit Jeu", &game_dir.join("jeu.exe"));
        Self {
            linked,
            tree,
            host,
            game_dir,
            app_data,
            manifest: Manifest::from_yaml(b"Autre:\n  files: {}\n").unwrap().manifest,
            max_files: 10_000,
            checker: Checker::new(),
        }
    }

    fn folder(&self) -> PathBuf {
        self.app_data.join("Studio/Petit Jeu")
    }

    fn save(&self) -> PathBuf {
        self.folder().join("slot1.sav")
    }

    fn scan(&self) -> Vec<DetectedGame> {
        let mut options = ScanOptions::new(self.host.clone());
        options.steam_roots = Some(vec![self.tree.root.clone()]);
        options.launchers = Some(Default::default());
        options.manifest = Some(&self.manifest);
        options.max_files_per_game = self.max_files;
        options.custom_games = custom::list(&self.linked.state).unwrap();
        scan_remembering(options, &self.linked.state).games
    }

    fn game(&self) -> DetectedGame {
        find(&self.scan(), GAME).clone()
    }

    fn choose(&self, folder: &Path) -> ChosenFolder {
        let games = self.scan();
        chosen::choose(&self.linked.state, &self.host, &games, find(&games, GAME), folder, None).unwrap()
    }

    fn withdraw(&self, pattern: &str) {
        assert!(chosen::withdraw(&self.linked.state, &key(), pattern).unwrap());
    }

    fn syncer(&self) -> Syncer<'_> {
        Syncer::new(&self.linked.engine, self.host.clone(), idle()).with_lock_wait(Duration::from_secs(5))
    }

    async fn backup(&self, reason: SnapshotReason) -> BackupOutcome {
        self.linked.engine.backup(&self.game(), reason).await.unwrap()
    }

    async fn check(&mut self) -> CheckReport {
        let mut checker = std::mem::take(&mut self.checker);
        let report = checker
            .check(&self.syncer(), None, || async { Some(self.scan()) }, |_| false, |_| {})
            .await;
        self.checker = checker;
        assert!(report.error.is_none(), "{:?}", report.error);
        report
    }

    async fn summary(&self) -> GameSummary {
        self.linked.engine.client().game(&key()).await.unwrap().unwrap()
    }

    async fn head_paths(&self) -> Vec<String> {
        let head = self.summary().await.head.unwrap();
        let detail = self.linked.engine.client().snapshot(&key(), &head.id).await.unwrap();
        detail.manifest.entries.iter().map(|e| e.path.to_string()).collect()
    }
}

fn key() -> GameKey {
    GAME.parse().unwrap()
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn retrieved(report: &CheckReport) -> bool {
    matches!(report.outcomes.first(), Some((_, _, Ok(SyncOutcome::Retrieved(_)))))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_chosen_on_windows_is_found_again_under_proton() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut pc = Device::windows(&server).await;
    write_old(&pc.save(), b"partie du PC");
    assert!(
        pc.game().files.is_empty(),
        "aucune règle, aucune déduction sous Windows"
    );
    assert_eq!(pc.choose(&pc.folder()).pattern, PATTERN);
    sent(pc.backup(SnapshotReason::Auto).await);
    let shared = pc.summary().await.save_locations;
    assert_eq!(shared.len(), 1);
    assert_eq!(
        (shared[0].pattern.as_str(), shared[0].source),
        (PATTERN, LocationSource::User)
    );

    let mut deck = Device::proton(&server).await;
    let report = deck.check().await;
    assert!(
        matches!(&report.outcomes[0].2, Ok(SyncOutcome::Blocked(b)) if b == &[Blocker::UnknownLocations]),
        "{:?}",
        report.outcomes
    );
    assert!(!deck.save().exists(), "jamais mis en place sans accord");
    assert!(confirm(&deck.linked.state, &deck.host, &deck.scan(), &deck.game(), PATTERN).unwrap());
    assert!(retrieved(&deck.check().await));
    assert_eq!(read(&deck.save()), "partie du PC");

    write_old(&deck.save(), b"suite sur le Deck");
    sent(deck.backup(SnapshotReason::Auto).await);
    assert!(retrieved(&pc.check().await));
    assert_eq!(read(&pc.save()), "suite sur le Deck");
    assert!(!pc.summary().await.needs_review);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_holds_another_part_keeps_both() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = Device::windows(&server).await;
    write_old(&pc.save(), b"partie du PC");
    pc.choose(&pc.folder());
    sent(pc.backup(SnapshotReason::Auto).await);

    let deck = Device::proton(&server).await;
    write_old(&deck.save(), b"une tout autre partie");
    deck.choose(&deck.folder());
    let game = deck.game();
    let outcome = deck
        .syncer()
        .sync_game(&game, Some(&deck.summary().await), SyncMode::Requested)
        .await
        .unwrap();
    assert!(matches!(outcome, SyncOutcome::BothChanged), "{outcome:?}");
    assert_eq!(read(&deck.save()), "une tout autre partie");
    let version = sent(deck.backup(SnapshotReason::Manual).await);
    assert!(version.needs_review);
    assert_eq!(versions(&deck.linked, GAME).await.len(), 2);
    assert_eq!(read(&deck.save()), "une tout autre partie");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_withdrawn_folder_keeps_its_versions_and_its_files() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut pc = Device::windows(&server).await;
    write_old(&pc.save(), b"partie 1");
    let extra = pc.game_dir.join("Saves/monde.dat");
    write_old(&extra, b"monde 1");
    pc.choose(&pc.folder());
    pc.choose(&pc.game_dir.join("Saves"));
    sent(pc.backup(SnapshotReason::Auto).await);
    let both = ["<base>/Saves/monde.dat", "<winLocalAppData>/Studio/Petit Jeu/slot1.sav"];
    assert_eq!(pc.head_paths().await, both);

    pc.withdraw("<base>/Saves");
    assert_eq!(pc.game().files.len(), 1);
    assert!(pc.game().shared.to_confirm.is_empty(), "pas proposé à nouveau");
    assert!(matches!(pc.backup(SnapshotReason::Auto).await, BackupOutcome::UpToDate));
    write_old(&extra, b"monde 2");
    assert!(matches!(pc.backup(SnapshotReason::Auto).await, BackupOutcome::UpToDate));
    write_old(&pc.save(), b"partie 2");
    sent(pc.backup(SnapshotReason::Auto).await);
    assert_eq!(pc.head_paths().await, both, "le dossier retiré reste dans les versions");

    pc.withdraw(PATTERN);
    for _ in 0..3 {
        let game = pc.game();
        assert!(game.files.is_empty() && game.shared.released);
        let presence = pc.linked.state.presences().unwrap().remove(&key()).unwrap_or_default();
        assert!(!presence.missing(&game, true), "un retrait voulu n'est pas une perte");
    }
    for reason in [SnapshotReason::Auto, SnapshotReason::Manual] {
        assert!(matches!(
            pc.backup(reason).await,
            BackupOutcome::Skipped(SkipReason::NoSaves)
        ));
    }
    assert_eq!(pc.head_paths().await, both);
    assert_eq!(read(&pc.save()), "partie 2");

    let deck = Device::proton(&server).await;
    write_old(&deck.save(), b"partie 2");
    deck.choose(&deck.folder());
    deck.syncer()
        .sync_game(&deck.game(), Some(&deck.summary().await), SyncMode::Requested)
        .await
        .unwrap();
    write_old(&deck.save(), b"partie 3 du Deck");
    sent(deck.backup(SnapshotReason::Manual).await);
    pc.check().await;
    assert_eq!(read(&pc.save()), "partie 2", "un dossier retiré n'est plus écrit");

    pc.choose(&pc.folder());
    let game = pc.game();
    let outcome = pc
        .syncer()
        .sync_game(&game, Some(&pc.summary().await), SyncMode::Requested)
        .await
        .unwrap();
    assert!(
        matches!(outcome, SyncOutcome::Retrieved(_) | SyncOutcome::BothChanged),
        "{outcome:?}"
    );
    if matches!(outcome, SyncOutcome::BothChanged) {
        sent(pc.backup(SnapshotReason::Manual).await);
    }
    let kept = versions(&pc.linked, GAME).await.len();
    assert!(kept >= 3, "{kept}");
    assert_eq!(pc.head_paths().await, both);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_deduced_from_the_game_files_is_shared_then_confirmed() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = Device::windows(&server).await;
    let mut deck = Device::proton(&server).await;
    let low = |device: &Device| {
        device
            .app_data
            .with_file_name("LocalLow")
            .join("Studio/Petit Jeu/a.sav")
    };
    for device in [&pc, &deck] {
        write_old(&device.game_dir.join("jeu_Data/app.info"), b"Studio\nPetit Jeu");
    }
    write_old(&low(&pc), b"partie du PC");
    let game = pc.game();
    assert!(game.needs_confirmation());
    let deduced = game.shared.to_confirm.first().unwrap().pattern.clone();
    sent(pc.backup(SnapshotReason::Auto).await);
    assert!(
        pc.summary().await.save_locations.is_empty(),
        "une déduction se confirme d'abord ici"
    );
    assert!(confirm(&pc.linked.state, &pc.host, &pc.scan(), &game, &deduced).unwrap());
    write_old(&low(&pc), b"suite du PC");
    sent(pc.backup(SnapshotReason::Auto).await);

    let report = deck.check().await;
    assert!(
        matches!(&report.outcomes[0].2, Ok(SyncOutcome::Blocked(b)) if b == &[Blocker::UnknownLocations]),
        "{:?}",
        report.outcomes
    );
    assert!(!low(&deck).exists());
    let proposed = deck.game().shared.to_confirm.first().unwrap().pattern.clone();
    assert!(
        proposed.starts_with("<winLocalAppDataLow>/Studio/Petit Jeu/"),
        "{proposed}"
    );
    assert!(confirm(&deck.linked.state, &deck.host, &deck.scan(), &deck.game(), &proposed).unwrap());
    fs::create_dir_all(deck.app_data.with_file_name("LocalLow")).unwrap();
    assert!(retrieved(&deck.check().await));
    assert_eq!(read(&low(&deck)), "suite du PC");
    stop(server).await;
}

/// Le manifeste désigne un dossier où le jeu range aussi quantité d'autres fichiers.
const WIDE: &[u8] = b"Petit Jeu:\n  files:\n    \"<winLocalAppData>/Studio/Petit Jeu\":\n      tags:\n        - save\n";
const WIDE_FILES: [&str; 5] = [
    "Saves/slot1.sav",
    "monde/a.dat",
    "monde/b.dat",
    "monde/c.dat",
    "monde/d.dat",
];

fn fill_wide(device: &mut Device) {
    device.manifest = Manifest::from_yaml(WIDE).unwrap().manifest;
    for file in WIDE_FILES {
        write_old(&device.folder().join(file), file.as_bytes());
    }
}

fn wide_paths() -> Vec<String> {
    WIDE_FILES.iter().map(|file| format!("{PATTERN}/{file}")).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_chosen_for_a_game_with_too_many_files_replaces_what_was_found() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut pc = Device::windows(&server).await;
    fill_wide(&mut pc);
    pc.max_files = 3;
    assert!(pc.game().truncated);
    assert!(matches!(
        pc.backup(SnapshotReason::Manual).await,
        BackupOutcome::Skipped(SkipReason::TooManyFiles)
    ));

    let saves = pc.folder().join("Saves");
    pc.choose(&saves);
    let game = pc.game();
    assert!(!game.truncated);
    assert_eq!(game.files.len(), 1);
    sent(pc.backup(SnapshotReason::Auto).await);
    assert_eq!(pc.head_paths().await, wide_paths()[..1]);

    for n in 0..4 {
        write_old(&saves.join(format!("copies/{n}.sav")), b"copie");
    }
    write_old(&saves.join("profil/slot1.sav"), b"partie");
    assert!(pc.game().truncated, "le dossier choisi est devenu trop gros à son tour");
    pc.choose(&saves.join("profil"));
    let game = pc.game();
    assert!(!game.truncated);
    assert_eq!(game.files.len(), 1);
    assert_eq!(game.shared.chosen, [format!("{PATTERN}/Saves/profil")]);
    assert!(
        game.shared.to_confirm.is_empty(),
        "le dossier remplacé n'est pas proposé"
    );

    pc.withdraw(&format!("{PATTERN}/Saves/profil"));
    assert!(pc.game().truncated);
    assert!(matches!(
        pc.backup(SnapshotReason::Manual).await,
        BackupOutcome::Skipped(SkipReason::TooManyFiles)
    ));
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacing_folder_never_removes_the_other_files_of_a_version() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut deck = Device::proton(&server).await;
    let mut pc = Device::windows(&server).await;
    fill_wide(&mut deck);
    fill_wide(&mut pc);
    sent(deck.backup(SnapshotReason::Auto).await);
    assert_eq!(deck.head_paths().await, wide_paths());

    pc.max_files = 3;
    pc.choose(&pc.folder().join("Saves"));
    pc.syncer()
        .sync_game(&pc.game(), Some(&pc.summary().await), SyncMode::Requested)
        .await
        .unwrap();
    let [pc_slot, pc_world] = [&WIDE_FILES[0], &WIDE_FILES[1]].map(|file| pc.folder().join(file));
    let [deck_slot, deck_world] = [&WIDE_FILES[0], &WIDE_FILES[1]].map(|file| deck.folder().join(file));
    write_old(&pc_slot, b"suite du PC");
    fs::remove_file(&pc_world).unwrap();
    sent(pc.backup(SnapshotReason::Auto).await);
    assert!(!pc.summary().await.needs_review);
    assert_eq!(pc.head_paths().await, wide_paths(), "le reste est gardé tel quel");

    assert!(retrieved(&deck.check().await));
    assert_eq!(read(&deck_slot), "suite du PC");
    assert_eq!(read(&deck_world), WIDE_FILES[1]);

    write_old(&deck_world, b"monde du Deck");
    sent(deck.backup(SnapshotReason::Auto).await);
    pc.check().await;
    assert!(!pc_world.exists(), "rien n'est écrit hors du dossier choisi");
    assert!(matches!(pc.backup(SnapshotReason::Auto).await, BackupOutcome::UpToDate));

    pc.max_files = 10_000;
    assert_eq!(
        pc.game().files.len(),
        1,
        "le choix ne dépend plus du nombre de fichiers"
    );
    pc.withdraw(&format!("{PATTERN}/Saves"));
    write_old(&pc_slot, b"encore une suite du PC");
    pc.backup(SnapshotReason::Auto).await;
    assert_eq!(
        pc.head_paths().await,
        wide_paths(),
        "un fichier jamais mis en place ici n'y a pas été supprimé"
    );
    stop(server).await;
}

fn nothing_followed(device: &Device) {
    for _ in 0..3 {
        let game = device.game();
        assert!(game.files.is_empty(), "{:?}", game.files);
        assert!(game.shared.to_confirm.is_empty(), "{:?}", game.shared.to_confirm);
        assert!(game.shared.released);
        let presence = device.linked.state.presences().unwrap().remove(&key());
        assert!(
            !presence.unwrap_or_default().missing(&game, true),
            "un retrait n'est pas une perte"
        );
    }
}

async fn nothing_sent(device: &Device) {
    for reason in [SnapshotReason::Auto, SnapshotReason::Manual] {
        let outcome = device.backup(reason).await;
        assert!(
            matches!(outcome, BackupOutcome::Skipped(SkipReason::NoSaves)),
            "{outcome:?}"
        );
    }
}

/// Un indice dans les fichiers du jeu mène à son dossier sous `LocalLow`.
fn hinted(device: &Device) -> PathBuf {
    write_old(&device.game_dir.join("jeu_Data/app.info"), b"Studio\nPetit Jeu");
    device.app_data.with_file_name("LocalLow").join("Studio/Petit Jeu")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deduced_folder_once_withdrawn_is_no_longer_sent() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = Device::windows(&server).await;
    let folder = hinted(&pc);
    write_old(&folder.join("a.sav"), b"partie 1");
    let game = pc.game();
    let deduced = game.shared.to_confirm.first().unwrap().pattern.clone();
    assert!(confirm(&pc.linked.state, &pc.host, &pc.scan(), &game, &deduced).unwrap());
    sent(pc.backup(SnapshotReason::Auto).await);
    let before = pc.head_paths().await;

    pc.withdraw(&deduced);
    write_old(&folder.join("a.sav"), b"partie 2");
    write_old(&folder.join("b.dat"), b"tout le dossier est retire");
    nothing_followed(&pc);
    nothing_sent(&pc).await;
    assert_eq!(pc.head_paths().await, before);
    assert_eq!(versions(&pc.linked, GAME).await.len(), 1);

    pc.choose(&folder);
    let game = pc.game();
    assert_eq!(game.files.len() + game.shared.joining.len(), 2, "choisi à nouveau");
    sent(pc.backup(SnapshotReason::Manual).await);
    assert_eq!(pc.head_paths().await.len(), 2);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_withdrawn_under_proton_is_neither_sent_nor_written() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut deck = Device::proton(&server).await;
    write_old(&deck.save(), b"partie 1");
    deck.choose(&deck.folder());
    sent(deck.backup(SnapshotReason::Auto).await);
    let pc = Device::windows(&server).await;
    write_old(&pc.save(), b"partie 1");
    pc.choose(&pc.folder());
    pc.syncer()
        .sync_game(&pc.game(), Some(&pc.summary().await), SyncMode::Requested)
        .await
        .unwrap();

    deck.withdraw(PATTERN);
    write_old(&deck.save(), b"partie 2 du Deck");
    nothing_followed(&deck);
    nothing_sent(&deck).await;

    write_old(&pc.save(), b"partie 2 du PC");
    sent(pc.backup(SnapshotReason::Auto).await);
    deck.check().await;
    assert_eq!(read(&deck.save()), "partie 2 du Deck");
    fs::remove_dir_all(deck.folder()).unwrap();
    deck.check().await;
    assert!(!deck.folder().exists(), "jamais remis en place");
    nothing_followed(&deck);
    assert_eq!(deck.head_paths().await, [format!("{PATTERN}/slot1.sav")]);

    write_old(&deck.save(), b"partie 3 du Deck");
    deck.choose(&deck.folder());
    let game = deck.game();
    assert_eq!(game.files.len() + game.shared.joining.len(), 1, "choisi à nouveau");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_only_deduced_goes_to_the_game_added_by_hand() {
    for windows in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let server = start_server(&root.path().join("data"), None).await;
        let mut device = if windows {
            Device::windows(&server).await
        } else {
            Device::proton(&server).await
        };
        let folder = hinted(&device);
        write_old(&folder.join("a.sav"), b"partie 1");
        sent(device.backup(SnapshotReason::Auto).await);
        let before = device.head_paths().await;
        device.scan();

        let by_hand: GameKey = "custom:0190b5a1-4f1c-7c3e-8d2a-1b2c3d4e5f60".parse().unwrap();
        custom::associate(
            &device.linked.state,
            &device.host,
            &by_hand,
            "Petit Jeu a part",
            &folder,
            &device.scan(),
        )
        .unwrap();
        for _ in 0..3 {
            let games = device.scan();
            let followed: Vec<&DetectedGame> = games.iter().filter(|g| !g.files.is_empty()).collect();
            assert_eq!(followed.len(), 1);
            assert_eq!(followed[0].key, by_hand);
        }
        nothing_followed(&device);
        write_old(&folder.join("a.sav"), b"partie 2");
        nothing_sent(&device).await;
        device.check().await;
        assert_eq!(read(&folder.join("a.sav")), "partie 2", "rien n'est remis");
        assert_eq!(device.head_paths().await, before);
        assert_eq!(versions(&device.linked, GAME).await.len(), 1);
        stop(server).await;
    }
}

fn followers(device: &Device, save: &Path) -> Vec<String> {
    let games = device.scan();
    let follows = |g: &&DetectedGame| g.files.iter().any(|f| f.path.file_name() == save.file_name());
    games.iter().filter(follows).map(|g| g.name.clone()).collect()
}

/// Le jeu suit déjà ces saves par déduction : seul leur propre dossier peut passer à un autre jeu.
async fn only_the_save_folder_changes_hands(device: &Device, save: &Path, too_wide: &[PathBuf]) {
    sent(device.backup(SnapshotReason::Auto).await);
    device.scan();
    assert_eq!(followers(device, save), ["Petit Jeu"]);
    let add = |folder: &Path| {
        let games = device.scan();
        custom::add(&device.linked.state, &device.host, "A part", folder, &[], &games)
    };
    for folder in too_wide {
        let refused = add(folder).unwrap_err().to_string();
        assert_eq!(
            refused, "ce dossier est déjà sauvegardé pour « Petit Jeu »",
            "{folder:?}"
        );
        assert_eq!(followers(device, save), ["Petit Jeu"]);
    }
    add(save.parent().unwrap()).unwrap();
    for _ in 0..3 {
        assert_eq!(followers(device, save), ["A part"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_whole_game_folder_is_refused_when_its_saves_are_already_followed() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = Device::windows(&server).await;
    write_old(&pc.game_dir.join("js/rpg_core.js"), b"//");
    let save = pc.game_dir.join("save/file1.rpgsave");
    write_old(&save, b"partie 1");
    only_the_save_folder_changes_hands(&pc, &save, std::slice::from_ref(&pc.game_dir)).await;
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_root_of_the_prefix_is_refused_when_its_saves_are_already_followed() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let deck = Device::proton(&server).await;
    write_old(&deck.save(), b"partie 1");
    let local = deck.app_data.clone();
    let around = local.parent().unwrap().to_path_buf();
    only_the_save_folder_changes_hands(&deck, &deck.save(), &[local, around]).await;
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_known_or_chosen_for_a_game_is_refused_to_another() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let refused = |device: &Device, folder: &Path| {
        let name = "Petit Jeu a part";
        let games = device.scan();
        let error = custom::add(&device.linked.state, &device.host, name, folder, &[], &games).unwrap_err();
        assert_eq!(error.to_string(), "ce dossier est déjà sauvegardé pour « Petit Jeu »");
    };
    let mut pc = Device::windows(&server).await;
    let folder = hinted(&pc);
    write_old(&folder.join("a.sav"), b"partie 1");
    let game = pc.game();
    let deduced = game.shared.to_confirm.first().unwrap().pattern.clone();
    assert!(confirm(&pc.linked.state, &pc.host, &pc.scan(), &game, &deduced).unwrap());
    refused(&pc, &folder);

    write_old(&pc.save(), b"partie 1");
    pc.choose(&pc.folder());
    refused(&pc, &pc.folder());
    pc.withdraw(PATTERN);
    pc.manifest = Manifest::from_yaml(WIDE).unwrap().manifest;
    refused(&pc, &pc.folder());
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deduced_folder_withdrawn_leaves_nothing_to_check() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = Device::windows(&server).await;
    let folder = hinted(&pc);
    write_old(&folder.join("a.sav"), b"partie 1");
    let game = pc.game();
    assert!(game.needs_confirmation());
    let deduced = game.shared.to_confirm.first().unwrap().pattern.clone();
    assert!(confirm(&pc.linked.state, &pc.host, &pc.scan(), &game, &deduced).unwrap());
    write_old(&pc.save(), b"autre dossier");
    pc.choose(&pc.folder());
    sent(pc.backup(SnapshotReason::Auto).await);
    let before = pc.head_paths().await;

    pc.withdraw(&deduced);
    write_old(&folder.join("a.sav"), b"partie 2");
    write_old(&pc.save(), b"autre dossier, suite");
    let game = pc.game();
    assert_eq!(game.confidence, Confidence::Confirmed);
    assert!(!game.needs_confirmation() && game.shared.to_confirm.is_empty());
    sent(pc.backup(SnapshotReason::Auto).await);
    assert_eq!(pc.head_paths().await, before, "le dossier retiré reste dans la version");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proposed_place_already_used_by_another_game_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = Device::windows(&server).await;
    write_old(&pc.save(), b"partie du PC");
    pc.choose(&pc.folder());
    sent(pc.backup(SnapshotReason::Auto).await);

    let mut deck = Device::proton(&server).await;
    deck.check().await;
    let game = deck.game();
    assert_eq!(game.shared.to_confirm.len(), 1);
    fs::create_dir_all(deck.folder()).unwrap();
    custom::add(&deck.linked.state, &deck.host, "Un autre", &deck.folder(), &[], &[]).unwrap();
    let refused = confirm(&deck.linked.state, &deck.host, &deck.scan(), &game, PATTERN).unwrap_err();
    assert_eq!(refused.to_string(), "ce dossier est déjà sauvegardé pour « Un autre »");
    assert!(deck.game().shared.chosen.is_empty());
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_withdrawn_folder_known_by_a_rule_is_said_to_be_still_saved() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    for mut device in [Device::windows(&server).await, Device::proton(&server).await] {
        write_old(&device.save(), b"partie 1");
        device.choose(&device.folder());
        assert!(
            device.game().shared.kept.is_empty(),
            "seul le choix le fait sauvegarder"
        );

        // Le manifeste apprend ce jeu après coup.
        device.manifest = Manifest::from_yaml(WIDE).unwrap().manifest;
        assert!(device.game().shared.kept.contains(PATTERN));
        device.withdraw(PATTERN);
        let game = device.game();
        assert_eq!(game.files.len(), 1);
        assert!(game.shared.chosen.is_empty() && game.shared.kept.contains(PATTERN));
        write_old(&device.save(), b"partie 2");
        device.backup(SnapshotReason::Manual).await;
        assert!(matches!(
            device.backup(SnapshotReason::Manual).await,
            BackupOutcome::UpToDate
        ));
        let games = device.scan();
        let again = chosen::check(
            &device.linked.state,
            &device.host,
            &games,
            find(&games, GAME),
            &device.folder(),
        );
        assert_eq!(
            again.unwrap_err().to_string(),
            "ce dossier est déjà sauvegardé pour ce jeu"
        );

        device.max_files = 0;
        assert!(device.game().truncated);
        assert!(
            device.game().shared.kept.is_empty(),
            "trop de fichiers : rien n'est sauvegardé"
        );
    }
    stop(server).await;
}

fn asked(device: &Device) -> Vec<String> {
    device
        .game()
        .shared
        .to_confirm
        .iter()
        .map(|p| p.pattern.clone())
        .collect()
}

fn followed(device: &Device) -> Vec<String> {
    device.game().files.iter().map(|f| f.logical.to_string()).collect()
}

fn refuse(device: &Device, pattern: &str) {
    let game = device.game();
    let refused = tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(chosen::refuse(&device.linked.state, &game, pattern))
    });
    assert!(refused.unwrap(), "{pattern} n'est plus à confirmer");
}

fn card(device: &Device, suffix: &str) -> String {
    let asked = asked(device);
    asked
        .iter()
        .find(|p| p.ends_with(suffix))
        .unwrap_or_else(|| panic!("aucune carte {suffix} : {asked:?}"))
        .clone()
}

fn kept_and_asked(device: &Device, refused: &str, save: &str, save_card: &str) {
    let asked = asked(device);
    assert!(!asked.iter().any(|p| p == refused), "{asked:?}");
    assert!(asked.iter().any(|p| p == save_card), "{asked:?}");
    assert!(followed(device).iter().any(|p| p == save), "{:?}", followed(device));
}

async fn server_has_nothing(device: &Device) -> bool {
    let list = device
        .linked
        .engine
        .client()
        .snapshots(&key(), &Default::default())
        .await;
    match list {
        Ok(list) => list.snapshots.is_empty(),
        Err(_) => true,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_pattern_leaves_its_neighbours_followed_and_to_confirm() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    const LOW: &str = "<winLocalAppDataLow>/Studio/Petit Jeu";

    let pc = Device::windows(&server).await;
    let folder = hinted(&pc);
    write_old(&folder.join("Autre/cache.dat"), b"cache");
    write_old(&folder.join("Saves/slot1.sav"), b"partie");
    let refused = card(&pc, "Autre/*.dat");
    refuse(&pc, &refused);
    kept_and_asked(
        &pc,
        &refused,
        &format!("{LOW}/Saves/slot1.sav"),
        &format!("{LOW}/Saves/*.sav"),
    );

    let deck = Device::proton(&server).await;
    write_old(&deck.app_data.join("Studio/stats.dat"), b"autre");
    write_old(&deck.save(), b"partie");
    let refused = card(&deck, "Studio/*.dat");
    refuse(&deck, &refused);
    kept_and_asked(
        &deck,
        &refused,
        &format!("{PATTERN}/slot1.sav"),
        &format!("{PATTERN}/*.sav"),
    );

    let pc = Device::windows(&server).await;
    let folder = hinted(&pc);
    write_old(&folder.join("cache.dat"), b"cache");
    write_old(&folder.join("slot1.sav"), b"partie");
    let games = pc.scan();
    let good = card(&pc, "*.sav");
    assert!(confirm(&pc.linked.state, &pc.host, &games, find(&games, GAME), &good).unwrap());
    let bad = card(&pc, "*.dat");
    refuse(&pc, &bad);
    assert!(asked(&pc).is_empty(), "{:?}", asked(&pc));
    assert_eq!(followed(&pc), [format!("{LOW}/slot1.sav")]);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_backup_prepared_before_a_refusal_leaves_the_refused_files_out() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let server = start_server(&data, None).await;
    let bind = server.local_addr;

    let pc = Device::windows(&server).await;
    write_old(&hinted(&pc).join("impots.dat"), b"prive");
    let before = pc.game();
    refuse(&pc, &card(&pc, "*.dat"));
    let outcome = pc.linked.engine.backup(&before, SnapshotReason::Auto).await.unwrap();
    assert!(
        matches!(outcome, BackupOutcome::Skipped(SkipReason::NoSaves)),
        "{outcome:?}"
    );
    assert!(server_has_nothing(&pc).await);

    let pc = Device::windows(&server).await;
    write_old(&hinted(&pc).join("impots.dat"), b"prive, hors ligne");
    let before = pc.game();
    stop(server).await;
    refuse(&pc, &card(&pc, "*.dat"));
    let outcome = pc.linked.engine.backup(&before, SnapshotReason::Manual).await.unwrap();
    assert!(
        matches!(outcome, BackupOutcome::Skipped(SkipReason::NoSaves)),
        "{outcome:?}"
    );
    assert_eq!(pc.linked.state.queue_len().unwrap(), 0);
    let server = start_server(&data, Some(bind)).await;
    assert!(pc.linked.engine.flush_queue().await.unwrap().sent.is_empty());
    assert!(server_has_nothing(&pc).await);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_keeps_the_steps_played_offline() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let server = start_server(&data, None).await;
    let bind = server.local_addr;
    let pc = Device::windows(&server).await;
    let folder = hinted(&pc);
    let good = pc.folder();
    write_old(&good.join("slot1.sav"), b"bonne 0");
    pc.choose(&good);
    write_old(&folder.join("impots.dat"), b"prive");
    sent(pc.backup(SnapshotReason::Auto).await);
    stop(server).await;
    for step in 1..=3 {
        write_old(
            &good.join("slot1.sav"),
            format!("bonne {step}{}", "+".repeat(step)).as_bytes(),
        );
        let _ = pc.backup(SnapshotReason::Auto).await;
    }
    assert_eq!(pc.linked.state.queue_len().unwrap(), 3);
    refuse(&pc, &card(&pc, "*.dat"));
    assert_eq!(pc.linked.state.queue_len().unwrap(), 3, "la file ne bouge pas");

    let server = start_server(&data, Some(bind)).await;
    assert_eq!(pc.linked.engine.flush_queue().await.unwrap().sent.len(), 3);
    let _ = pc.backup(SnapshotReason::Auto).await;
    let mut sizes = Vec::new();
    for version in versions(&pc.linked, GAME).await {
        let detail = pc.linked.engine.client().snapshot(&key(), &version.id).await.unwrap();
        let entries = detail.manifest.entries.iter();
        sizes.extend(
            entries
                .filter(|e| e.path.as_str().ends_with("slot1.sav"))
                .map(|e| e.size),
        );
    }
    sizes.sort_unstable();
    assert_eq!(sizes, [7, 8, 9, 10]);
    assert_eq!(read(&good.join("slot1.sav")), "bonne 3+++");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_played_offline_reaches_the_server_after_a_refusal() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let server = start_server(&data, None).await;
    let bind = server.local_addr;
    let pc = Device::windows(&server).await;
    let folder = hinted(&pc);
    write_old(&folder.join("journal.dat"), b"journal");
    write_old(&folder.join("slot1.sav"), b"partie en ligne");
    sent(pc.backup(SnapshotReason::Auto).await);
    stop(server).await;
    write_old(&folder.join("slot1.sav"), b"partie hors ligne");
    let _ = pc.backup(SnapshotReason::Auto).await;
    assert_eq!(pc.linked.state.queue_len().unwrap(), 1);
    refuse(&pc, &card(&pc, "*.dat"));
    assert_eq!(pc.linked.state.queue_len().unwrap(), 1);
    assert!(followed(&pc).iter().any(|p| p.ends_with("slot1.sav")));

    let server = start_server(&data, Some(bind)).await;
    assert_eq!(pc.linked.engine.flush_queue().await.unwrap().sent.len(), 1);
    let head = pc.summary().await.head.unwrap();
    let detail = pc.linked.engine.client().snapshot(&key(), &head.id).await.unwrap();
    let slot = detail
        .manifest
        .entries
        .iter()
        .find(|e| e.path.as_str().ends_with("slot1.sav"));
    assert_eq!(slot.unwrap().size, "partie hors ligne".len() as u64);
    stop(server).await;
}

async fn head_sizes(device: &Device) -> Vec<(String, u64)> {
    let head = device.summary().await.head.unwrap();
    let detail = device.linked.engine.client().snapshot(&key(), &head.id).await.unwrap();
    let entries = detail.manifest.entries.iter();
    entries.map(|e| (e.path.file_name().to_owned(), e.size)).collect()
}

fn confirm_all(device: &Device) {
    let games = device.scan();
    for card in asked(device) {
        assert!(confirm(&device.linked.state, &device.host, &games, find(&games, GAME), &card).unwrap());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_place_confirmed_elsewhere_and_refused_here_stays_on_the_other_device() {
    const PART: &str = "vraie partie de B";
    for listed_before in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let server = start_server(&root.path().join("data"), None).await;
        let mut b = Device::windows(&server).await;
        let theirs = hinted(&b);
        write_old(&theirs.join("slot1.sav"), PART.as_bytes());
        write_old(&theirs.join("profil.dat"), b"profil 1");
        confirm_all(&b);
        sent(b.backup(SnapshotReason::Manual).await);

        let mut a = Device::windows(&server).await;
        let mine = hinted(&a);
        write_old(&mine.join("slot1.sav"), PART.as_bytes());
        write_old(&mine.join("profil.dat"), b"profil 1");
        for _ in 0..3 {
            a.check().await;
            let _ = a.backup(SnapshotReason::Auto).await;
        }
        write_old(&mine.join("profil.dat"), b"profil 2, plus long");
        let before = a.game();
        refuse(&a, &card(&a, "*.sav"));
        let game = if listed_before { before } else { a.game() };
        sent(a.linked.engine.backup(&game, SnapshotReason::Manual).await.unwrap());
        let head = head_sizes(&a).await;
        assert!(head.contains(&("slot1.sav".to_owned(), PART.len() as u64)), "{head:?}");
        assert!(head.contains(&("profil.dat".to_owned(), 19)), "{head:?}");

        b.check().await;
        assert_eq!(read(&theirs.join("slot1.sav")), PART);
        assert!(!b.summary().await.needs_review);
        stop(server).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_file_waiting_to_join_is_never_sent() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut b = Device::windows(&server).await;
    let theirs = hinted(&b);
    write_old(&theirs.join("slot1.sav"), b"partie de B");
    confirm_all(&b);
    sent(b.backup(SnapshotReason::Manual).await);

    let mut a = Device::windows(&server).await;
    let other = a.app_data.join("Ailleurs");
    write_old(&other.join("autre.sav"), b"partie d'ici");
    a.choose(&other);
    for _ in 0..3 {
        a.check().await;
        let _ = a.backup(SnapshotReason::Auto).await;
    }
    let mine = hinted(&a);
    write_old(&mine.join("slot1.sav"), b"prive de A, plus long");
    let before = a.game();
    let here: Vec<String> = before
        .shared
        .to_confirm
        .iter()
        .filter(|c| c.found_here)
        .map(|c| c.pattern.clone())
        .collect();
    assert!(!here.is_empty());
    for card in &here {
        refuse(&a, card);
    }
    let _ = a.linked.engine.backup(&before, SnapshotReason::Manual).await.unwrap();
    let head = head_sizes(&a).await;
    assert!(!head.contains(&("slot1.sav".to_owned(), 21)), "{head:?}");

    for _ in 0..3 {
        b.check().await;
        let _ = b.backup(SnapshotReason::Auto).await;
    }
    assert_eq!(read(&theirs.join("slot1.sav")), "partie de B");
    assert_eq!(read(&mine.join("slot1.sav")), "prive de A, plus long");
    assert!(!b.summary().await.needs_review);
    let head = head_sizes(&b).await;
    assert!(head.contains(&("slot1.sav".to_owned(), 11)), "{head:?}");
    stop(server).await;
}
