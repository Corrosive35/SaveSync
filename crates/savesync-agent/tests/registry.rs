use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use savesync_agent::detect::{DetectedGame, Host, Manifest, ScanOptions, WindowsDirs, install_fingerprint, scan};
use savesync_agent::engine::BackupOutcome;
use savesync_agent::registry::{
    MemoryRegistry, RegistryAccess, refresh_server_support, remember_server, scan_access, server_supported,
};
use savesync_agent::restore::{self, Blocker, RestoreError, RestoreOptions, Restorer, VersionChoice};
use savesync_agent::sync::{Checker, SyncMode, SyncOutcome, Syncer};
use savesync_core::api::{CreateSnapshotRequest, GameSummary};
use savesync_core::registry::{REG_MULTI_SZ, RegKey, RegValue, RegistryExport, RegistryKeyPath};
use savesync_core::snapshot::Entry;
use savesync_core::{LogicalPath, Sha256, SnapshotReason, UnixMillis};

mod common;

use common::{Linked, SteamTree, find, idle, link, sent, start_server, stop, versions, write_old};

const GAME: &str = "steam:6";
const KEY: &str = "HKEY_CURRENT_USER/Software/Studio/Jeu Registre";
const ENTRY: &str = "<winRegistry>/HKEY_CURRENT_USER/Software/Studio/Jeu Registre.reg";

/// Écrit à la main, comme le manifeste de test du dépôt.
const MANIFEST: &str = r#"
Jeu Registre:
  files:
    <winDocuments>/Jeu Registre:
      tags:
        - save
  registry:
    HKEY_CURRENT_USER/Software/Studio/Jeu Registre:
      tags:
        - save
  steam:
    id: 6
"#;

const DECK_USER_REG: &str = r#"WINE REGISTRY Version 2
;; All keys relative to \\User\\S-1-5-21-0-0-0-1000

#arch=win64

[Control Panel\\Desktop] 1764460000
#time=1dc612c46b3b9a0
"FontSmoothing"="2"

[Software\\Wine\\DllOverrides] 1764460000
#time=1dc612c46b3b9a0
"d3d11"="native"
"#;

fn manifest() -> Manifest {
    Manifest::from_yaml(MANIFEST.as_bytes()).unwrap().manifest
}

fn game_values(score: u32) -> Vec<RegValue> {
    vec![
        RegValue::string("", "défaut"),
        RegValue::dword("Score", score),
        RegValue::string("Prénom", "Ana « été » 東京 \"C:\\Jeux\""),
        RegValue::binary("Données", &(0..300u32).map(|i| (i % 251) as u8).collect::<Vec<_>>()),
        RegValue::text("Liste", REG_MULTI_SZ, "un\0deux\0"),
    ]
}

struct Pc {
    tree: SteamTree,
    dirs: WindowsDirs,
    registry: Arc<MemoryRegistry>,
}

impl Pc {
    fn new(linked: &Linked) -> Self {
        let drive = linked.dir.path().join("C");
        let tree = SteamTree::new(&drive.join("Users/Ana"));
        tree.game(6, "Jeu Registre");
        let dirs = WindowsDirs::under_profile(&tree.home, &drive, "Ana");
        let registry = Arc::new(MemoryRegistry::default());
        Self { tree, dirs, registry }
    }

    fn host(&self) -> Host {
        Host::Windows(self.dirs.clone())
    }

    fn access(&self) -> RegistryAccess {
        RegistryAccess::with_windows(self.registry.clone())
    }

    fn scan(&self) -> Vec<DetectedGame> {
        let manifest = manifest();
        let mut options = ScanOptions::new(self.host());
        options.steam_roots = Some(vec![self.tree.root.clone()]);
        options.manifest = Some(&manifest);
        options.registry = Some(self.access());
        scan(&options).games
    }
}

struct Deck {
    tree: SteamTree,
    compat: PathBuf,
}

impl Deck {
    fn new(linked: &Linked) -> Self {
        let tree = SteamTree::new(&linked.dir.path().join("home"));
        tree.game(6, "Jeu Registre");
        let compat = tree.prefix(6);
        fs::write(compat.join("pfx/user.reg"), DECK_USER_REG).unwrap();
        Self { tree, compat }
    }

    fn user_reg(&self) -> String {
        fs::read_to_string(self.compat.join("pfx/user.reg")).unwrap()
    }

    fn documents(&self) -> PathBuf {
        self.compat.join("pfx/drive_c/users/steamuser/Documents/Jeu Registre")
    }

    fn scan_with(&self, registry: Option<RegistryAccess>) -> Vec<DetectedGame> {
        let manifest = manifest();
        let mut options = ScanOptions::new(self.tree.host());
        options.steam_roots = Some(vec![self.tree.root.clone()]);
        options.manifest = Some(&manifest);
        options.registry = registry;
        scan(&options).games
    }

    fn scan(&self) -> Vec<DetectedGame> {
        self.scan_with(Some(RegistryAccess::system()))
    }

    async fn check(&self, linked: &Linked, checker: &mut Checker) -> Vec<Result<SyncOutcome, RestoreError>> {
        let syncer = Syncer::new(&linked.engine, self.tree.host(), idle());
        let fingerprint = install_fingerprint(&self.tree.host(), Some(std::slice::from_ref(&self.tree.root)));
        let report = checker
            .check(
                &syncer,
                Some(fingerprint),
                || async { Some(self.scan()) },
                |_| false,
                |_| {},
            )
            .await;
        report.outcomes.into_iter().map(|(_, _, result)| result).collect()
    }
}

fn registry_file(game: &DetectedGame) -> PathBuf {
    game.files
        .iter()
        .find(|f| f.logical.as_str() == ENTRY)
        .unwrap_or_else(|| panic!("clé de registre absente : {:?}", game.files))
        .path
        .clone()
}

async fn summary(linked: &Linked) -> GameSummary {
    linked
        .engine
        .client()
        .game(&GAME.parse().unwrap())
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn windows_registry_goes_to_a_proton_prefix_and_comes_back() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc_link = link(&server, "PC Windows").await;
    let pc = Pc::new(&pc_link);
    pc.registry.set("Software\\Studio\\Jeu Registre", game_values(42));
    pc.registry.set(
        "Software\\Studio\\Jeu Registre\\Slots\\Slot 1",
        vec![RegValue::dword("Niveau", 3)],
    );
    pc.registry
        .set("Software\\Studio\\Autre", vec![RegValue::dword("x", 1)]);
    write_old(&pc.dirs.documents.join("Jeu Registre/save.dat"), b"partie PC");
    let games = pc.scan();
    let game = find(&games, GAME);
    assert!(!game.registry_ignored);
    let pc_export = fs::read(registry_file(game)).unwrap();
    let parsed = RegistryExport::parse(&pc_export).unwrap();
    assert_eq!(parsed.root(), &RegistryKeyPath::parse(KEY).unwrap());
    assert_eq!(parsed.keys().len(), 3, "clé, Slots et Slot 1");
    sent(pc_link.engine.backup(game, SnapshotReason::Manual).await.unwrap());

    let deck_link = link(&server, "Steam Deck").await;
    let deck = Deck::new(&deck_link);
    let mut checker = Checker::new();
    let outcomes = deck.check(&deck_link, &mut checker).await;
    assert!(
        matches!(outcomes.as_slice(), [Ok(SyncOutcome::Retrieved(_))]),
        "{outcomes:?}"
    );
    assert_eq!(fs::read(deck.documents().join("save.dat")).unwrap(), b"partie PC");
    let user_reg = deck.user_reg();
    assert!(user_reg.contains("[Software\\\\Studio\\\\Jeu Registre] "), "{user_reg}");
    assert!(user_reg.contains("[Software\\\\Studio\\\\Jeu Registre\\\\Slots\\\\Slot 1] "));
    assert!(user_reg.contains("\"Score\"=dword:0000002a"));
    assert!(
        user_reg.contains("[Software\\\\Wine\\\\DllOverrides] 1764460000\n#time=1dc612c46b3b9a0\n\"d3d11\"=\"native\"")
    );
    assert!(!user_reg.contains("Autre"), "seules les clés du manifeste voyagent");
    let deck_games = deck.scan();
    assert_eq!(
        fs::read(registry_file(find(&deck_games, GAME))).unwrap(),
        pc_export,
        "même export canonique sous Windows et sous Proton"
    );
    let copies = restore::safety_copies(&deck_link.state);
    assert_eq!(copies.len(), 1);
    assert_eq!(
        fs::read_to_string(copies[0].dir.join("user.reg")).unwrap(),
        DECK_USER_REG,
        "copie complète de user.reg avant l'écriture"
    );

    fs::write(
        deck.compat.join("pfx/user.reg"),
        deck.user_reg().replace("dword:0000002a", "dword:00000063"),
    )
    .unwrap();
    let from_deck = sent(
        deck_link
            .engine
            .backup(find(&deck.scan(), GAME), SnapshotReason::Auto)
            .await
            .unwrap(),
    );
    assert!(!from_deck.needs_review);

    let syncer = Syncer::new(&pc_link.engine, pc.host(), idle()).with_registry(pc.access());
    common::age_saves(find(&pc.scan(), GAME));
    let games = pc.scan();
    let outcome = syncer
        .sync_game(
            find(&games, GAME),
            Some(&summary(&pc_link).await),
            SyncMode::Background {
                running: false,
                reinstalled: false,
            },
        )
        .await
        .unwrap();
    assert!(matches!(outcome, SyncOutcome::Retrieved(_)), "{outcome:?}");
    let values = pc.registry.get("Software\\Studio\\Jeu Registre").unwrap();
    assert!(values.contains(&RegValue::dword("Score", 99)), "{values:?}");
    assert_eq!(values.len(), 5);
    assert!(
        pc.registry
            .get("Software\\Studio\\Jeu Registre\\Slots\\Slot 1")
            .is_some()
    );
    assert!(
        pc.registry.get("Software\\Studio\\Autre").is_some(),
        "rien d'autre n'est touché"
    );
    assert_eq!(
        pc_link
            .engine
            .backup(find(&pc.scan(), GAME), SnapshotReason::Auto)
            .await
            .unwrap(),
        BackupOutcome::UpToDate,
        "aller-retour sans perte ni différence"
    );

    let restorer = Restorer::new(&pc_link.engine, pc.host(), idle()).with_registry(pc.access());
    restorer.undo_last_restore(&GAME.parse().unwrap()).await.unwrap();
    let back = pc.registry.get("Software\\Studio\\Jeu Registre").unwrap();
    assert!(
        back.contains(&RegValue::dword("Score", 42)),
        "Annuler remet le registre d'avant"
    );
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_server_support_the_registry_stays_home() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let linked = link(&server, "Steam Deck").await;
    let deck = Deck::new(&linked);
    let mut with_key = DECK_USER_REG.to_owned();
    with_key.push_str("\n[Software\\\\Studio\\\\Jeu Registre] 1764460000\n\"Score\"=dword:00000007\n");
    fs::write(deck.compat.join("pfx/user.reg"), with_key).unwrap();
    write_old(&deck.documents().join("save.dat"), b"partie");

    let mut info = linked.engine.client().info().await.unwrap();
    info.features.clear();
    remember_server(&linked.state, &info).unwrap();
    assert!(scan_access(&linked.state).is_none(), "serveur v0.1 : registre ignoré");
    let games = deck.scan_with(scan_access(&linked.state));
    let game = find(&games, GAME);
    assert!(game.registry_ignored);
    assert!(game.files.iter().all(|f| f.logical.as_str() != ENTRY));
    sent(linked.engine.backup(game, SnapshotReason::Manual).await.unwrap());
    let first = versions(&linked, GAME).await;
    assert_eq!(first[0].file_count, 1, "les fichiers partent quand même");

    assert!(
        refresh_server_support(linked.engine.client(), &linked.state)
            .await
            .unwrap()
    );
    assert!(server_supported(&linked.state));
    let games = deck.scan_with(scan_access(&linked.state));
    let game = find(&games, GAME);
    assert!(!game.registry_ignored);
    sent(linked.engine.backup(game, SnapshotReason::Manual).await.unwrap());
    assert_eq!(versions(&linked, GAME).await[0].file_count, 2);
    stop(server).await;
}

async fn upload(linked: &Linked, content: &[u8]) -> Sha256 {
    let hash = Sha256::digest(content);
    linked
        .engine
        .client()
        .put_blob_bytes(&hash, content.to_vec())
        .await
        .unwrap();
    hash
}

fn entry(path: &str, content: &[u8]) -> Entry {
    Entry {
        path: LogicalPath::parse(path).unwrap(),
        sha256: Sha256::digest(content),
        size: content.len() as u64,
        mtime_ms: UnixMillis(1_764_424_800_000),
    }
}

fn export(key: &str, score: u32) -> Vec<u8> {
    RegistryExport::new(
        RegistryKeyPath::parse(key).unwrap(),
        vec![RegKey {
            path: Vec::new(),
            values: vec![RegValue::dword("Score", score)],
        }],
    )
    .unwrap()
    .to_bytes()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_this_games_keys_are_ever_written() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let rogue = link(&server, "Appareil compromis").await;
    let save = b"partie".as_slice();
    let spy = export("HKEY_CURRENT_USER/Software/Autre Studio/Espion", 1);
    let parent_key = export("HKEY_CURRENT_USER/Software/Studio", 1);
    upload(&rogue, save).await;
    upload(&rogue, &spy).await;
    upload(&rogue, &parent_key).await;
    let request = CreateSnapshotRequest {
        parent: None,
        reason: SnapshotReason::Manual,
        captured_at_ms: UnixMillis::now(),
        game_name: None,
        entries: vec![
            entry("<winDocuments>/Jeu Registre/save.dat", save),
            entry("<winRegistry>/HKEY_CURRENT_USER/Software/Autre Studio/Espion.reg", &spy),
            entry("<winRegistry>/HKEY_CURRENT_USER/Software/Studio.reg", &parent_key),
        ],
    };
    rogue
        .engine
        .client()
        .create_snapshot(&GAME.parse().unwrap(), &request)
        .await
        .unwrap();

    let linked = link(&server, "Steam Deck").await;
    let deck = Deck::new(&linked);
    let mut checker = Checker::new();
    let outcomes = deck.check(&linked, &mut checker).await;
    assert!(
        matches!(outcomes.as_slice(), [Ok(SyncOutcome::Blocked(b))] if b == &[Blocker::UnusualFiles(2)]),
        "pas de récupération automatique : {outcomes:?}"
    );
    assert_eq!(deck.user_reg(), DECK_USER_REG);

    let restorer = Restorer::new(&linked.engine, deck.tree.host(), idle());
    let games = deck.scan();
    let plan = restorer
        .plan_restore(find(&games, GAME), VersionChoice::Latest, RestoreOptions::default())
        .await
        .unwrap();
    assert!(plan.is_ready(), "{:?}", plan.blockers);
    assert_eq!(
        plan.ignored.len(),
        2,
        "autre clé et clé parente : montrées, jamais écrites"
    );
    restorer.apply(&plan).await.unwrap();
    assert_eq!(fs::read(deck.documents().join("save.dat")).unwrap(), b"partie");
    assert_eq!(deck.user_reg(), DECK_USER_REG, "même en restauration manuelle");

    let disguised = export("HKEY_CURRENT_USER/Software/Autre Studio/Espion", 2);
    upload(&rogue, &disguised).await;
    upload(&rogue, b"autre partie").await;
    let head = summary(&rogue).await.head.unwrap().id;
    let request = CreateSnapshotRequest {
        parent: Some(head),
        reason: SnapshotReason::Manual,
        captured_at_ms: UnixMillis::now(),
        game_name: None,
        entries: vec![
            entry("<winDocuments>/Jeu Registre/save.dat", b"autre partie"),
            entry(ENTRY, &disguised),
        ],
    };
    rogue
        .engine
        .client()
        .create_snapshot(&GAME.parse().unwrap(), &request)
        .await
        .unwrap();
    let games = deck.scan();
    let plan = restorer
        .plan_restore(find(&games, GAME), VersionChoice::Latest, RestoreOptions::default())
        .await
        .unwrap();
    assert!(plan.is_ready(), "{:?}", plan.blockers);
    let refused = restorer.apply(&plan).await.unwrap_err();
    assert!(refused.to_string().contains("registre"), "{refused}");
    assert_eq!(
        deck.user_reg(),
        DECK_USER_REG,
        "contenu qui vise une autre clé : rien n'est écrit"
    );
    assert_eq!(fs::read(deck.documents().join("save.dat")).unwrap(), b"partie");
    stop(server).await;
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_written_while_wine_uses_the_prefix() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc_link = link(&server, "PC Windows").await;
    let pc = Pc::new(&pc_link);
    pc.registry.set("Software\\Studio\\Jeu Registre", game_values(1));
    sent(
        pc_link
            .engine
            .backup(find(&pc.scan(), GAME), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let linked = link(&server, "Steam Deck").await;
    let deck = Deck::new(&linked);
    let mut wineserver = std::process::Command::new("sleep")
        .arg("60")
        .env("WINEPREFIX", deck.compat.join("pfx"))
        .spawn()
        .unwrap();
    let restorer = Restorer::new(&linked.engine, deck.tree.host(), idle());
    let mut blockers = Vec::new();
    for _ in 0..100 {
        let games = deck.scan();
        let plan = restorer
            .plan_restore(find(&games, GAME), VersionChoice::Latest, RestoreOptions::default())
            .await
            .unwrap();
        blockers = plan.blockers;
        if !blockers.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    wineserver.kill().unwrap();
    wineserver.wait().unwrap();
    assert_eq!(blockers, [Blocker::GameRunning]);
    assert_eq!(deck.user_reg(), DECK_USER_REG);
    let games = deck.scan();
    let plan = restorer
        .plan_restore(find(&games, GAME), VersionChoice::Latest, RestoreOptions::default())
        .await
        .unwrap();
    assert!(plan.is_ready(), "Wine arrêté : {:?}", plan.blockers);
    stop(server).await;
}

/// Un dossier de saves qui contiendrait le cache de l'app ne fait pas d'une clé quelconque une clé connue du jeu.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_folder_holding_the_cache_lets_no_key_through() {
    use savesync_agent::detect::{GameSource, SaveLocation};

    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let rogue = link(&server, "Appareil compromis").await;
    let key = "custom:6f1c3c4e-1f43-4a6b-9a54-1f0b8a2f6c11";
    let spy = export("HKEY_CURRENT_USER/Software/Autre Studio/Espion", 1);
    upload(&rogue, b"partie").await;
    upload(&rogue, &spy).await;
    let request = CreateSnapshotRequest {
        parent: None,
        reason: SnapshotReason::Manual,
        captured_at_ms: UnixMillis::now(),
        game_name: Some("Jeu ajouté".into()),
        entries: vec![
            entry("<base>/save.dat", b"partie"),
            entry("<winRegistry>/HKEY_CURRENT_USER/Software/Autre Studio/Espion.reg", &spy),
        ],
    };
    rogue
        .engine
        .client()
        .create_snapshot(&key.parse().unwrap(), &request)
        .await
        .unwrap();

    let linked = link(&server, "PC Windows").await;
    let pc = Pc::new(&linked);
    let folder = pc.dirs.local_app_data.clone();
    assert!(pc.host().cache_dir().starts_with(&folder));
    let mut game = common::hand_game(key, "Jeu ajouté", &[]);
    game.source = GameSource::Manual;
    game.install_dir = Some(folder.clone());
    game.save_locations = vec![SaveLocation::dir(&folder)];
    let restorer = Restorer::new(&linked.engine, pc.host(), idle()).with_registry(pc.access());
    let plan = restorer
        .plan_restore(&game, VersionChoice::Latest, RestoreOptions::default())
        .await
        .unwrap();
    assert!(plan.is_ready(), "{:?}", plan.blockers);
    assert_eq!(plan.ignored.len(), 1, "{:?}", plan.ignored);
    restorer.apply(&plan).await.unwrap();
    assert_eq!(fs::read(folder.join("save.dat")).unwrap(), b"partie");
    assert!(pc.registry.get("Software\\Autre Studio\\Espion").is_none());
    stop(server).await;
}
