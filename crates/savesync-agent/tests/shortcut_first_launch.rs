use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

use savesync_agent::detect::{DetectedGame, Host, Manifest, ScanOptions, WindowsDirs, install_fingerprint, scan};
use savesync_agent::engine::watch::{self, GameProbe, SyncSetup, Watch, WatchConfig, WatchEvent};
use savesync_agent::restore::Blocker;
use savesync_agent::state::AsideKind;
use savesync_agent::sync::{CheckReport, Checker, SyncOutcome, Syncer};
use savesync_core::{GameKey, SnapshotReason};
use tokio::sync::{mpsc, oneshot};

mod common;

use common::{ACCOUNT, Linked, STEAM_ID64_BASE, SteamTree, idle, link, sent, start_server, stop, write_old};

const FOLDER: &str = "DEATH STRANDING 2 - ON THE BEACH";
const TITLE: &str = "Death Stranding 2: On the Beach";
const APPID: u32 = 3_123_456_789;

/// Écrit à la main : jamais d'extrait du vrai manifeste.
const MANIFEST: &str = r#"---
"Death Stranding 2: On the Beach":
  files:
    <winDocuments>/DEATH STRANDING 2 - ON THE BEACH:
      tags:
        - save
      when:
        - os: windows
  installDir:
    DEATH STRANDING 2 - ON THE BEACH: {}
  launch:
    <base>/DS2.exe:
      - when:
          - os: windows
  steam:
    id: 999777
"#;

fn manifest() -> Manifest {
    Manifest::from_yaml(MANIFEST.as_bytes()).unwrap().manifest
}

fn key_of(name: &str) -> GameKey {
    GameKey::non_steam_from_name(name)
}

/// `shortcuts.vdf` binaire, comme Steam l'écrit quand on ajoute un jeu non-Steam.
fn shortcuts_vdf(appid: u32, name: &str, exe: &Path, start_dir: &Path) -> Vec<u8> {
    let mut out = vec![0];
    out.extend_from_slice(b"shortcuts\0");
    out.push(0);
    out.extend_from_slice(b"0\0");
    out.push(2);
    out.extend_from_slice(b"appid\0");
    out.extend_from_slice(&appid.to_le_bytes());
    for (field, value) in [
        ("AppName", name.to_owned()),
        ("Exe", format!("\"{}\"", exe.display())),
        ("StartDir", format!("\"{}\"", start_dir.display())),
    ] {
        out.push(1);
        out.extend_from_slice(field.as_bytes());
        out.push(0);
        out.extend_from_slice(value.as_bytes());
        out.push(0);
    }
    out.extend_from_slice(&[8, 8, 8]);
    out
}

/// Écrit d'un coup : une empreinte prise à mi-écriture changerait encore une fois le fichier complet écrit.
fn add_shortcut(steam_root: &Path, appid: u32, name: &str, game_dir: &Path) {
    let path = steam_root.join(format!("userdata/{ACCOUNT}/config/shortcuts.vdf"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let partial = path.with_extension("vdf.part");
    fs::write(
        &partial,
        shortcuts_vdf(appid, name, &game_dir.join("DS2.exe"), game_dir),
    )
    .unwrap();
    fs::rename(partial, path).unwrap();
}

/// Les fichiers du jeu, installés hors de Steam bien avant l'ajout du raccourci.
fn install_game(dir: &Path) {
    write_old(&dir.join("DS2.exe"), b"MZ");
}

fn find<'g>(games: &'g [DetectedGame], key: &GameKey) -> &'g DetectedGame {
    games
        .iter()
        .find(|g| &g.key == key)
        .unwrap_or_else(|| panic!("{key} non détecté"))
}

/// Le PC Windows : le même jeu, ajouté à Steam comme raccourci du même nom.
async fn windows_part(server: &savesync_server::RunningServer, name: &str) -> Linked {
    let pc = link(server, "PC Bureau").await;
    let drive = pc.dir.path().join("C");
    let root = drive.join("Program Files (x86)/Steam");
    fs::create_dir_all(root.join("steamapps")).unwrap();
    write_old(&root.join("appcache/appinfo.vdf"), &common::EMPTY_APPINFO);
    let users = format!(
        "\"users\"\n{{\n\t\"{}\"\n\t{{\n\t\t\"AccountName\"\t\t\"ana\"\n\t\t\"MostRecent\"\t\t\"1\"\n\t}}\n}}\n",
        STEAM_ID64_BASE + u64::from(ACCOUNT)
    );
    write_old(&root.join("config/loginusers.vdf"), users.as_bytes());
    let game_dir = drive.join("Jeux").join(FOLDER);
    install_game(&game_dir);
    add_shortcut(&root, 3_987_654_321, name, &game_dir);
    let dirs = WindowsDirs::under_profile(&drive.join("Users/Ana"), &drive, "Ana");
    let saves = dirs.documents.join(FOLDER);
    write_old(&saves.join("SAVEDATA/slot0.dat"), b"partie du PC, chapitre 9");
    write_old(&saves.join("profile.dat"), b"profil du PC");
    let mut options = ScanOptions::new(Host::Windows(dirs));
    options.steam_roots = Some(vec![root]);
    let manifest = manifest();
    options.manifest = Some(&manifest);
    let games = scan(&options).games;
    let game = find(&games, &key_of(name));
    assert_eq!(game.manifest_titles, [TITLE], "retrouvé dans le manifeste");
    sent(pc.engine.backup(game, SnapshotReason::Manual).await.unwrap());
    pc
}

/// Bazzite connaît déjà ses jeux installés ; le raccourci est ajouté ensuite, pour des fichiers déjà là.
async fn bazzite(server: &savesync_server::RunningServer, name: &str) -> (Linked, Arc<SteamTree>) {
    let deck = link(server, "Bazzite").await;
    let tree = Arc::new(SteamTree::new(&deck.dir.path().join("home")));
    install_game(&tree.home.join("Games").join(FOLDER));
    let mut checker = Checker::new();
    let before = check(&deck, &tree, &mut checker).await;
    assert!(before.outcomes.is_empty(), "{:?}", before.outcomes);
    tokio::time::sleep(Duration::from_millis(50)).await;
    add_shortcut(&tree.root, APPID, name, &tree.home.join("Games").join(FOLDER));
    (deck, tree)
}

async fn check(linked: &Linked, tree: &SteamTree, checker: &mut Checker) -> CheckReport {
    let syncer = Syncer::new(&linked.engine, tree.host(), idle()).with_lock_wait(Duration::from_secs(5));
    let fingerprint = install_fingerprint(&tree.host(), Some(std::slice::from_ref(&tree.root)));
    let manifest = manifest();
    checker
        .check(
            &syncer,
            Some(fingerprint),
            || async { Some(tree.scan(&manifest)) },
            |_| false,
            |_| {},
        )
        .await
}

fn compatdata(tree: &SteamTree) -> PathBuf {
    tree.root.join(format!("steamapps/compatdata/{APPID}"))
}

fn proton_saves(tree: &SteamTree) -> PathBuf {
    compatdata(tree)
        .join("pfx/drive_c/users/steamuser/Documents")
        .join(FOLDER)
}

/// Proton crée `pfx` au lancement, puis le jeu écrit ses fichiers.
fn play_first_launch(tree: &SteamTree) {
    let compat = compatdata(tree);
    fs::create_dir_all(compat.join("pfx/drive_c/windows")).unwrap();
    write_old(&compat.join("pfx/system.reg"), b"sys");
    write_old(&compat.join("pfx/user.reg"), b"usr");
    let saves = proton_saves(tree);
    fs::create_dir_all(saves.join("SAVEDATA")).unwrap();
    // Partie finie depuis plus de 2 min : la retenue « vient d'écrire » est testée ailleurs.
    write_old(&saves.join("SAVEDATA/slot0.dat"), b"premier lancement, prologue");
    write_old(&saves.join("profile.dat"), b"profil de Bazzite");
}

/// Raccourci nommé librement des deux côtés : le dossier du jeu le retrouve dans le manifeste.
#[tokio::test(flavor = "multi_thread")]
async fn a_shortcut_named_freely_is_found_by_its_folder() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let name = "Death Stranding 2";
    let _pc = windows_part(&server, name).await;
    let (_deck, tree) = bazzite(&server, name).await;
    let key = key_of(name);
    let games = tree.scan(&manifest());
    let shortcut = find(&games, &key);
    assert_eq!(shortcut.manifest_titles, [TITLE]);
    assert!(shortcut.files.is_empty(), "pas encore lancé");
    stop(server).await;
}

/// Raccourci lancé par Proton : sa partie est en place dans le `compatdata` de son appid avant le premier lancement.
#[tokio::test(flavor = "multi_thread")]
async fn a_shortcut_run_by_proton_gets_its_part_before_the_first_launch() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let _pc = windows_part(&server, TITLE).await;
    let (deck, tree) = bazzite(&server, TITLE).await;
    let key = key_of(TITLE);
    deck.state.set_prefill(true).unwrap();
    let mut checker = Checker::new();
    let without = check(&deck, &tree, &mut checker).await;
    assert!(
        !compatdata(&tree).exists(),
        "sans outil choisi : {:?}",
        without.outcomes
    );

    tree.compat_tools(&[(APPID, "proton_9")]);
    let report = check(&deck, &tree, &mut Checker::new()).await;
    let outcome = report.outcomes.iter().find(|(k, _, _)| k == &key).map(|(_, _, r)| r);
    assert!(
        matches!(outcome, Some(Ok(SyncOutcome::Retrieved(done))) if done.prefilled),
        "{outcome:?}"
    );
    assert_eq!(
        fs::read(proton_saves(&tree).join("SAVEDATA/slot0.dat")).unwrap(),
        b"partie du PC, chapitre 9"
    );
    assert!(!compatdata(&tree).join("pfx/user.reg").exists());
    stop(server).await;
}

static OPEN: AtomicU32 = AtomicU32::new(0);
static COUNTING: AtomicBool = AtomicBool::new(false);
static SCANS: AtomicUsize = AtomicUsize::new(0);
static IN_GAME: AtomicBool = AtomicBool::new(false);
static PRINTS: AtomicUsize = AtomicUsize::new(0);

struct Steam;

impl GameProbe for Steam {
    fn running(&mut self) -> io::Result<BTreeSet<u32>> {
        Ok(match OPEN.load(Ordering::SeqCst) {
            0 => BTreeSet::new(),
            appid => BTreeSet::from([appid]),
        })
    }
}

fn steam() -> Box<dyn GameProbe> {
    Box::new(Steam)
}

async fn next_event(
    received: &mut mpsc::UnboundedReceiver<WatchEvent>,
    what: &str,
    mut wanted: impl FnMut(&WatchEvent) -> bool,
) -> WatchEvent {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(30), received.recv())
            .await
            .unwrap_or_else(|_| panic!("{what} : délai dépassé"))
            .unwrap();
        if wanted(&event) {
            return event;
        }
    }
}

fn outcome_for<'r>(event: &'r WatchEvent, key: &GameKey) -> Option<&'r SyncOutcome> {
    match event {
        WatchEvent::Checked(report) => report
            .outcomes
            .iter()
            .find(|(k, _, _)| k == key)
            .and_then(|(_, _, result)| result.as_ref().ok()),
        _ => None,
    }
}

/// L'app tourne : le raccourci est noté dans les secondes qui suivent son ajout, avant le lancement, sans attendre la
/// vérification périodique ni relire le disque une seconde fois ; rien n'est relu pendant la partie, et la partie
/// vue est mise de côté à la fermeture du jeu.
#[tokio::test(flavor = "multi_thread")]
async fn the_running_app_notes_a_new_shortcut_before_its_first_launch() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let _pc = windows_part(&server, TITLE).await;
    let deck = link(&server, "Bazzite").await;
    let tree = Arc::new(SteamTree::new(&deck.dir.path().join("home")));
    let game_dir = tree.home.join("Games").join(FOLDER);
    install_game(&game_dir);
    tree.game(400, "Portal");
    let key = key_of(TITLE);

    let (scan_tree, print_tree) = (Arc::clone(&tree), Arc::clone(&tree));
    let setup = Watch {
        probe: steam(),
        scan: Arc::new(move || {
            if COUNTING.load(Ordering::SeqCst) {
                SCANS.fetch_add(1, Ordering::SeqCst);
            }
            scan_tree.scan(&manifest())
        }),
        config: WatchConfig {
            poll: Duration::from_millis(50),
            quiet: Duration::from_millis(100),
            check: Duration::from_secs(3600),
            installs: Duration::from_millis(100),
            ..WatchConfig::default()
        },
        sync: Some(SyncSetup {
            host: tree.host(),
            probe: steam,
            fingerprint: Arc::new(move || {
                if IN_GAME.load(Ordering::SeqCst) {
                    PRINTS.fetch_add(1, Ordering::SeqCst);
                }
                install_fingerprint(&print_tree.host(), Some(std::slice::from_ref(&print_tree.root)))
            }),
            live: None,
        }),
    };
    let (events, mut received) = mpsc::unbounded_channel();
    let (halt, halted) = oneshot::channel::<()>();
    let state = Arc::clone(&deck.state);
    let engine = deck.engine;
    let watcher = tokio::spawn(async move {
        let stop = async move {
            let _ = halted.await;
        };
        watch::run(&engine, setup, |event| drop(events.send(event)), stop).await;
    });

    // Le rattrapage du démarrage sauvegarde chaque jeu après son scan ; plus aucun scan n'est prévu avant une heure.
    next_event(
        &mut received,
        "rattrapage du démarrage",
        |event| matches!(event, WatchEvent::Backup { name, .. } if name == "Portal"),
    )
    .await;
    assert!(state.installed_games().unwrap().is_some());
    COUNTING.store(true, Ordering::SeqCst);
    add_shortcut(&tree.root, APPID, TITLE, &game_dir);
    let before = next_event(&mut received, "vérification après l'ajout", |event| {
        outcome_for(event, &key).is_some()
    })
    .await;
    assert!(
        matches!(outcome_for(&before, &key), Some(SyncOutcome::Blocked(b)) if b.contains(&Blocker::PrefixNeeded)),
        "{:?}",
        outcome_for(&before, &key)
    );
    assert_eq!(
        SCANS.load(Ordering::SeqCst),
        1,
        "la vérification reprend le scan qui a vu le raccourci"
    );

    fs::create_dir_all(compatdata(&tree)).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    OPEN.store(APPID, Ordering::SeqCst);
    next_event(&mut received, "début de partie", |event| {
        matches!(event, WatchEvent::GameStarted(APPID))
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    IN_GAME.store(true, Ordering::SeqCst);
    play_first_launch(&tree);
    tokio::time::sleep(Duration::from_millis(500)).await;
    IN_GAME.store(false, Ordering::SeqCst);
    OPEN.store(0, Ordering::SeqCst);
    assert_eq!(PRINTS.load(Ordering::SeqCst), 0, "aucune empreinte pendant la partie");

    let after = next_event(&mut received, "vérification après la partie", |event| {
        matches!(
            outcome_for(event, &key),
            Some(SyncOutcome::Retrieved(_) | SyncOutcome::BothChanged)
        )
    })
    .await;
    let _ = halt.send(());
    watcher.await.unwrap();
    let Some(SyncOutcome::Retrieved(done)) = outcome_for(&after, &key) else {
        panic!("{:?}", outcome_for(&after, &key));
    };
    assert_eq!(done.aside.as_ref().map(|a| a.kind), Some(AsideKind::Leftovers));
    assert!(!state.played_here(&key).unwrap());
    assert_eq!(
        fs::read(proton_saves(&tree).join("SAVEDATA/slot0.dat")).unwrap(),
        b"partie du PC, chapitre 9"
    );
    stop(server).await;
}
