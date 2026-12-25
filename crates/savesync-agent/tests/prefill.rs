use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use savesync_agent::detect::{Manifest, ScanOptions, install_fingerprint, scan};
use savesync_agent::engine::BackupOutcome;
use savesync_agent::restore::Blocker;
use savesync_agent::sync::{CheckReport, Checker, SyncOutcome, Syncer};
use savesync_core::SnapshotReason;

mod common;

use common::{Linked, SteamTree, find, idle, link, sent, start_server, stop, versions, write_old};

const GEO: u32 = 940_230;
const KEY: &str = "steam:940230";

/// Écrit à la main : jamais d'extrait du vrai manifeste.
const MANIFEST: &str = r#"---
Geoplanetical:
  files:
    <winAppData>/Geoplanetical/saves:
      tags:
        - save
      when:
        - os: windows
  steam:
    id: 940230
"#;

fn manifest() -> Manifest {
    Manifest::from_yaml(MANIFEST.as_bytes()).unwrap().manifest
}

fn compat(tree: &SteamTree) -> PathBuf {
    tree.root.join(format!("steamapps/compatdata/{GEO}"))
}

fn saves(tree: &SteamTree) -> PathBuf {
    compat(tree).join("pfx/drive_c/users/steamuser/AppData/Roaming/Geoplanetical/saves")
}

/// Le PC, sous Proton lui aussi, envoie sa partie.
async fn pc_part(server: &savesync_server::RunningServer) -> Linked {
    let pc = link(server, "PC Bureau").await;
    let tree = SteamTree::new(&pc.dir.path().join("home"));
    tree.game(GEO, "Geoplanetical");
    tree.compat_tools(&[(GEO, "proton_9")]);
    tree.prefix(GEO);
    write_old(&saves(&tree).join("France.gsav"), b"partie du PC, France conquise");
    write_old(&saves(&tree).join("Japon.gsav"), b"partie du PC, Japon en cours");
    let games = tree.scan(&manifest());
    sent(
        pc.engine
            .backup(find(&games, KEY), SnapshotReason::Manual)
            .await
            .unwrap(),
    );
    pc
}

struct Deck {
    linked: Linked,
    tree: SteamTree,
    checker: Checker,
}

impl Deck {
    async fn new(server: &savesync_server::RunningServer) -> Self {
        let linked = link(server, "Bazzite").await;
        linked.state.set_prefill(true).unwrap();
        let tree = SteamTree::new(&linked.dir.path().join("home"));
        Self {
            linked,
            tree,
            checker: Checker::new(),
        }
    }

    async fn check(&mut self) -> CheckReport {
        let syncer = Syncer::new(&self.linked.engine, self.tree.host(), idle()).with_lock_wait(Duration::from_secs(5));
        let tree = &self.tree;
        let fingerprint = install_fingerprint(&tree.host(), Some(std::slice::from_ref(&tree.root)));
        self.checker
            .check(
                &syncer,
                Some(fingerprint),
                || async { Some(tree.scan(&manifest())) },
                |_| false,
                |_| {},
            )
            .await
    }

    async fn outcome(&mut self) -> SyncOutcome {
        let report = self.check().await;
        let key = KEY.parse().unwrap();
        match report.outcomes.into_iter().find(|(k, _, _)| *k == key) {
            Some((_, _, result)) => result.unwrap(),
            None => SyncOutcome::UpToDate,
        }
    }

    fn written(&self) -> Vec<String> {
        let mut found = Vec::new();
        let mut dirs = vec![compat(&self.tree)];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else {
                    let inside = path.strip_prefix(compat(&self.tree)).unwrap();
                    found.push(inside.display().to_string().replace('\\', "/"));
                }
            }
        }
        found.sort();
        found
    }

    async fn backup(&self) -> BackupOutcome {
        let games = self.tree.scan(&manifest());
        self.linked
            .engine
            .backup(find(&games, KEY), SnapshotReason::Auto)
            .await
            .unwrap()
    }
}

/// Copie du prefix par défaut par Proton : seulement les fichiers absents.
fn proton_creates_the_prefix(tree: &SteamTree) {
    for (rel, content) in [
        ("pfx/system.reg", &b"sys"[..]),
        ("pfx/user.reg", b"usr"),
        (
            "pfx/drive_c/users/steamuser/AppData/Roaming/Geoplanetical/saves/France.gsav",
            b"vide",
        ),
        ("pfx/drive_c/windows/system32/kernel32.dll", b"MZ"),
        ("version", b"9.0"),
    ] {
        let path = compat(tree).join(rel);
        if !path.exists() {
            write_old(&path, content);
        }
    }
}

/// Le symptôme « lancer puis quitter » : la partie est en place dès la fin de l'installation, sans lancement.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_part_is_in_place_as_soon_as_the_installation_ends() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let _pc = pc_part(&server).await;
    let mut deck = Deck::new(&server).await;
    deck.tree.game(GEO, "Geoplanetical");
    deck.tree.compat_tools(&[(GEO, "proton_9")]);
    deck.tree.state_flags(GEO, 1026);
    let downloading = deck.outcome().await;
    assert!(
        !compat(&deck.tree).exists(),
        "téléchargement en cours : {downloading:?}"
    );

    deck.tree.state_flags(GEO, 4);
    let outcome = deck.outcome().await;
    let SyncOutcome::Retrieved(done) = outcome else {
        panic!("partie attendue : {outcome:?}");
    };
    assert!(done.prefilled);
    assert_eq!(
        deck.written(),
        [
            "pfx/drive_c/users/steamuser/AppData/Roaming/Geoplanetical/saves/France.gsav",
            "pfx/drive_c/users/steamuser/AppData/Roaming/Geoplanetical/saves/Japon.gsav",
        ],
        "ni user.reg, ni system.reg, ni version"
    );
    let key = KEY.parse().unwrap();
    assert!(deck.linked.state.head(&key).unwrap().is_some(), "base = tête");

    proton_creates_the_prefix(&deck.tree);
    assert_eq!(
        fs::read(saves(&deck.tree).join("France.gsav")).unwrap(),
        b"partie du PC, France conquise"
    );
    fs::write(
        saves(&deck.tree).join("France.gsav"),
        b"partie du PC, France et Espagne",
    )
    .unwrap();
    let played = sent(deck.backup().await);
    assert_eq!(played.snapshot.reason, SnapshotReason::Auto);
    assert!(!played.needs_review && !played.restarted);
    assert_eq!(deck.linked.state.fresh(&key).unwrap(), None, "synchro normale ensuite");
    stop(server).await;
}

/// Mauvais prefix ou partie neuve : la première version après la mise en place garde les deux parties.
#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_looks_restarted_after_the_prefill_keeps_both() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = pc_part(&server).await;
    let mut deck = Deck::new(&server).await;
    deck.tree.game(GEO, "Geoplanetical");
    deck.tree.compat_tools(&[(GEO, "proton_9")]);
    assert!(matches!(deck.outcome().await, SyncOutcome::Retrieved(_)));
    proton_creates_the_prefix(&deck.tree);
    fs::write(saves(&deck.tree).join("France.gsav"), b"2k").unwrap();
    fs::remove_file(saves(&deck.tree).join("Japon.gsav")).unwrap();
    let restarted = sent(deck.backup().await);
    assert!(restarted.restarted);
    assert_eq!(restarted.snapshot.reason, SnapshotReason::Conflict);
    assert!(restarted.needs_review, "les deux gardées, rien récupéré ailleurs");
    assert_eq!(versions(&pc, KEY).await.len(), 2);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_written_when_anything_is_in_doubt() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let _pc = pc_part(&server).await;
    let mut deck = Deck::new(&server).await;
    deck.tree.game(GEO, "Geoplanetical");

    let waiting = |outcome: &SyncOutcome| matches!(outcome, SyncOutcome::Blocked(b) if b == &[Blocker::PrefixNeeded]);
    let outcome = deck.outcome().await;
    assert!(waiting(&outcome), "sans outil de compatibilité : {outcome:?}");
    deck.tree.compat_tools(&[(0, "proton_experimental")]);
    let outcome = deck.outcome().await;
    assert!(
        waiting(&outcome),
        "Steam Play par défaut, oslist inconnue : {outcome:?}"
    );
    assert!(!compat(&deck.tree).exists());

    deck.tree.compat_tools(&[(GEO, "proton_9")]);
    deck.linked.state.set_prefill(false).unwrap();
    assert!(waiting(&deck.outcome().await), "coupe-circuit");
    assert!(!compat(&deck.tree).exists());
    deck.linked.state.set_prefill(true).unwrap();

    // Un fichier déjà là, que le scan ne voit pas (prefix pas prêt) : tout est annulé.
    write_old(&saves(&deck.tree).join("Japon.gsav"), b"reste d'une installation");
    let outcome = deck.outcome().await;
    assert!(waiting(&outcome), "{outcome:?}");
    assert_eq!(
        deck.written(),
        ["pfx/drive_c/users/steamuser/AppData/Roaming/Geoplanetical/saves/Japon.gsav"]
    );
    fs::remove_dir_all(compat(&deck.tree)).unwrap();

    deck.tree.cloud(GEO);
    let outcome = deck.outcome().await;
    assert!(
        matches!(&outcome, SyncOutcome::Held(_)) || waiting(&outcome),
        "Steam Cloud : {outcome:?}"
    );
    assert!(!compat(&deck.tree).exists());
    stop(server).await;
}

/// Désinstallé puis réinstallé : la partie revient sans lancement.
#[tokio::test(flavor = "multi_thread")]
async fn a_reinstalled_game_gets_its_part_back_without_a_launch() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let _pc = pc_part(&server).await;
    let mut deck = Deck::new(&server).await;
    deck.tree.game(GEO, "Geoplanetical");
    deck.tree.compat_tools(&[(GEO, "proton_9")]);
    assert!(matches!(deck.outcome().await, SyncOutcome::Retrieved(_)));
    proton_creates_the_prefix(&deck.tree);

    fs::remove_dir_all(compat(&deck.tree)).unwrap();
    fs::remove_file(deck.tree.root.join(format!("steamapps/appmanifest_{GEO}.acf"))).unwrap();
    fs::remove_dir_all(deck.tree.root.join("steamapps/common/Geoplanetical")).unwrap();
    deck.check().await;
    deck.tree.game(GEO, "Geoplanetical");
    let outcome = deck.outcome().await;
    let SyncOutcome::Retrieved(done) = outcome else {
        panic!("partie attendue : {outcome:?}");
    };
    assert!(done.prefilled);
    assert_eq!(
        fs::read(saves(&deck.tree).join("Japon.gsav")).unwrap(),
        b"partie du PC, Japon en cours"
    );
    stop(server).await;
}

/// Lancé par Steam, SaveSync reçoit le prefix du jeu : plus de doute sur Proton pour ce jeu-là.
#[test]
fn the_prefix_given_by_steam_lifts_the_doubt_for_this_game_only() {
    let root = tempfile::tempdir().unwrap();
    let tree = SteamTree::new(root.path());
    tree.game(GEO, "Geoplanetical");
    tree.compat_tools(&[(0, "proton_experimental")]);
    let manifest = manifest();
    let pending = |hint: Option<PathBuf>| {
        let mut options = ScanOptions::new(tree.host());
        options.steam_roots = Some(vec![tree.root.clone()]);
        options.manifest = Some(&manifest);
        options.compat_dir = hint;
        let games = scan(&options).games;
        find(&games, KEY).pending_prefix.clone()
    };
    assert_eq!(pending(None), None, "Steam Play par défaut, oslist inconnue");
    assert_eq!(pending(Some(tree.root.join("steamapps/compatdata/70"))), None);
    let given = pending(Some(compat(&tree))).expect("prefix donné par Steam");
    assert_eq!(given.dir, compat(&tree));
    assert!(!given.save_locations.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_linux_runtime_mapping_is_not_proton() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let _pc = pc_part(&server).await;
    let mut deck = Deck::new(&server).await;
    deck.tree.game(GEO, "Geoplanetical");
    deck.tree.compat_tools(&[(GEO, "steamlinuxruntime_sniper")]);
    let outcome = deck.outcome().await;
    assert!(
        !compat(&deck.tree).exists(),
        "pfx créé pour un outil qui n'est pas Proton : {outcome:?}"
    );
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_moves_between_the_prefill_and_the_first_launch() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = pc_part(&server).await;
    let mut deck = Deck::new(&server).await;
    deck.tree.game(GEO, "Geoplanetical");
    deck.tree.compat_tools(&[(GEO, "proton_9")]);
    assert!(matches!(deck.outcome().await, SyncOutcome::Retrieved(_)));
    let before = deck.written();
    for _ in 0..3 {
        deck.outcome().await;
    }
    deck.backup().await;
    assert_eq!(deck.written(), before);
    assert_eq!(versions(&pc, KEY).await.len(), 1);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_save_slot_beside_the_placed_ones_is_not_a_restart() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let _pc = pc_part(&server).await;
    let mut deck = Deck::new(&server).await;
    deck.tree.game(GEO, "Geoplanetical");
    deck.tree.compat_tools(&[(GEO, "proton_9")]);
    assert!(matches!(deck.outcome().await, SyncOutcome::Retrieved(_)));
    proton_creates_the_prefix(&deck.tree);
    fs::write(
        saves(&deck.tree).join("Allemagne.gsav"),
        b"nouvelle sauvegarde, meme partie",
    )
    .unwrap();
    let played = sent(deck.backup().await);
    assert!(!played.restarted, "jeu qui écrit un fichier par sauvegarde");
    assert_eq!(played.snapshot.reason, SnapshotReason::Auto);
    assert!(!played.needs_review);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_retrieval_ends_the_guard_of_the_prefill() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = pc_part(&server).await;
    let mut deck = Deck::new(&server).await;
    deck.tree.game(GEO, "Geoplanetical");
    deck.tree.compat_tools(&[(GEO, "proton_9")]);
    assert!(matches!(deck.outcome().await, SyncOutcome::Retrieved(_)));
    proton_creates_the_prefix(&deck.tree);
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    fs::write(saves(&pc_tree).join("Allemagne.gsav"), b"le PC a continue").unwrap();
    let games = pc_tree.scan(&manifest());
    sent(pc.engine.backup(find(&games, KEY), SnapshotReason::Auto).await.unwrap());
    let outcome = deck.outcome().await;
    assert!(matches!(outcome, SyncOutcome::Retrieved(_)), "{outcome:?}");
    assert_eq!(deck.linked.state.fresh(&KEY.parse().unwrap()).unwrap(), None);
    fs::write(
        saves(&deck.tree).join("Allemagne.gsav"),
        b"le Deck continue la meme partie",
    )
    .unwrap();
    let played = sent(deck.backup().await);
    assert!(!played.restarted, "garde-fou périmé après une récupération ordinaire");
    assert!(!played.needs_review);
    stop(server).await;
}
