use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use savesync_agent::detect::{DetectedGame, Host, Manifest, ScanOptions, WindowsDirs, install_fingerprint, scan};
use savesync_agent::engine::watch::GameProbe;
use savesync_agent::engine::{BackupOutcome, SkipReason};
#[cfg(unix)]
use savesync_agent::launch::{self, LaunchRequest, Launcher};
use savesync_agent::restore::{self, Blocker, RestoreError};
use savesync_agent::state::{AsideKind, LocalState, ServerLink};
use savesync_agent::sync::aside::{LABEL_TAKEN, found_label};
use savesync_agent::sync::{CheckReport, Checker, Hold, Step, SyncMode, SyncOutcome, Syncer, note_installed};
use savesync_core::api::SnapshotSummary;
use savesync_core::{GameKey, SnapshotReason, UnixMillis};

mod common;

use common::{
    ACCOUNT, ADMIN_KEY, Linked, STEAM_ID64_BASE, SteamTree, find, idle, link, link_new, manifest, sent, start_server,
    stop, versions, write_old,
};

const CELESTE: &str = "steam:504230";
const HADES: &str = "steam:1145360";
const KNIGHT: &str = "steam:367520";
const DAY: Duration = Duration::from_secs(24 * 3600);

fn key(text: &str) -> GameKey {
    text.parse().unwrap()
}

/// Comme les restes d'une ancienne installation : la date de modification d'il y a quelques jours est gardée.
fn write_aged(path: &Path, content: &[u8], age: Duration) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - age).unwrap();
}

/// Steam sous Windows, sur un disque factice : `C:\Program Files (x86)\Steam` et `C:\Users\Ana`.
struct WinTree {
    root: PathBuf,
    dirs: WindowsDirs,
}

impl WinTree {
    fn new(drive: &Path) -> Self {
        let root = drive.join("Program Files (x86)/Steam");
        fs::create_dir_all(root.join("steamapps")).unwrap();
        write_old(&root.join("appcache/appinfo.vdf"), &common::EMPTY_APPINFO);
        let users = format!(
            "\"users\"\n{{\n\t\"{}\"\n\t{{\n\t\t\"AccountName\"\t\t\"ana\"\n\t\t\"MostRecent\"\t\t\"1\"\n\t}}\n}}\n",
            STEAM_ID64_BASE + u64::from(ACCOUNT)
        );
        write_old(&root.join("config/loginusers.vdf"), users.as_bytes());
        fs::create_dir_all(root.join(format!("userdata/{ACCOUNT}"))).unwrap();
        let dirs = WindowsDirs::under_profile(&drive.join("Users/Ana"), drive, "Ana");
        Self { root, dirs }
    }

    fn game(&self, appid: u32, name: &str) {
        let acf = format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{appid}\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{name}\"\n\t\
             \"StateFlags\"\t\t\"4\"\n}}\n"
        );
        write_old(
            &self.root.join(format!("steamapps/appmanifest_{appid}.acf")),
            acf.as_bytes(),
        );
        fs::create_dir_all(self.root.join("steamapps/common").join(name)).unwrap();
    }

    fn host(&self) -> Host {
        Host::Windows(self.dirs.clone())
    }

    fn scan(&self, manifest: &Manifest) -> Vec<DetectedGame> {
        let mut options = ScanOptions::new(self.host());
        options.steam_roots = Some(vec![self.root.clone()]);
        options.manifest = Some(manifest);
        scan(&options).games
    }
}

async fn check_on(
    linked: &Linked,
    host: Host,
    root: &Path,
    games: impl Fn() -> Vec<DetectedGame>,
    checker: &mut Checker,
    probe: Box<dyn GameProbe>,
) -> CheckReport {
    let syncer = Syncer::new(&linked.engine, host.clone(), probe).with_lock_wait(Duration::from_secs(5));
    let fingerprint = install_fingerprint(&host, Some(std::slice::from_ref(&root.to_path_buf())));
    checker
        .check(
            &syncer,
            Some(fingerprint),
            || async { Some(games()) },
            |_| false,
            |_| {},
        )
        .await
}

async fn check_win(linked: &Linked, tree: &WinTree, checker: &mut Checker) -> CheckReport {
    let manifest = manifest();
    check_on(
        linked,
        tree.host(),
        &tree.root,
        || tree.scan(&manifest),
        checker,
        idle(),
    )
    .await
}

async fn check(linked: &Linked, tree: &SteamTree, checker: &mut Checker) -> CheckReport {
    let manifest = manifest();
    check_on(
        linked,
        tree.host(),
        &tree.root,
        || tree.scan(&manifest),
        checker,
        idle(),
    )
    .await
}

fn only(report: &CheckReport) -> &Result<SyncOutcome, RestoreError> {
    assert_eq!(report.outcomes.len(), 1, "{:?}", report.outcomes);
    &report.outcomes[0].2
}

async fn head(linked: &Linked, game: &str) -> SnapshotSummary {
    linked
        .engine
        .client()
        .game(&key(game))
        .await
        .unwrap()
        .unwrap()
        .head
        .unwrap()
}

async fn needs_review(linked: &Linked, game: &str) -> bool {
    linked
        .engine
        .client()
        .game(&key(game))
        .await
        .unwrap()
        .unwrap()
        .needs_review
}

/// Une partie de Celeste sous Proton sur « Bazzite » : `<winLocalAppData>/Celeste/Saves`.
async fn bazzite_part(server: &savesync_server::RunningServer, root: &Path) -> (Linked, SteamTree) {
    let bazzite = link(server, "Bazzite").await;
    let tree = SteamTree::new(&root.join("bazzite"));
    tree.game(504230, "Celeste");
    let compat = tree.prefix(504230);
    let saves = compat.join("pfx/drive_c/users/steamuser/AppData/Local/Celeste/Saves");
    write_old(&saves.join("0.celeste"), b"partie de Bazzite");
    write_old(&saves.join("1.celeste"), b"chapitre 2 de Bazzite");
    let games = tree.scan(&manifest());
    sent(
        bazzite
            .engine
            .backup(find(&games, CELESTE), SnapshotReason::Manual)
            .await
            .unwrap(),
    );
    (bazzite, tree)
}

fn windows_saves(tree: &WinTree) -> PathBuf {
    tree.dirs.local_app_data.join("Celeste/Saves")
}

/// Le PC Windows garde les fichiers d'une ancienne installation ; Celeste vient d'y être installé, pas lancé.
async fn crimson_desert(
    root: &Path,
) -> (
    savesync_server::RunningServer,
    Linked,
    SteamTree,
    Linked,
    WinTree,
    Checker,
) {
    let server = start_server(&root.join("data"), None).await;
    let (bazzite, bazzite_tree) = bazzite_part(&server, root).await;
    let pc = link(&server, "PC Bureau").await;
    let tree = WinTree::new(&pc.dir.path().join("C"));
    write_aged(
        &windows_saves(&tree).join("0.celeste"),
        b"ancienne installation",
        3 * DAY,
    );
    write_aged(&windows_saves(&tree).join("vieux.celeste"), b"vieille partie", 4 * DAY);
    let mut checker = Checker::new();
    let before = check_win(&pc, &tree, &mut checker).await;
    assert!(
        before.outcomes.is_empty(),
        "pas encore installé : {:?}",
        before.outcomes
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    tree.game(504230, "Celeste");
    (server, bazzite, bazzite_tree, pc, tree, checker)
}

#[tokio::test(flavor = "multi_thread")]
async fn leftovers_of_an_old_installation_are_set_aside_and_the_server_part_put_in_place() {
    let root = tempfile::tempdir().unwrap();
    let (server, bazzite, bazzite_tree, pc, tree, mut checker) = crimson_desert(root.path()).await;
    let head_before = head(&pc, CELESTE).await;

    let games = tree.scan(&manifest());
    checker.saw_appeared(note_installed(&pc.state, &games).unwrap());
    assert_eq!(
        pc.engine
            .backup(find(&games, CELESTE), SnapshotReason::Auto)
            .await
            .unwrap(),
        BackupOutcome::Skipped(SkipReason::Examining),
        "sans base face à une tête : la vérification décide, pas d'envoi en conflit"
    );
    assert_eq!(versions(&pc, CELESTE).await.len(), 1);

    let report = check_win(&pc, &tree, &mut checker).await;
    let Ok(SyncOutcome::Retrieved(done)) = only(&report) else {
        panic!("mise de côté puis récupération attendues : {:?}", report.outcomes);
    };
    let aside = done.aside.clone().expect("mise de côté");
    assert_eq!(aside.kind, AsideKind::Leftovers);
    assert_eq!(done.from_device.as_deref(), Some("Bazzite"));

    let list = versions(&pc, CELESTE).await;
    assert_eq!(list.len(), 2, "seule la mise de côté s'ajoute");
    let kept = list.iter().find(|v| v.id == aside.version.id).unwrap();
    assert_eq!(kept.reason, SnapshotReason::PreRestore);
    assert_eq!(kept.label.as_deref(), Some("Fichiers trouvés sur PC Bureau"));
    assert!(kept.parent.is_none(), "sans parent : la tête ne bouge pas");
    assert!(!kept.pinned, "laissée à la rétention");
    assert_eq!(kept.device_name.as_deref(), Some("PC Bureau"));
    assert_eq!(head(&pc, CELESTE).await.id, head_before.id, "tête du serveur inchangée");
    assert!(!needs_review(&pc, CELESTE).await, "pas d'« À vérifier »");

    let saves = windows_saves(&tree);
    assert_eq!(fs::read(saves.join("0.celeste")).unwrap(), b"partie de Bazzite");
    assert_eq!(fs::read(saves.join("1.celeste")).unwrap(), b"chapitre 2 de Bazzite");
    assert!(!saves.join("vieux.celeste").exists(), "reste absent de la tête retiré");
    let base = pc.state.head(&key(CELESTE)).unwrap().unwrap();
    assert_eq!(base.snapshot_id, head_before.id, "base = tête");

    let set = pc.state.set_aside(&key(CELESTE)).unwrap().unwrap();
    assert_eq!(
        (set.snapshot_id, set.kind),
        (Some(aside.version.id), AsideKind::Leftovers)
    );
    let year = (set.until_ms - UnixMillis::now().0) / 86_400_000;
    assert!((364..=365).contains(&year), "{year} jours");
    let three_days = UnixMillis::now().0 - set.files_modified_ms.unwrap();
    assert!((3 * 86_400_000 - 60_000..3 * 86_400_000 + 60_000).contains(&three_days));
    let mut copy: Vec<(String, Vec<u8>)> = restore::aside_entries(set.copy.as_deref().unwrap())
        .unwrap()
        .into_iter()
        .map(|(entry, path)| (entry.path.file_name().to_owned(), fs::read(path).unwrap()))
        .collect();
    copy.sort();
    assert_eq!(
        copy,
        [
            ("0.celeste".to_owned(), b"ancienne installation".to_vec()),
            ("vieux.celeste".to_owned(), b"vieille partie".to_vec())
        ],
        "tous les fichiers trouvés, dans la copie d'un an"
    );
    let games = tree.scan(&manifest());
    assert_eq!(
        pc.engine
            .backup(find(&games, CELESTE), SnapshotReason::Auto)
            .await
            .unwrap(),
        BackupOutcome::UpToDate
    );
    let _ = (bazzite, bazzite_tree);
    stop(server).await;
}

/// Reprendre : depuis la copie même quand le serveur n'a plus la version, puis récupéré par l'autre appareil.
#[tokio::test(flavor = "multi_thread")]
async fn leftovers_can_be_taken_back_even_once_the_server_dropped_them() {
    let root = tempfile::tempdir().unwrap();
    let (server, bazzite, bazzite_tree, pc, tree, mut checker) = crimson_desert(root.path()).await;
    let report = check_win(&pc, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Retrieved(_))),
        "{:?}",
        report.outcomes
    );
    let set = pc.state.set_aside(&key(CELESTE)).unwrap().unwrap();
    let proton = bazzite_tree
        .root
        .join("steamapps/compatdata/504230/pfx/drive_c/users/steamuser/AppData/Local/Celeste/Saves");
    write_old(&proton.join("0.celeste"), b"suite sur Bazzite");
    let games = bazzite_tree.scan(&manifest());
    sent(
        bazzite
            .engine
            .backup(find(&games, CELESTE), SnapshotReason::Auto)
            .await
            .unwrap(),
    );
    let second = check_win(&pc, &tree, &mut checker).await;
    assert!(
        matches!(only(&second), Ok(SyncOutcome::Retrieved(done)) if done.aside.is_none()),
        "deuxième récupération : {:?}",
        second.outcomes
    );
    assert!(pc.state.set_aside(&key(CELESTE)).unwrap().is_some(), "la carte reste");

    let link = pc.state.server_link().unwrap().unwrap();
    let http = pc.engine.client().http().clone();
    let admin = |method: reqwest::Method, path: String| {
        http.request(method, format!("{}{path}", link.url))
            .bearer_auth(ADMIN_KEY)
            .send()
    };
    let deleted = admin(
        reqwest::Method::DELETE,
        format!("/admin/api/games/{CELESTE}/snapshots/{}", set.snapshot_id.unwrap()),
    )
    .await
    .unwrap();
    assert!(deleted.status().is_success(), "{}", deleted.status());
    let purged = admin(
        reqwest::Method::DELETE,
        format!("/admin/api/trash/snapshots/{}", set.snapshot_id.unwrap()),
    )
    .await
    .unwrap();
    assert!(purged.status().is_success(), "{}", purged.status());
    let gc = admin(reqwest::Method::POST, "/admin/api/gc".into()).await.unwrap();
    assert!(gc.status().is_success(), "{}", gc.status());

    let copied: Vec<savesync_core::Sha256> = restore::aside_entries(set.copy.as_deref().unwrap())
        .unwrap()
        .into_iter()
        .map(|(entry, _)| entry.sha256)
        .collect();
    let gone = pc.engine.client().missing_blobs(&copied).await.unwrap();
    assert_eq!(gone.len(), 2, "le serveur n'a plus ces fichiers");
    let games = tree.scan(&manifest());
    let celeste = find(&games, CELESTE);
    let count = versions(&pc, CELESTE).await.len();
    let open = Arc::new(AtomicBool::new(true));
    let running = Syncer::new(&pc.engine, tree.host(), Box::new(Switch(Arc::clone(&open))));
    assert!(
        matches!(running.take_aside(celeste).await, Err(RestoreError::Blocked(b)) if b == [Blocker::GameRunning]),
        "jeu ouvert : rien n'est fait"
    );
    assert_eq!(versions(&pc, CELESTE).await.len(), count);

    let syncer = Syncer::new(&pc.engine, tree.host(), idle());
    let taken = syncer.take_aside(celeste).await.unwrap();
    let created = taken.created.clone().unwrap();
    assert!(taken.not_written.is_empty());
    assert!(
        taken.restored.as_ref().unwrap().safety_copy.is_some(),
        "copie de sécurité avant d'écrire"
    );
    let now = head(&pc, CELESTE).await;
    assert_eq!(now.id, created.id, "nouvelle version actuelle");
    assert_eq!(now.reason, SnapshotReason::Manual);
    assert_eq!(now.label.as_deref(), Some(LABEL_TAKEN));
    let saves = windows_saves(&tree);
    assert_eq!(fs::read(saves.join("0.celeste")).unwrap(), b"ancienne installation");
    assert_eq!(fs::read(saves.join("vieux.celeste")).unwrap(), b"vieille partie");
    assert!(!saves.join("1.celeste").exists());
    assert_eq!(pc.state.set_aside(&key(CELESTE)).unwrap(), None, "la carte disparaît");
    assert!(
        restore::aside_entries(set.copy.as_deref().unwrap()).is_some(),
        "la copie reste, avec la règle des 30 jours"
    );

    let mut other = Checker::new();
    let report = check(&bazzite, &bazzite_tree, &mut other).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Retrieved(done)) if done.report.version.id == created.id),
        "{:?}",
        report.outcomes
    );
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn leftovers_can_be_forgotten_and_taken_from_the_version_alone() {
    let root = tempfile::tempdir().unwrap();
    let (server, _bazzite, _bazzite_tree, pc, tree, mut checker) = crimson_desert(root.path()).await;
    check_win(&pc, &tree, &mut checker).await;
    let set = pc.state.set_aside(&key(CELESTE)).unwrap().unwrap();
    let copy = set.copy.clone().unwrap();
    fs::remove_dir_all(&copy).unwrap();
    let games = tree.scan(&manifest());
    let syncer = Syncer::new(&pc.engine, tree.host(), idle());
    syncer.take_aside(find(&games, CELESTE)).await.unwrap();
    let saves = windows_saves(&tree);
    assert_eq!(
        fs::read(saves.join("0.celeste")).unwrap(),
        b"ancienne installation",
        "copie effacée hors de SaveSync : reprise depuis la version"
    );
    stop(server).await;

    let root = tempfile::tempdir().unwrap();
    let (server, _bazzite, _bazzite_tree, pc, tree, mut checker) = crimson_desert(root.path()).await;
    check_win(&pc, &tree, &mut checker).await;
    let set = pc.state.set_aside(&key(CELESTE)).unwrap().unwrap();
    let forgotten = savesync_agent::sync::aside::forget_aside(&pc.state, &key(CELESTE))
        .unwrap()
        .unwrap();
    assert_eq!(forgotten, set);
    assert!(!set.copy.unwrap().exists());
    assert_eq!(pc.state.set_aside(&key(CELESTE)).unwrap(), None);
    let still = versions(&pc, CELESTE).await;
    assert!(
        still
            .iter()
            .any(|v| Some(v.id) == set.snapshot_id && v.label == Some(found_label("PC Bureau"))),
        "la version et son étiquette ne changent pas"
    );
    stop(server).await;
}

struct Switch(Arc<AtomicBool>);

impl GameProbe for Switch {
    fn running(&mut self) -> io::Result<BTreeSet<u32>> {
        Ok(if self.0.load(Ordering::SeqCst) {
            BTreeSet::from([504230, 1145360])
        } else {
            BTreeSet::new()
        })
    }
}

fn celeste_saves(tree: &SteamTree) -> PathBuf {
    tree.home.join(".local/share/Celeste/Saves")
}

/// Restes de Celeste sous Linux ; la version de « PC Salon » attend sur le serveur.
async fn linux_leftovers(root: &Path) -> (savesync_server::RunningServer, Linked, SteamTree, Checker) {
    let server = start_server(&root.join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(504230, "Celeste");
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"depuis le PC");
    let games = pc_tree.scan(&manifest());
    sent(
        pc.engine
            .backup(find(&games, CELESTE), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let deck = link(&server, "Steam Deck").await;
    let tree = SteamTree::new(&deck.dir.path().join("home"));
    write_aged(
        &celeste_saves(&tree).join("0.celeste"),
        b"ancienne installation",
        3 * DAY,
    );
    let mut checker = Checker::new();
    check(&deck, &tree, &mut checker).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    tree.game(504230, "Celeste");
    (server, deck, tree, checker)
}

/// Jeu relancé entre la préparation et la mise en place : rien n'est écrit ; la suite passe par le cas 2.
#[tokio::test(flavor = "multi_thread")]
async fn a_game_relaunched_before_the_put_in_place_gets_nothing_written() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, _checker) = linux_leftovers(root.path()).await;
    let games = tree.scan(&manifest());
    note_installed(&deck.state, &games).unwrap();
    let celeste = find(&games, CELESTE);
    let summary = deck.engine.client().game(&key(CELESTE)).await.unwrap().unwrap();
    let open = Arc::new(AtomicBool::new(false));
    let syncer = Syncer::new(&deck.engine, tree.host(), Box::new(Switch(Arc::clone(&open))));
    let mode = SyncMode::Background {
        running: false,
        reinstalled: true,
    };
    let evaluation = syncer.evaluate(celeste, Some(&summary), mode).await.unwrap();
    let Ok(Step::Ready(prepared)) = syncer.prepare_act(celeste, Some(&summary), evaluation, mode).await else {
        panic!("mise en place prête attendue");
    };
    open.store(true, Ordering::SeqCst);
    let outcome = syncer.finish(celeste, *prepared).await.unwrap();
    let SyncOutcome::SetAside { done, then } = &outcome else {
        panic!("{outcome:?}");
    };
    assert!(matches!(**then, SyncOutcome::Held(Hold::Running)), "{then:?}");
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"ancienne installation",
        "rien d'écrit"
    );
    assert!(restore::safety_copies(&deck.state).is_empty());
    assert_eq!(deck.state.head(&key(CELESTE)).unwrap(), None, "base absente");
    assert!(versions(&deck, CELESTE).await.iter().any(|v| v.id == done.version.id));

    open.store(false, Ordering::SeqCst);
    let mut checker = Checker::new();
    let report = check(&deck, &tree, &mut checker).await;
    let Ok(SyncOutcome::Retrieved(retrieved)) = only(&report) else {
        panic!("la mise de côté reprend : {:?}", report.outcomes);
    };
    let resumed = retrieved
        .aside
        .clone()
        .expect("copie d'un an et carte après la coupure");
    assert_eq!(
        (resumed.kind, resumed.version.id),
        (AsideKind::Leftovers, done.version.id)
    );
    let set = deck.state.set_aside(&key(CELESTE)).unwrap().unwrap();
    let copy = restore::aside_entries(set.copy.as_deref().unwrap()).unwrap();
    assert_eq!(fs::read(&copy[0].1).unwrap(), b"ancienne installation");
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"depuis le PC"
    );
    assert_eq!(versions(&deck, CELESTE).await.len(), 2, "aucune nouvelle version");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_equal_to_an_older_version_are_recovered_without_a_new_version() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(504230, "Celeste");
    for chapter in [&b"chapitre 1"[..], b"chapitre 2"] {
        write_old(&celeste_saves(&pc_tree).join("0.celeste"), chapter);
        let games = pc_tree.scan(&manifest());
        sent(
            pc.engine
                .backup(find(&games, CELESTE), SnapshotReason::Manual)
                .await
                .unwrap(),
        );
    }
    let deck = link(&server, "Steam Deck").await;
    let tree = SteamTree::new(&deck.dir.path().join("home"));
    tree.game(504230, "Celeste");
    write_old(&celeste_saves(&tree).join("0.celeste"), b"chapitre 1");
    let mut checker = Checker::new();
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Retrieved(done)) if done.aside.is_none()),
        "{:?}",
        report.outcomes
    );
    assert_eq!(fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(), b"chapitre 2");
    assert_eq!(versions(&deck, CELESTE).await.len(), 2);
    assert!(!needs_review(&deck, CELESTE).await);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn steam_cloud_only_archives_and_the_setting_switches_the_rule_off() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, mut checker) = linux_leftovers(root.path()).await;
    tree.cloud(504230);
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::NeedsSend)),
        "Steam Cloud : ni mise de côté ni récupération, seulement une archive ({:?})",
        report.outcomes
    );
    let games = tree.scan(&manifest());
    let before = deck
        .engine
        .backup(find(&games, CELESTE), SnapshotReason::Auto)
        .await
        .unwrap();
    assert!(
        matches!(before, BackupOutcome::Skipped(SkipReason::Examining)),
        "pas encore joué ici : des restes, rien n'est envoyé ({before:?})"
    );
    deck.state.note_played_here(&key(CELESTE)).unwrap();
    let archived = sent(
        deck.engine
            .backup(find(&games, CELESTE), SnapshotReason::Auto)
            .await
            .unwrap(),
    );
    assert!(
        archived.needs_review,
        "le PC n'est pas sous Steam Cloud : deux parties à départager"
    );
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"ancienne installation",
        "Steam Cloud met lui-même ses fichiers en place"
    );
    assert_eq!(deck.state.set_aside(&key(CELESTE)).unwrap(), None);
    stop(server).await;

    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, mut checker) = linux_leftovers(root.path()).await;
    deck.state.set_auto_retrieve(false).unwrap();
    let games = tree.scan(&manifest());
    checker.saw_appeared(note_installed(&deck.state, &games).unwrap());
    let outcome = deck
        .engine
        .backup(find(&games, CELESTE), SnapshotReason::Auto)
        .await
        .unwrap();
    assert!(
        matches!(&outcome, BackupOutcome::Sent(sent) if sent.needs_review),
        "réglage coupé : comportement actuel, les deux parties gardées ({outcome:?})"
    );
    stop(server).await;
}

/// Prefix seul sous Linux : gardé une fois par contenu, sans conflit ; à l'installation, le cas 2 prend le relais.
#[tokio::test(flavor = "multi_thread")]
async fn a_lone_prefix_is_kept_aside_then_recovered_at_installation() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(1145360, "Hades");
    let pc_saves = pc_tree
        .prefix(1145360)
        .join("pfx/drive_c/users/steamuser/Documents/Saved Games/Hades");
    write_old(&pc_saves.join("Profile1.sav"), b"profil du PC");
    let games = pc_tree.scan(&manifest());
    sent(
        pc.engine
            .backup(find(&games, HADES), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let deck = link(&server, "Steam Deck").await;
    let tree = SteamTree::new(&deck.dir.path().join("home"));
    let saves = tree
        .prefix(1145360)
        .join("pfx/drive_c/users/steamuser/Documents/Saved Games/Hades");
    write_aged(&saves.join("Profile1.sav"), b"vieux profil", 30 * DAY);
    let games = tree.scan(&manifest());
    let lone = find(&games, HADES);
    assert!(!lone.installed);
    let kept = savesync_agent::sync::aside::keep_uninstalled(&deck.engine, lone)
        .await
        .unwrap();
    assert!(
        matches!(&kept, BackupOutcome::Sent(sent) if !sent.needs_review),
        "{kept:?}"
    );
    assert_eq!(
        savesync_agent::sync::aside::keep_uninstalled(&deck.engine, lone)
            .await
            .unwrap(),
        BackupOutcome::UpToDate,
        "une fois par contenu"
    );
    let list = versions(&deck, HADES).await;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].reason, SnapshotReason::PreRestore);
    assert_eq!(list[0].label, Some(found_label("Steam Deck")));
    assert_eq!(head(&deck, HADES).await.id, list[1].id, "tête inchangée");
    assert!(!needs_review(&deck, HADES).await);
    assert_eq!(deck.state.head(&key(HADES)).unwrap(), None, "base inchangée");

    let mut checker = Checker::new();
    check(&deck, &tree, &mut checker).await;
    tree.game(1145360, "Hades");
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Retrieved(done)) if done.aside.is_some()),
        "{:?}",
        report.outcomes
    );
    assert_eq!(fs::read(saves.join("Profile1.sav")).unwrap(), b"profil du PC");
    assert_eq!(versions(&deck, HADES).await.len(), 2);
    stop(server).await;
}

/// Geoplanetical : pas de prefix avant le premier lancement ; ce qu'il crée cède la place à la partie du serveur.
struct FirstLaunch {
    _root: tempfile::TempDir,
    server: savesync_server::RunningServer,
    deck: Linked,
    tree: SteamTree,
    saves: PathBuf,
    checker: Checker,
}

async fn first_launch() -> FirstLaunch {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let server = start_server(&root.join("data"), None).await;
    let pc = link(&server, "PC Bureau").await;
    let win = WinTree::new(&pc.dir.path().join("C"));
    win.game(1145360, "Hades");
    write_old(
        &win.dirs.documents.join("Saved Games/Hades/Profile1.sav"),
        b"profil windows",
    );
    let games = win.scan(&manifest());
    sent(
        pc.engine
            .backup(find(&games, HADES), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let deck = link(&server, "Bazzite").await;
    let tree = SteamTree::new(&deck.dir.path().join("home"));
    let mut checker = Checker::new();
    check(&deck, &tree, &mut checker).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    tree.game(1145360, "Hades");
    let installed = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&installed), Ok(SyncOutcome::Blocked(b)) if b.contains(&Blocker::PrefixNeeded)),
        "{:?}",
        installed.outcomes
    );
    let saves = tree
        .prefix(1145360)
        .join("pfx/drive_c/users/steamuser/Documents/Saved Games/Hades");
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("Profile1.sav"), b"premier lancement").unwrap();
    FirstLaunch {
        _root: dir,
        server,
        deck,
        tree,
        saves,
        checker,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_launch_under_proton_gives_way_to_the_server_part() {
    let FirstLaunch {
        _root,
        server,
        deck,
        tree,
        saves,
        mut checker,
    } = first_launch().await;
    let games = tree.scan(&manifest());
    let hades = find(&games, HADES);
    // Proton crée le prefix au lancement.
    fs::create_dir_all(tree.root.join("steamapps/compatdata/1145360/pfx/drive_c/windows")).unwrap();
    let started = std::time::SystemTime::now() - Duration::from_secs(60);
    deck.engine.note_session(hades, Some(started)).await.unwrap();
    assert!(
        !deck.state.played_here(&key(HADES)).unwrap(),
        "prefix créé pendant la partie : premier lancement attendu, pas une progression"
    );
    assert_eq!(
        deck.engine.backup(hades, SnapshotReason::Auto).await.unwrap(),
        BackupOutcome::Skipped(SkipReason::Examining),
        "fin de partie : pas d'envoi en conflit"
    );
    common::age_saves(find(&tree.scan(&manifest()), HADES));
    let report = check(&deck, &tree, &mut checker).await;
    let Ok(SyncOutcome::Retrieved(done)) = only(&report) else {
        panic!("{:?}", report.outcomes);
    };
    let aside = done.aside.clone().unwrap();
    assert_eq!(aside.kind, AsideKind::Leftovers, "valeur connue de beta.4");
    assert_eq!(done.from_device.as_deref(), Some("PC Bureau"));
    assert_eq!(
        fs::read(saves.join("Profile1.sav")).unwrap(),
        b"profil windows",
        "le lancement suivant reprend la partie du serveur"
    );
    let list = versions(&deck, HADES).await;
    let kept = list.iter().find(|v| v.id == aside.version.id).unwrap();
    assert_eq!(kept.label, Some(found_label("Bazzite")));
    let set = deck.state.set_aside(&key(HADES)).unwrap().unwrap();
    let copy = restore::aside_entries(set.copy.as_deref().unwrap()).unwrap();
    assert_eq!(fs::read(&copy[0].1).unwrap(), b"premier lancement");
    assert!(!needs_review(&deck, HADES).await);
    stop(server).await;
}

/// Client vers un port fermé : le serveur est injoignable, comme hors ligne.
fn offline(linked: &Linked) -> savesync_agent::engine::Engine {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let link = linked.state.server_link().unwrap().unwrap();
    let client =
        savesync_agent::client::ServerClient::new(format!("https://127.0.0.1:{port}"), link.fingerprint).unwrap();
    savesync_agent::engine::Engine::new(Arc::clone(&linked.state), client)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_played_here_while_offline_keeps_both_parts() {
    let FirstLaunch {
        _root,
        server,
        deck,
        tree,
        saves,
        mut checker,
    } = first_launch().await;
    let games = tree.scan(&manifest());
    let hades = find(&games, HADES);
    offline(&deck).note_session(hades, None).await.unwrap();
    assert!(deck.state.played_here(&key(HADES)).unwrap(), "partie jouée hors ligne");
    common::age_saves(hades);
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Sent(BackupOutcome::Sent(sent))) if sent.needs_review),
        "envoi en conflit, les deux gardées : {:?}",
        report.outcomes
    );
    assert_eq!(fs::read(saves.join("Profile1.sav")).unwrap(), b"premier lancement");
    assert_eq!(deck.state.set_aside(&key(HADES)).unwrap(), None);
    assert!(
        !deck.state.played_here(&key(HADES)).unwrap(),
        "la version envoyée devient la base"
    );
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_set_aside_before_the_first_link_question_is_answered() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(504230, "Celeste");
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"depuis le PC");
    let games = pc_tree.scan(&manifest());
    sent(
        pc.engine
            .backup(find(&games, CELESTE), SnapshotReason::Manual)
            .await
            .unwrap(),
    );
    let deck = link_new(&server, "Steam Deck").await;
    let tree = SteamTree::new(&deck.dir.path().join("home"));
    tree.game(504230, "Celeste");
    write_aged(
        &celeste_saves(&tree).join("0.celeste"),
        b"ancienne installation",
        3 * DAY,
    );
    let mut checker = Checker::new();
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Held(Hold::FirstLinkPending))),
        "{:?}",
        report.outcomes
    );
    let games = tree.scan(&manifest());
    assert_eq!(
        deck.engine
            .backup(find(&games, CELESTE), SnapshotReason::Auto)
            .await
            .unwrap(),
        BackupOutcome::Skipped(SkipReason::Examining)
    );
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"ancienne installation"
    );
    assert_eq!(versions(&deck, CELESTE).await.len(), 1, "rien d'envoyé");

    let link = deck.state.server_link().unwrap().unwrap();
    deck.state
        .set_server_link(&ServerLink {
            linked_at_ms: UnixMillis(UnixMillis::now().0 - 25 * 3_600_000),
            ..link
        })
        .unwrap();
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Retrieved(done)) if done.aside.is_some()),
        "liaison par Decky sans réponse : la règle par défaut après 24 h ({:?})",
        report.outcomes
    );
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"depuis le PC"
    );
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn keeping_the_part_of_this_device_sends_it_over_the_head() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, _checker) = linux_leftovers(root.path()).await;
    let before = head(&deck, CELESTE).await;
    let games = tree.scan(&manifest());
    let summary = deck.engine.client().game(&key(CELESTE)).await.unwrap().unwrap();
    let syncer = Syncer::new(&deck.engine, tree.host(), idle());
    let outcome = syncer.keep_here(find(&games, CELESTE), &summary).await.unwrap();
    let BackupOutcome::Sent(sent) = &outcome else {
        panic!("{outcome:?}");
    };
    assert!(!sent.needs_review, "parent = tête : pas de conflit");
    let now = head(&deck, CELESTE).await;
    assert_eq!(now.id, sent.snapshot.id);
    assert_eq!(now.parent, Some(before.id));
    assert_eq!(now.reason, SnapshotReason::Manual);
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"ancienne installation",
        "rien d'écrasé ici"
    );
    assert!(
        versions(&deck, CELESTE).await.iter().any(|v| v.id == before.id),
        "celle du serveur reste"
    );
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unfinished_examination_of_a_previous_version_becomes_a_question() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, mut checker) = linux_leftovers(root.path()).await;
    {
        let conn = rusqlite::Connection::open(deck.state.dir().join(savesync_agent::state::DB_FILE)).unwrap();
        conn.execute(
            "INSERT INTO examinations (game, data) VALUES (?1, ?2)",
            [CELESTE, r#"{"installed_at_ms":1,"sessions":3}"#],
        )
        .unwrap();
    }
    drop(LocalState::open(deck.state.dir()).unwrap());
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Held(Hold::ChoicePending))),
        "{:?}",
        report.outcomes
    );
    let games = tree.scan(&manifest());
    assert_eq!(
        deck.engine
            .backup(find(&games, CELESTE), SnapshotReason::Auto)
            .await
            .unwrap(),
        BackupOutcome::Skipped(SkipReason::Examining),
        "pas d'envoi en conflit avant la réponse"
    );
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"ancienne installation"
    );

    // Une partie jouée ensuite n'attend pas la réponse : elle part en conflit et la question tombe.
    fs::write(celeste_saves(&tree).join("0.celeste"), b"10 h de jeu ici").unwrap();
    deck.state.note_played_here(&key(CELESTE)).unwrap();
    let games = tree.scan(&manifest());
    let played = sent(
        deck.engine
            .backup(find(&games, CELESTE), SnapshotReason::Auto)
            .await
            .unwrap(),
    );
    assert!(played.needs_review, "les deux parties gardées");
    stop(server).await;
}

#[cfg(unix)]
fn launcher(
    deck: &Linked,
    tree: Arc<SteamTree>,
    connect: launch::Connect,
    budget: Duration,
    after: Duration,
) -> Launcher {
    let manifest = Arc::new(manifest());
    let scan_tree = Arc::clone(&tree);
    Launcher {
        host: tree.host(),
        state: Arc::clone(&deck.state),
        connect,
        scan: Arc::new(move || scan_tree.scan(&manifest)),
        limits: launch::Limits {
            prepare: budget,
            transfer: budget,
            after,
            ..launch::Limits::default()
        },
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_launch_option_sets_leftovers_aside_before_the_game_starts() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, _checker) = linux_leftovers(root.path()).await;
    let save = celeste_saves(&tree).join("0.celeste");
    let seen = root.path().join("vu-par-le-jeu");
    let script = format!("cat '{}' > '{}'", save.display(), seen.display());
    let client = deck.engine.client().clone();
    let tree = Arc::new(tree);
    let code = launch::run(
        launcher(
            &deck,
            Arc::clone(&tree),
            Box::new(move || Ok(client)),
            launch::Limits::default().transfer,
            launch::AFTER_LIMIT,
        ),
        LaunchRequest {
            game: Some("Celeste".into()),
            command: vec!["sh".into(), "-c".into(), script.into()],
        },
    )
    .await;
    assert_eq!(code, 0);
    assert_eq!(
        fs::read(&seen).unwrap(),
        b"depuis le PC",
        "mis en place avant le lancement"
    );
    let set = deck.state.set_aside(&key(CELESTE)).unwrap().unwrap();
    let copy = restore::aside_entries(set.copy.as_deref().unwrap()).unwrap();
    assert_eq!(fs::read(&copy[0].1).unwrap(), b"ancienne installation");
    let log = fs::read_to_string(deck.state.dir().join(launch::LOG_FILE)).unwrap();
    assert!(
        log.contains(&format!(
            "« Celeste » : fichiers qui étaient ici gardés dans les versions (n° {}), version de « PC Salon » \
             récupérée",
            set.seq
        )),
        "{log}"
    );
    assert!(log.contains("rien de nouveau à sauvegarder"), "{log}");
    stop(server).await;
}

/// Serveur qui accepte les connexions sans jamais répondre.
#[cfg(unix)]
fn mute_server() -> (std::net::TcpListener, u16) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let accept = listener.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        while let Ok((stream, _)) = accept.accept() {
            held.push(stream);
        }
    });
    (listener, port)
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn after_the_game_a_mute_server_is_given_up_within_the_budget() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, _checker) = linux_leftovers(root.path()).await;
    let (_listener, port) = mute_server();
    let link = deck.state.server_link().unwrap().unwrap();
    let token = savesync_agent::state::TokenStore::file_only(deck.state.dir())
        .load(&link.device_id)
        .unwrap()
        .unwrap();
    let connect: launch::Connect = Box::new(move || {
        savesync_agent::client::ServerClient::new(format!("https://127.0.0.1:{port}"), link.fingerprint)
            .map(|client| client.with_token(token))
            .map_err(|e| e.to_string())
    });
    let started = std::time::Instant::now();
    let code = launch::run(
        launcher(
            &deck,
            Arc::new(tree),
            connect,
            Duration::from_secs(1),
            Duration::from_secs(2),
        ),
        LaunchRequest {
            game: Some("Celeste".into()),
            command: vec!["sh".into(), "-c".into(), "exit 0".into()],
        },
    )
    .await;
    assert_eq!(code, 0);
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    let log = fs::read_to_string(deck.state.dir().join(launch::LOG_FILE)).unwrap();
    assert!(log.contains("pas prêt à temps"), "{log}");
    assert!(log.contains("pas fini à temps"), "{log}");
    assert_eq!(
        deck.state.head(&key(CELESTE)).unwrap(),
        None,
        "rien d'écrit, base absente"
    );
    assert!(
        deck.state.played_here(&key(CELESTE)).unwrap(),
        "partie jouée sans récupération : une progression d'ici"
    );
    assert_eq!(versions(&deck, CELESTE).await.len(), 1);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_version_or_a_game_to_check_keeps_both_parts_at_once() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, mut checker) = linux_leftovers(root.path()).await;
    let games = tree.scan(&manifest());
    checker.saw_appeared(note_installed(&deck.state, &games).unwrap());
    let celeste = find(&games, CELESTE);
    deck.state
        .enqueue(&savesync_agent::state::PreparedVersion {
            game: key(CELESTE),
            game_name: "Celeste".into(),
            reason: SnapshotReason::Manual,
            captured_at_ms: UnixMillis::now(),
            staging: deck.state.staging_root().join("en-file"),
            entries: Vec::new(),
            sources: Vec::new(),
        })
        .unwrap();
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::BothChanged)),
        "{:?}",
        report.outcomes
    );
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"ancienne installation"
    );
    let _ = celeste;
    stop(server).await;

    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, mut checker) = linux_leftovers(root.path()).await;
    let games = tree.scan(&manifest());
    checker.saw_appeared(note_installed(&deck.state, &games).unwrap());
    deck.engine
        .client()
        .update_game(
            &key(CELESTE),
            &savesync_core::api::UpdateGameRequest {
                needs_review: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Sent(BackupOutcome::Sent(sent))) if sent.needs_review),
        "« À vérifier » : {:?}",
        report.outcomes
    );
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_lost_during_the_set_aside_changes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, _checker) = linux_leftovers(root.path()).await;
    let games = tree.scan(&manifest());
    note_installed(&deck.state, &games).unwrap();
    let celeste = find(&games, CELESTE);
    let summary = deck.engine.client().game(&key(CELESTE)).await.unwrap().unwrap();
    let syncer = Syncer::new(&deck.engine, tree.host(), idle());
    let mode = SyncMode::Background {
        running: false,
        reinstalled: true,
    };
    let evaluation = syncer.evaluate(celeste, Some(&summary), mode).await.unwrap();
    stop(server).await;
    assert!(
        syncer
            .prepare_act(celeste, Some(&summary), evaluation, mode)
            .await
            .is_err()
    );
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"ancienne installation"
    );
    assert_eq!(deck.state.head(&key(CELESTE)).unwrap(), None);
    assert!(!deck.state.played_here(&key(CELESTE)).unwrap());
    assert!(deck.state.queued().unwrap().is_empty(), "jamais en file");
    assert!(restore::safety_copies(&deck.state).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn on_another_server_the_card_stays_and_the_copy_is_taken_back() {
    let root = tempfile::tempdir().unwrap();
    let (server, _bazzite, _bazzite_tree, pc, tree, mut checker) = crimson_desert(root.path()).await;
    check_win(&pc, &tree, &mut checker).await;
    let other_server = start_server(&root.path().join("autre"), None).await;
    let other = link(&other_server, "PC Bureau").await;
    let link = other.state.server_link().unwrap().unwrap();
    let token = savesync_agent::state::TokenStore::file_only(other.state.dir())
        .load(&link.device_id)
        .unwrap()
        .unwrap();
    pc.state.set_server_link(&link).unwrap();
    let set = pc.state.set_aside(&key(CELESTE)).unwrap().unwrap();
    assert_eq!(set.snapshot_id, None, "l'autre serveur ne connaît pas cette version");
    assert!(set.copy.as_deref().is_some_and(Path::is_dir), "la copie d'un an reste");

    let client = savesync_agent::client::ServerClient::new(link.url.clone(), link.fingerprint)
        .unwrap()
        .with_token(token);
    let engine = savesync_agent::engine::Engine::new(Arc::clone(&pc.state), client);
    let games = tree.scan(&manifest());
    let syncer = Syncer::new(&engine, tree.host(), idle());
    syncer.take_aside(find(&games, CELESTE)).await.unwrap();
    let saves = windows_saves(&tree);
    assert_eq!(fs::read(saves.join("0.celeste")).unwrap(), b"ancienne installation");
    assert_eq!(fs::read(saves.join("vieux.celeste")).unwrap(), b"vieille partie");
    let now = engine
        .client()
        .game(&key(CELESTE))
        .await
        .unwrap()
        .unwrap()
        .head
        .unwrap();
    assert_eq!(now.label.as_deref(), Some(LABEL_TAKEN));
    stop(other_server).await;
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_prefix_from_another_library_is_set_aside_like_any_leftover() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Bureau").await;
    let win = WinTree::new(&pc.dir.path().join("C"));
    win.game(1145360, "Hades");
    write_old(
        &win.dirs.documents.join("Saved Games/Hades/Profile1.sav"),
        b"profil windows",
    );
    let games = win.scan(&manifest());
    sent(
        pc.engine
            .backup(find(&games, HADES), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let deck = link(&server, "Steam Deck").await;
    let tree = SteamTree::new(&deck.dir.path().join("home"));
    let old = tree.prefix(1145360);
    let saves = old.join("pfx/drive_c/users/steamuser/Documents/Saved Games/Hades");
    write_aged(&saves.join("Profile1.sav"), b"carte SD d'avant", 30 * DAY);
    let card = root.path().join("carte-sd");
    fs::create_dir_all(card.join("steamapps")).unwrap();
    let folders = format!(
        "\"libraryfolders\"\n{{\n\t\"0\" {{ \"path\" \"{}\" }}\n\t\"1\" {{ \"path\" \"{}\" }}\n}}\n",
        tree.root.display(),
        card.display()
    );
    write_old(&tree.root.join("steamapps/libraryfolders.vdf"), folders.as_bytes());
    let mut checker = Checker::new();
    check(&deck, &tree, &mut checker).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"1145360\"\n\t\"name\"\t\t\"Hades\"\n\t\"installdir\"\t\t\"Hades\"\n\t\
               \"StateFlags\"\t\t\"4\"\n}\n";
    write_old(&card.join("steamapps/appmanifest_1145360.acf"), acf.as_bytes());
    fs::create_dir_all(card.join("steamapps/common/Hades")).unwrap();
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Retrieved(done)) if done.aside.is_some()),
        "prefix pris dans une autre bibliothèque : {:?}",
        report.outcomes
    );
    let set = deck.state.set_aside(&key(HADES)).unwrap().unwrap();
    let copy = restore::aside_entries(set.copy.as_deref().unwrap()).unwrap();
    assert_eq!(
        fs::read(&copy[0].1).unwrap(),
        b"carte SD d'avant",
        "gardés un an, reprenables"
    );
    assert!(!needs_review(&deck, HADES).await);
    stop(server).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_launcher_that_quits_while_the_game_runs_gets_nothing_written() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, _checker) = linux_leftovers(root.path()).await;
    let games = tree.scan(&manifest());
    note_installed(&deck.state, &games).unwrap();
    let acf = "\"AppState\"\n{\n\t\"appid\" \"504230\"\n\t\"name\" \"Celeste\"\n\t\"installdir\" \"Celeste\"\n\t\
               \"StateFlags\" \"1026\"\n}\n";
    write_old(&tree.root.join("steamapps/appmanifest_504230.acf"), acf.as_bytes());
    let install = tree.root.join("steamapps/common/Celeste");
    let leftover = celeste_saves(&tree).join("0.celeste");
    let pid_file = root.path().join("jeu.pid");
    let script = format!(
        "cd '{}'; sleep 30 & echo $! > '{}'",
        install.display(),
        pid_file.display()
    );
    let client = deck.engine.client().clone();
    let code = launch::run(
        launcher(
            &deck,
            Arc::new(tree),
            Box::new(move || Ok(client)),
            launch::Limits::default().transfer,
            launch::AFTER_LIMIT,
        ),
        LaunchRequest {
            game: Some("Celeste".into()),
            command: vec!["sh".into(), "-c".into(), script.into()],
        },
    )
    .await;
    let pid = fs::read_to_string(&pid_file).unwrap();
    let _ = std::process::Command::new("kill").arg(pid.trim()).status();
    assert_eq!(code, 0);
    let log = fs::read_to_string(deck.state.dir().join(launch::LOG_FILE)).unwrap();
    assert!(log.contains("Steam installe ou met à jour le jeu"), "{log}");
    assert!(log.contains("le jeu tourne encore après la fin du lanceur"), "{log}");
    assert_eq!(fs::read(&leftover).unwrap(), b"ancienne installation", "rien d'écrit");
    assert_eq!(deck.state.head(&key(CELESTE)).unwrap(), None);
    assert_eq!(versions(&deck, CELESTE).await.len(), 1, "rien d'envoyé");
    assert!(deck.state.played_here(&key(CELESTE)).unwrap());
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_goes_into_the_game_folder_while_steam_downloads_it() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(504230, "Celeste");
    write_old(
        &pc_tree.root.join("steamapps/common/Celeste/Saves/0.celeste"),
        b"dans le dossier du jeu",
    );
    let games = pc_tree.scan(&manifest());
    sent(
        pc.engine
            .backup(find(&games, CELESTE), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let deck = link(&server, "Steam Deck").await;
    let tree = SteamTree::new(&deck.dir.path().join("home"));
    tree.game(504230, "Celeste");
    let manifest_path = tree.root.join("steamapps/appmanifest_504230.acf");
    let acf = fs::read_to_string(&manifest_path).unwrap();
    write_old(
        &manifest_path,
        acf.replace("\"StateFlags\"\t\t\"4\"", "\"StateFlags\"\t\t\"1026\"")
            .as_bytes(),
    );
    let mut checker = Checker::new();
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Held(Hold::Installing))),
        "{:?}",
        report.outcomes
    );
    let target = tree.root.join("steamapps/common/Celeste/Saves/0.celeste");
    assert!(!target.exists(), "rien sous <base> avant la fin du téléchargement");
    write_old(&manifest_path, acf.as_bytes());
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Retrieved(_))),
        "{:?}",
        report.outcomes
    );
    assert_eq!(fs::read(&target).unwrap(), b"dans le dossier du jeu");
    stop(server).await;
}

fn unanswer(linked: &Linked) {
    let conn = rusqlite::Connection::open(linked.state.dir().join(savesync_agent::state::DB_FILE)).unwrap();
    conn.execute("DELETE FROM settings WHERE key = 'sync.first_link_choice'", [])
        .unwrap();
    assert!(linked.state.first_link_pending(UnixMillis::now()).unwrap());
}

fn age_link(linked: &Linked) {
    let link = linked.state.server_link().unwrap().unwrap();
    linked
        .state
        .set_server_link(&ServerLink {
            linked_at_ms: UnixMillis(UnixMillis::now().0 - 25 * 3_600_000),
            ..link
        })
        .unwrap();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn launching_before_the_first_link_answer_puts_the_server_part_in_place() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, _checker) = linux_leftovers(root.path()).await;
    unanswer(&deck);
    let save = celeste_saves(&tree).join("0.celeste");
    let seen = root.path().join("vu-par-le-jeu");
    let script = format!("cat '{}' > '{}'", save.display(), seen.display());
    let client = deck.engine.client().clone();
    let tree = Arc::new(tree);
    let code = launch::run(
        launcher(
            &deck,
            Arc::clone(&tree),
            Box::new(move || Ok(client)),
            launch::Limits::default().transfer,
            launch::AFTER_LIMIT,
        ),
        LaunchRequest {
            game: Some("Celeste".into()),
            command: vec!["sh".into(), "-c".into(), script.into()],
        },
    )
    .await;
    assert_eq!(code, 0);
    assert_eq!(
        fs::read(&seen).unwrap(),
        b"depuis le PC",
        "réponse par défaut appliquée"
    );
    let set = deck.state.set_aside(&key(CELESTE)).unwrap().unwrap();
    assert_eq!(set.from_device.as_deref(), Some("PC Salon"));
    let copy = restore::aside_entries(set.copy.as_deref().unwrap()).unwrap();
    assert_eq!(fs::read(&copy[0].1).unwrap(), b"ancienne installation");
    assert!(!deck.state.played_here(&key(CELESTE)).unwrap());
    assert!(!needs_review(&deck, CELESTE).await, "aucun conflit");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_both_kept_for_good_end_up_sent_as_a_conflict() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, mut checker) = linux_leftovers(root.path()).await;
    deck.engine
        .client()
        .update_game(
            &key(CELESTE),
            &savesync_core::api::UpdateGameRequest {
                needs_review: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let report = check(&deck, &tree, &mut checker).await;
    let Ok(SyncOutcome::Sent(BackupOutcome::Sent(kept))) = only(&report) else {
        panic!("envoyée à la vérification : {:?}", report.outcomes);
    };
    assert_eq!(kept.snapshot.reason, SnapshotReason::Conflict);
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"ancienne installation"
    );
    assert_eq!(versions(&deck, CELESTE).await.len(), 2);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_seen_while_the_question_waits_keeps_both_parts() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, mut checker) = linux_leftovers(root.path()).await;
    unanswer(&deck);
    fs::write(celeste_saves(&tree).join("0.celeste"), b"5 h de jeu ici").unwrap();
    let games = tree.scan(&manifest());
    let started = SystemTime::now() - Duration::from_secs(5 * 3600);
    deck.engine
        .note_session(find(&games, CELESTE), Some(started))
        .await
        .unwrap();
    assert!(deck.state.played_here(&key(CELESTE)).unwrap());
    age_link(&deck);
    common::age_saves(find(&games, CELESTE));
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Sent(BackupOutcome::Sent(sent))) if sent.needs_review),
        "{:?}",
        report.outcomes
    );
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"5 h de jeu ici"
    );
    stop(server).await;
}

/// Ce que le serveur a déjà n'attend pas la réponse, et la réponse ne le concerne pas.
#[tokio::test(flavor = "multi_thread")]
async fn files_the_server_already_has_are_settled_before_the_first_link_answer() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(504230, "Celeste");
    pc_tree.game(367520, "Hollow Knight");
    let knight_saves = |tree: &SteamTree| tree.home.join(".config/unity3d/Team Cherry/Hollow Knight");
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 3");
    for chapter in [&b"salle 1"[..], b"salle 12"] {
        write_old(&knight_saves(&pc_tree).join("Profile1.sav"), chapter);
        let games = pc_tree.scan(&manifest());
        for game in [CELESTE, KNIGHT] {
            pc.engine
                .backup(find(&games, game), SnapshotReason::Manual)
                .await
                .unwrap();
        }
    }
    let deck = link_new(&server, "Steam Deck").await;
    let tree = SteamTree::new(&deck.dir.path().join("home"));
    tree.game(504230, "Celeste");
    tree.game(367520, "Hollow Knight");
    write_old(&celeste_saves(&tree).join("0.celeste"), b"chapitre 3");
    write_old(&knight_saves(&tree).join("Profile1.sav"), b"salle 1");
    let before = (
        versions(&deck, CELESTE).await.len(),
        versions(&deck, KNIGHT).await.len(),
    );
    let mut checker = Checker::new();
    let report = check(&deck, &tree, &mut checker).await;
    for (_, _, outcome) in &report.outcomes {
        assert!(
            !matches!(outcome, Ok(SyncOutcome::Held(Hold::FirstLinkPending))),
            "{:?}",
            report.outcomes
        );
    }
    assert!(
        deck.state.first_link_pending(UnixMillis::now()).unwrap(),
        "question toujours posée"
    );
    assert_eq!(
        deck.state.head(&key(CELESTE)).unwrap().map(|h| h.seq),
        Some(head(&deck, CELESTE).await.seq),
        "identique à la tête : adopté"
    );
    assert_eq!(
        fs::read(knight_saves(&tree).join("Profile1.sav")).unwrap(),
        b"salle 12",
        "repris"
    );
    assert_eq!(
        (
            versions(&deck, CELESTE).await.len(),
            versions(&deck, KNIGHT).await.len()
        ),
        before,
        "aucune nouvelle version"
    );

    deck.state
        .set_first_link_choice(savesync_agent::state::FirstLinkChoice::Device)
        .unwrap();
    let report = check(&deck, &tree, &mut checker).await;
    for (_, _, outcome) in &report.outcomes {
        assert!(outcome.is_ok(), "{:?}", report.outcomes);
    }
    assert_eq!(fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(), b"chapitre 3");
    assert_eq!(fs::read(knight_saves(&tree).join("Profile1.sav")).unwrap(), b"salle 12");
    assert_eq!(
        (
            versions(&deck, CELESTE).await.len(),
            versions(&deck, KNIGHT).await.len()
        ),
        before,
        "« Celles de cet appareil » laisse ces jeux tels quels"
    );
    stop(server).await;
}

/// La copie d'ici ne peut pas être faite, puis le serveur ne répond plus : rien n'est écrit.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_that_cannot_be_written_or_a_lost_server_writes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, mut checker) = linux_leftovers(root.path()).await;
    // Un fichier à la place du dossier des copies : toute écriture dedans échoue, comme un disque plein.
    fs::write(deck.state.kept_root(), b"plein").unwrap();
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        !matches!(only(&report), Ok(SyncOutcome::Retrieved(_))),
        "{:?}",
        report.outcomes
    );
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"ancienne installation"
    );
    assert_eq!(deck.state.set_aside(&key(CELESTE)).unwrap(), None);
    assert_eq!(deck.state.head(&key(CELESTE)).unwrap(), None);

    fs::remove_file(deck.state.kept_root()).unwrap();
    stop(server).await;
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        report
            .outcomes
            .iter()
            .all(|(_, _, outcome)| !matches!(outcome, Ok(SyncOutcome::Retrieved(_)))),
        "{:?}",
        report.outcomes
    );
    assert_eq!(
        fs::read(celeste_saves(&tree).join("0.celeste")).unwrap(),
        b"ancienne installation"
    );
    assert_eq!(deck.state.set_aside(&key(CELESTE)).unwrap(), None);
    assert!(restore::safety_copies(&deck.state).is_empty());
}

/// La base d'une version précédente, rouverte, ne pose aucune question en trop.
#[tokio::test(flavor = "multi_thread")]
async fn a_base_of_a_previous_version_reopens_without_error() {
    let root = tempfile::tempdir().unwrap();
    let (server, deck, tree, mut checker) = linux_leftovers(root.path()).await;
    {
        let conn = rusqlite::Connection::open(deck.state.dir().join(savesync_agent::state::DB_FILE)).unwrap();
        conn.execute(
            "INSERT INTO examinations (game, data) VALUES (?1, ?2)",
            [
                CELESTE,
                r#"{"t0_ms":1,"appeared_ms":1,"installing":false,"sessions":1,"seen":true}"#,
            ],
        )
        .unwrap();
    }
    for _ in 0..2 {
        drop(LocalState::open(deck.state.dir()).unwrap());
    }
    assert!(
        deck.state.choices_pending().unwrap().is_empty(),
        "une seule partie : pas un refus"
    );
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(only(&report), Ok(SyncOutcome::Retrieved(done)) if done.aside.is_some()),
        "la table décide : {:?}",
        report.outcomes
    );
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_session_under_proton_counts_as_played() {
    let FirstLaunch {
        _root,
        server,
        deck,
        tree,
        saves,
        checker: _,
    } = first_launch().await;
    let pfx = tree.root.join("steamapps/compatdata/1145360/pfx");
    fs::create_dir_all(pfx.join("drive_c/windows")).unwrap();
    fs::write(pfx.join("user.reg"), b"usr").unwrap();
    // Une date de création ne se recule pas : la partie commence plus d'une minute après la création du prefix.
    let started = SystemTime::now() + Duration::from_secs(61);
    // wineserver : fichier temporaire puis renommage, donc un nouveau fichier à chaque sauvegarde du registre.
    let tmp = pfx.join("reg1234.tmp");
    fs::write(&tmp, b"usr v2").unwrap();
    fs::rename(&tmp, pfx.join("user.reg")).unwrap();
    fs::write(saves.join("Profile1.sav"), b"5 h de jeu ici").unwrap();
    let games = tree.scan(&manifest());
    deck.engine
        .note_session(find(&games, HADES), Some(started))
        .await
        .unwrap();
    assert!(
        deck.state.played_here(&key(HADES)).unwrap(),
        "prefix d'avant la partie : partie jouée ici"
    );
    stop(server).await;
}
