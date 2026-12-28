use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use savesync_agent::client::ServerClient;
use savesync_agent::detect::shared::confirm;
use savesync_agent::detect::{DetectedGame, Manifest, ScanOptions, install_fingerprint, scan_remembering};
use savesync_agent::engine::watch::{self, GameProbe, Watch, WatchConfig};
use savesync_agent::engine::{BackupOutcome, Engine, SentVersion};
use savesync_agent::restore::{Blocker, RestoreError, RestoreOptions, Restorer, VersionChoice, safety_copies};
use savesync_agent::state::{LaunchSession, SessionKind};
use savesync_agent::sync::{CheckReport, Checker, Hold, SyncMode, SyncOutcome, Syncer};
use savesync_core::api::{CreateSnapshotRequest, GameSummary, SnapshotSummary, UpdateGameRequest};
use savesync_core::save_location::{LocationSource, NewSaveLocation, SaveLocation, SaveLocationKind, SavePattern};
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, LogicalPath, Sha256, SnapshotReason, UnixMillis};
use savesync_server::RunningServer;

mod common;

use common::{Linked, SteamTree, find, idle, link, sent, start_server, stop, versions, write_old};

const MYSTERE: &str = "steam:700001";
const SAVES: &str = "<xdgData>/Mystere/Saves/*.sav";
const EXTRA: &str = "<home>/Mystere Extra/*.bin";

fn rules(patterns: &[&str]) -> Manifest {
    let mut yaml = String::from("Mystere:\n  files:\n");
    for pattern in patterns {
        yaml.push_str(&format!("    \"{pattern}\":\n      tags:\n        - save\n"));
    }
    if patterns.is_empty() {
        yaml = String::from("Mystere:\n");
    }
    yaml.push_str("  steam:\n    id: 700001\n");
    Manifest::from_yaml(yaml.as_bytes()).unwrap().manifest
}

struct Device {
    linked: Linked,
    tree: SteamTree,
    manifest: Manifest,
    checker: Checker,
}

impl Device {
    async fn new(server: &RunningServer, name: &str, patterns: &[&str]) -> Self {
        let linked = link(server, name).await;
        let tree = SteamTree::new(&linked.dir.path().join("home"));
        tree.game(700_001, "Mystere");
        Self {
            linked,
            tree,
            manifest: rules(patterns),
            checker: Checker::new(),
        }
    }

    fn save(&self) -> PathBuf {
        self.tree.home.join(".local/share/Mystere/Saves/1.sav")
    }

    fn extra(&self) -> PathBuf {
        self.tree.home.join("Mystere Extra/monde.bin")
    }

    fn scan(&self) -> Vec<DetectedGame> {
        let mut options = ScanOptions::new(self.tree.host());
        options.steam_roots = Some(vec![self.tree.root.clone()]);
        options.manifest = Some(&self.manifest);
        scan_remembering(options, &self.linked.state).games
    }

    fn game(&self) -> DetectedGame {
        find(&self.scan(), MYSTERE).clone()
    }

    async fn check(&mut self) -> CheckReport {
        let mut checker = std::mem::take(&mut self.checker);
        let syncer = Syncer::new(&self.linked.engine, self.tree.host(), idle()).with_lock_wait(Duration::from_secs(5));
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
        self.checker = checker;
        assert!(report.error.is_none(), "{:?}", report.error);
        report
    }

    async fn backup(&self) -> BackupOutcome {
        self.linked
            .engine
            .backup(&self.game(), SnapshotReason::Auto)
            .await
            .unwrap()
    }

    fn confirm(&self, pattern: &str) {
        assert!(
            confirm(&self.linked.state, &self.tree.host(), &[], &self.game(), pattern).unwrap(),
            "{pattern}"
        );
    }

    fn log(&self) -> String {
        fs::read_to_string(self.linked.state.dir().join("scan.log")).unwrap_or_default()
    }

    async fn summary(&self) -> GameSummary {
        self.linked
            .engine
            .client()
            .game(&MYSTERE.parse().unwrap())
            .await
            .unwrap()
            .unwrap()
    }

    async fn propose(&self, patterns: &[&str], kind: SaveLocationKind) {
        let add = patterns
            .iter()
            .map(|pattern| NewSaveLocation {
                pattern: SavePattern::parse(pattern).unwrap(),
                kind,
                source: LocationSource::Manifest,
                confirmed: true,
            })
            .collect();
        let request = UpdateGameRequest {
            add_save_locations: Some(add),
            ..UpdateGameRequest::default()
        };
        self.linked
            .engine
            .client()
            .update_game(&MYSTERE.parse().unwrap(), &request)
            .await
            .unwrap();
    }

    /// Un emplacement déjà confirmé ne change pas de type : il est d'abord retiré.
    async fn exclude(&self, pattern: &str, kind: SaveLocationKind) {
        let request = UpdateGameRequest {
            remove_save_locations: Some(vec![SavePattern::parse(pattern).unwrap()]),
            ..UpdateGameRequest::default()
        };
        self.linked
            .engine
            .client()
            .update_game(&MYSTERE.parse().unwrap(), &request)
            .await
            .unwrap();
        self.propose(&[pattern], kind).await;
    }

    /// Ce qu'un serveur compromis pourrait annoncer, sans passer par les refus du vrai serveur.
    fn receives(&self, pattern: &str, kind: SaveLocationKind) {
        let location = SaveLocation {
            pattern: SavePattern::parse(pattern).unwrap(),
            kind,
            source: LocationSource::Manifest,
            confirmed: true,
            added_by: None,
            added_at_ms: UnixMillis::now(),
        };
        self.linked
            .state
            .update_shared(&MYSTERE.parse().unwrap(), |shared| shared.received.push(location))
            .unwrap();
    }

    async fn forge(&self, files: &[(&str, &[u8])]) {
        let client = self.linked.engine.client();
        let mut entries = Vec::new();
        for (path, content) in files {
            let sha256 = Sha256::digest(content);
            client.put_blob_bytes(&sha256, content.to_vec()).await.unwrap();
            entries.push(Entry {
                path: LogicalPath::parse(path).unwrap(),
                sha256,
                size: content.len() as u64,
                mtime_ms: UnixMillis(1_700_000_000_000),
            });
        }
        let key: GameKey = MYSTERE.parse().unwrap();
        let parent = client.game(&key).await.unwrap().and_then(|g| g.head).map(|h| h.id);
        let request = CreateSnapshotRequest {
            parent,
            reason: SnapshotReason::Manual,
            captured_at_ms: UnixMillis::now(),
            game_name: None,
            entries,
        };
        client.create_snapshot(&key, &request).await.unwrap();
    }

    async fn head_entries(&self) -> Vec<Entry> {
        let head = self.summary().await.head.unwrap();
        let detail = self
            .linked
            .engine
            .client()
            .snapshot(&MYSTERE.parse().unwrap(), &head.id)
            .await
            .unwrap();
        detail.manifest.entries
    }

    async fn head_paths(&self) -> Vec<String> {
        self.head_entries().await.iter().map(|e| e.path.to_string()).collect()
    }
}

fn outcome(report: &CheckReport) -> Option<&Result<SyncOutcome, RestoreError>> {
    report.outcomes.first().map(|(_, _, result)| result)
}

fn retrieved(report: &CheckReport) -> bool {
    matches!(outcome(report), Some(Ok(SyncOutcome::Retrieved(_))))
}

async fn no_conflict(device: &Device) {
    let summary = device.summary().await;
    assert!(!summary.needs_review);
    assert!(
        versions(&device.linked, MYSTERE)
            .await
            .iter()
            .all(|v| v.reason != SnapshotReason::Conflict)
    );
}

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_verified_location_brings_the_save_without_conflict() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let a = Device::new(&server, "PC", &[SAVES]).await;
    write_old(&a.save(), b"partie 1");
    sent(a.backup().await);
    let shared = a.summary().await.save_locations;
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].pattern.as_str(), SAVES);
    assert!(shared[0].confirmed);
    assert_eq!(shared[0].source, LocationSource::Manifest);

    let mut b = Device::new(&server, "Deck", &["<xdgData>/Mystere/Saves"]).await;
    assert!(retrieved(&b.check().await), "vérifié par la règle locale");
    assert_eq!(read(&b.save()).as_deref(), Some("partie 1"));
    assert!(b.game().shared.to_confirm.is_empty());
    assert_eq!(versions(&b.linked, MYSTERE).await.len(), 1);

    write_old(&b.save(), b"partie 2 sur le Deck");
    sent(b.backup().await);
    let mut a = a;
    assert!(retrieved(&a.check().await));
    assert_eq!(read(&a.save()).as_deref(), Some("partie 2 sur le Deck"));
    assert!(matches!(a.backup().await, BackupOutcome::UpToDate));
    no_conflict(&a).await;
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unverified_location_waits_for_the_user_here() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let a = Device::new(&server, "PC", &[SAVES]).await;
    write_old(&a.save(), b"partie 1");
    sent(a.backup().await);

    let mut b = Device::new(&server, "Deck", &[]).await;
    let report = b.check().await;
    assert!(
        matches!(outcome(&report), Some(Ok(SyncOutcome::Blocked(blockers))) if blockers == &[Blocker::UnknownLocations]),
        "{:?}",
        report.outcomes
    );
    assert!(!b.save().exists());
    let game = b.game();
    assert_eq!(game.shared.to_confirm.len(), 1);
    assert_eq!(game.shared.to_confirm[0].pattern, SAVES);
    assert!(b.check().await.outcomes.is_empty(), "pas réessayé en boucle");

    assert!(
        !confirm(&b.linked.state, &b.tree.host(), &[], &game, "<home>/Autre Jeu/*.sav").unwrap(),
        "seul un emplacement proposé peut être confirmé"
    );
    b.confirm(SAVES);
    assert!(retrieved(&b.check().await));
    assert_eq!(read(&b.save()).as_deref(), Some("partie 1"));
    assert!(b.game().shared.to_confirm.is_empty());
    assert_eq!(versions(&b.linked, MYSTERE).await.len(), 1);

    write_old(&b.save(), b"partie 2 sur le Deck");
    sent(b.backup().await);
    no_conflict(&b).await;
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_following_different_locations_never_conflict() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut a = Device::new(&server, "PC", &[SAVES, EXTRA]).await;
    write_old(&a.save(), b"partie 1");
    write_old(&a.extra(), b"monde 1");
    sent(a.backup().await);

    let mut b = Device::new(&server, "Deck", &[SAVES]).await;
    assert!(retrieved(&b.check().await));
    assert_eq!(read(&b.save()).as_deref(), Some("partie 1"));
    assert!(!b.extra().exists(), "jamais mis en place sans accord");
    assert!(
        matches!(b.backup().await, BackupOutcome::UpToDate),
        "l'autre emplacement n'est pas un changement d'ici"
    );

    write_old(&b.save(), b"partie 2 sur le Deck");
    sent(b.backup().await);
    assert_eq!(
        a.head_paths().await,
        ["<home>/Mystere Extra/monde.bin", "<xdgData>/Mystere/Saves/1.sav"],
        "la version du Deck garde les fichiers qu'il ne suit pas"
    );
    assert!(retrieved(&a.check().await));
    assert_eq!(read(&a.extra()).as_deref(), Some("monde 1"));

    // Chacun joue de son côté : A ne change que ce que B ne suit pas.
    write_old(&a.extra(), b"monde 2, plus grand");
    sent(a.backup().await);
    write_old(&b.save(), b"partie 3 sur le Deck, hors ligne");
    sent(b.backup().await);
    no_conflict(&a).await;
    assert!(retrieved(&a.check().await));
    assert_eq!(read(&a.save()).as_deref(), Some("partie 3 sur le Deck, hors ligne"));
    assert_eq!(read(&a.extra()).as_deref(), Some("monde 2, plus grand"));

    // Confirmé plus tard : seul ce qui manque arrive.
    b.confirm(EXTRA);
    assert!(retrieved(&b.check().await));
    assert_eq!(read(&b.extra()).as_deref(), Some("monde 2, plus grand"));
    assert_eq!(read(&b.save()).as_deref(), Some("partie 3 sur le Deck, hors ligne"));
    assert!(matches!(b.backup().await, BackupOutcome::UpToDate));
    fs::remove_file(b.extra()).unwrap();
    write_old(&b.tree.home.join("Mystere Extra/autre.bin"), b"autre monde");
    sent(b.backup().await);
    assert_eq!(
        a.head_paths().await,
        ["<home>/Mystere Extra/autre.bin", "<xdgData>/Mystere/Saves/1.sav"],
        "une fois suivi, l'emplacement se comporte comme les autres"
    );
    no_conflict(&a).await;
    stop(server).await;
}

/// Le PC suit deux emplacements, le Deck un seul ; tous deux sont à jour.
async fn two_devices(server: &RunningServer) -> (Device, Device) {
    let a = Device::new(server, "PC", &[SAVES, EXTRA]).await;
    write_old(&a.save(), b"partie 1");
    write_old(&a.extra(), b"monde 1");
    sent(a.backup().await);
    let mut b = Device::new(server, "Deck", &[SAVES]).await;
    assert!(retrieved(&b.check().await));
    (a, b)
}

fn played_offline(device: &Device) {
    let session = LaunchSession {
        kind: SessionKind::Offline,
        head: None,
        device: None,
        at_ms: UnixMillis::now().0,
    };
    device
        .linked
        .state
        .set_launch_session(&MYSTERE.parse().unwrap(), &session)
        .unwrap();
}

fn sent_version(report: &CheckReport) -> SentVersion {
    match outcome(report) {
        Some(Ok(SyncOutcome::Sent(BackupOutcome::Sent(version)))) => version.as_ref().clone(),
        other => panic!("{other:?}"),
    }
}

async fn nothing_more_is_sent(device: &mut Device) {
    let before = versions(&device.linked, MYSTERE).await.len();
    for _ in 0..2 {
        device.checker.examine_soon(MYSTERE.parse().unwrap());
        device.check().await;
    }
    assert_eq!(versions(&device.linked, MYSTERE).await.len(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unseen_part_follows_a_head_that_only_moved_elsewhere() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let (mut a, mut b) = two_devices(&server).await;
    write_old(&a.extra(), b"monde 2, plus grand");
    sent(a.backup().await);
    write_old(&b.save(), b"partie 2, jamais vue");
    played_offline(&b);

    let version = sent_version(&b.check().await);
    assert!(!version.needs_review);
    assert_eq!(version.session.map(|s| s.kind), Some(SessionKind::Offline));
    no_conflict(&b).await;
    nothing_more_is_sent(&mut b).await;

    assert!(retrieved(&a.check().await));
    assert_eq!(read(&a.save()).as_deref(), Some("partie 2, jamais vue"));
    assert_eq!(read(&a.extra()).as_deref(), Some("monde 2, plus grand"));
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unseen_part_conflicts_once_when_the_shared_save_moved_too() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let (a, mut b) = two_devices(&server).await;
    write_old(&a.save(), b"partie 2 du PC");
    write_old(&a.extra(), b"monde 2, plus grand");
    sent(a.backup().await);
    write_old(&b.save(), b"partie 2, jamais vue");
    played_offline(&b);

    let version = sent_version(&b.check().await);
    assert!(version.needs_review);
    assert_eq!(version.session.map(|s| s.kind), Some(SessionKind::Offline));
    nothing_more_is_sent(&mut b).await;
    let all = versions(&b.linked, MYSTERE).await;
    assert_eq!(all.iter().filter(|v| v.reason == SnapshotReason::Conflict).count(), 1);
    assert_eq!(all.len(), 3);

    let head = a.head_entries().await;
    let world = Sha256::digest(b"monde 2, plus grand");
    assert!(
        head.iter().any(|e| e.sha256 == world),
        "la version en conflit garde le dernier monde du PC"
    );
    stop(server).await;
}

struct Open;
impl GameProbe for Open {
    fn running(&mut self) -> io::Result<BTreeSet<u32>> {
        Ok(BTreeSet::from([700_001]))
    }
    fn running_from(&mut self, _: &[PathBuf], _: &[PathBuf]) -> io::Result<bool> {
        Ok(true)
    }
    fn sees_processes(&self) -> bool {
        true
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unseen_part_waits_for_a_closed_game_and_quiet_files() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let (a, b) = two_devices(&server).await;
    write_old(&a.extra(), b"monde 2, plus grand");
    sent(a.backup().await);
    let mode = SyncMode::Background {
        running: false,
        reinstalled: false,
    };
    let summary = b.summary().await;

    write_old(&b.save(), b"milieu de la partie");
    let open = Syncer::new(&b.linked.engine, b.tree.host(), Box::new(Open));
    let outcome = open.sync_game(&b.game(), Some(&summary), mode).await;
    assert!(matches!(outcome, Ok(SyncOutcome::Held(Hold::Running))), "{outcome:?}");

    fs::write(b.save(), b"tout juste modifiee").unwrap();
    let closed = Syncer::new(&b.linked.engine, b.tree.host(), idle());
    let outcome = closed.sync_game(&b.game(), Some(&summary), mode).await;
    assert!(
        matches!(outcome, Ok(SyncOutcome::Held(Hold::RecentWrite))),
        "{outcome:?}"
    );
    assert_eq!(versions(&b.linked, MYSTERE).await.len(), 2);

    write_old(&b.save(), b"partie finie");
    let outcome = closed.sync_game(&b.game(), Some(&summary), mode).await;
    assert!(matches!(outcome, Ok(SyncOutcome::Sent(_))), "{outcome:?}");
    no_conflict(&b).await;
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_location_learnt_while_playing_does_not_conflict() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut a = Device::new(&server, "PC", &[SAVES]).await;
    write_old(&a.save(), b"partie 1");
    sent(a.backup().await);
    let mut b = Device::new(&server, "Deck", &[SAVES]).await;
    assert!(retrieved(&b.check().await));

    // Le Deck joue ; pendant ce temps, le PC se met à suivre un second emplacement.
    write_old(&b.save(), b"partie 2 sur le Deck");
    a.manifest = rules(&[SAVES, EXTRA]);
    write_old(&a.extra(), b"monde 1");
    sent(a.backup().await);

    sent(b.backup().await);
    no_conflict(&b).await;
    assert_eq!(
        a.head_paths().await,
        ["<home>/Mystere Extra/monde.bin", "<xdgData>/Mystere/Saves/1.sav"]
    );
    assert!(retrieved(&a.check().await));
    assert_eq!(read(&a.save()).as_deref(), Some("partie 2 sur le Deck"));
    assert_eq!(read(&a.extra()).as_deref(), Some("monde 1"));
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_save_already_there_is_kept_when_a_location_is_confirmed() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let a = Device::new(&server, "PC", &[SAVES, EXTRA]).await;
    write_old(&a.save(), b"partie 1");
    write_old(&a.extra(), b"monde du PC");
    sent(a.backup().await);

    let mut b = Device::new(&server, "Deck", &[SAVES]).await;
    write_old(&b.extra(), b"monde du Deck, jamais envoye");
    assert!(retrieved(&b.check().await));
    assert_eq!(read(&b.extra()).as_deref(), Some("monde du Deck, jamais envoye"));

    b.confirm(EXTRA);
    let report = b.check().await;
    let _ = b.backup().await;
    let kept_here = read(&b.extra()).as_deref() == Some("monde du Deck, jamais envoye");
    let copied = !safety_copies(&b.linked.state).is_empty()
        && safety_copies(&b.linked.state)
            .iter()
            .any(|copy| holds(&copy.dir, "monde du Deck, jamais envoye"));
    assert!(kept_here || copied, "partie d'ici perdue : {:?}", report.outcomes);
    let mut on_server = Vec::new();
    for version in versions(&a.linked, MYSTERE).await {
        let detail = a
            .linked
            .engine
            .client()
            .snapshot(&MYSTERE.parse().unwrap(), &version.id)
            .await
            .unwrap();
        on_server.extend(detail.manifest.entries.iter().map(|e| e.sha256));
    }
    assert!(on_server.contains(&Sha256::digest(b"monde du PC")));
    assert!(on_server.contains(&Sha256::digest(b"monde du Deck, jamais envoye")));
    stop(server).await;
}

fn holds(dir: &Path, content: &str) -> bool {
    fs::read_dir(dir).into_iter().flatten().flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            holds(&path, content)
        } else {
            read(&path).as_deref() == Some(content)
        }
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn known_locations_are_published_at_the_first_check() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut a = Device::new(&server, "PC", &[SAVES]).await;
    write_old(&a.save(), b"partie 1");
    sent(a.backup().await);
    let request = UpdateGameRequest {
        remove_save_locations: Some(vec![SavePattern::parse(SAVES).unwrap()]),
        ..UpdateGameRequest::default()
    };
    let key: GameKey = MYSTERE.parse().unwrap();
    a.linked.engine.client().update_game(&key, &request).await.unwrap();
    a.linked
        .state
        .update_shared(&key, |shared| *shared = Default::default())
        .unwrap();
    // La règle a disparu du manifeste et le fichier n'est plus là : il ne reste que l'emplacement mémorisé.
    a.manifest = rules(&[]);
    fs::remove_file(a.save()).unwrap();
    a.check().await;
    let shared = a.summary().await.save_locations;
    assert_eq!(shared.len(), 1, "{shared:?}");
    assert_eq!(shared[0].pattern.as_str(), SAVES);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_is_noted_once_and_not_retried() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let a = Device::new(&server, "PC", &[SAVES]).await;
    a.forge(&[("<xdgData>/Mystere/Saves/0.sav", b"ancienne")]).await;
    let full: Vec<String> = (0..32).map(|i| format!("<home>/Mystere {i}/*.dat")).collect();
    a.propose(
        &full.iter().map(String::as_str).collect::<Vec<_>>(),
        SaveLocationKind::Save,
    )
    .await;
    write_old(&a.save(), b"partie 1");
    let game = a.game();
    let key: GameKey = MYSTERE.parse().unwrap();
    a.linked.engine.publish_locations(&game).await;
    let refused = a.linked.state.shared_of(&key).unwrap().refused;
    assert!(refused.is_some());
    a.linked.engine.publish_locations(&game).await;
    a.linked.engine.publish_locations(&game).await;
    assert_eq!(a.log().matches("emplacements non partagés").count(), 1, "{}", a.log());
    assert!(
        a.linked.state.known_locations().unwrap()[&key]
            .iter()
            .any(|k| k.pattern == SAVES),
        "l'emplacement reste suivi ici"
    );
    assert_eq!(a.summary().await.save_locations.len(), 32);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_compromised_device_cannot_reach_other_files() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let evil = Device::new(&server, "PC pirate", &[SAVES]).await;
    write_old(&evil.save(), b"partie 1");
    sent(evil.backup().await);
    let wide = [
        "<home>/OneDrive/**",
        "<home>/Bureau/**",
        "<home>/Documents/Banque/*.pdf",
    ];
    evil.propose(&wide, SaveLocationKind::Save).await;

    let mut b = Device::new(&server, "Deck", &[SAVES]).await;
    write_old(&b.tree.home.join("OneDrive/impots.pdf"), b"secret");
    write_old(&b.tree.home.join("Bureau/notes.txt"), b"secret");
    write_old(&b.tree.home.join("Documents/Banque/rib.pdf"), b"secret");
    assert!(retrieved(&b.check().await));
    write_old(&b.save(), b"partie 2 sur le Deck");
    sent(b.backup().await);
    assert_eq!(b.head_paths().await, ["<xdgData>/Mystere/Saves/1.sav"]);
    let secret = Sha256::digest(b"secret");
    assert_eq!(
        b.linked.engine.client().missing_blobs(&[secret]).await.unwrap(),
        [secret],
        "jamais téléversé"
    );
    let game = b.game();
    assert_eq!(game.shared.to_confirm.len(), wide.len());
    assert_eq!(game.files.len(), 1);

    // Des fichiers placés sous ces emplacements dans une version ne sont pas écrits d'office non plus.
    evil.forge(&[
        ("<xdgData>/Mystere/Saves/1.sav", b"partie 3"),
        ("<home>/Bureau/piege.txt", b"piege"),
    ])
    .await;
    assert!(retrieved(&b.check().await));
    assert_eq!(read(&b.save()).as_deref(), Some("partie 3"));
    assert!(!b.tree.home.join("Bureau/piege.txt").exists());
    no_conflict(&b).await;
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sensitive_places_are_refused_whatever_the_server_says() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let b = Device::new(&server, "Deck", &[SAVES]).await;
    write_old(&b.save(), b"partie 1");
    sent(b.backup().await);
    let patterns = [
        "<home>/.ssh/*",
        "<home>/.bashrc",
        "<xdgConfig>/autostart/*.desktop",
        "<home>/Coffre/*.kdbx",
    ];
    for pattern in patterns {
        b.receives(pattern, SaveLocationKind::Save);
    }
    for file in [".ssh/id_rsa", ".bashrc", ".config/autostart/x.desktop", "Coffre/a.kdbx"] {
        write_old(&b.tree.home.join(file), b"secret");
    }
    let game = b.game();
    assert_eq!(game.files.len(), 1, "{:?}", game.files);
    assert!(game.shared.to_confirm.is_empty(), "même pas proposés");
    for pattern in patterns {
        assert!(!confirm(&b.linked.state, &b.tree.host(), &[], &game, pattern).unwrap());
        assert!(b.log().contains(pattern), "{pattern} : {}", b.log());
    }
    assert!(!b.log().contains("secret"));
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sensitive_file_under_an_accepted_location_never_moves() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let a = Device::new(&server, "PC", &[SAVES]).await;
    write_old(&a.save(), b"partie 1");
    sent(a.backup().await);
    let folder = "<home>/Mystere Extra";
    a.propose(&[folder], SaveLocationKind::Save).await;

    let mut b = Device::new(&server, "Deck", &[SAVES]).await;
    let extra = b.tree.home.join("Mystere Extra");
    write_old(&extra.join("coffre.kdbx"), b"secret");
    write_old(&extra.join(".ssh/id_rsa"), b"secret");
    write_old(&extra.join("monde.bin"), b"monde du Deck");
    b.check().await;
    b.confirm(folder);
    let game = b.game();
    let found: Vec<&str> = game.files.iter().map(|f| f.logical.file_name()).collect();
    assert_eq!(found, ["monde.bin", "1.sav"]);
    assert!(b.log().contains("coffre.kdbx"), "{}", b.log());
    b.check().await;
    sent(b.backup().await);
    let secret = Sha256::digest(b"secret");
    assert_eq!(
        b.linked.engine.client().missing_blobs(&[secret]).await.unwrap(),
        [secret]
    );

    a.forge(&[
        ("<xdgData>/Mystere/Saves/1.sav", b"partie 2"),
        ("<home>/Mystere Extra/monde.bin", b"monde du Deck"),
        ("<home>/Mystere Extra/Startup/piege.txt", b"piege"),
    ])
    .await;
    b.check().await;
    let restorer = Restorer::new(&b.linked.engine, b.tree.host(), idle());
    let plan = restorer
        .plan_restore(&b.game(), VersionChoice::Latest, RestoreOptions::default())
        .await
        .unwrap();
    assert!(
        plan.ignored.iter().any(|p| p.file_name() == "piege.txt"),
        "{:?}",
        plan.ignored
    );
    if plan.blockers.is_empty() {
        restorer.apply(&plan).await.unwrap();
    }
    assert!(!extra.join("Startup").exists(), "même demandé à la main");
    stop(server).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn links_do_not_lead_out_of_an_accepted_location() {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let a = Device::new(&server, "PC", &[SAVES, "<home>/Mystere Extra"]).await;
    write_old(&a.save(), b"partie 1");
    write_old(&a.tree.home.join("Mystere Extra/carte/monde.bin"), b"monde 1");
    sent(a.backup().await);

    let mut b = Device::new(&server, "Deck", &[SAVES]).await;
    let private = b.tree.home.join("Prive");
    write_old(&private.join("journal.txt"), b"secret");
    fs::create_dir_all(b.tree.home.join("Mystere Extra")).unwrap();
    symlink(&private, b.tree.home.join("Mystere Extra/carte")).unwrap();
    symlink(private.join("journal.txt"), b.tree.home.join("Mystere Extra/lien.txt")).unwrap();
    b.check().await;
    let proposed: Vec<String> = b.game().shared.to_confirm.iter().map(|p| p.pattern.clone()).collect();
    assert!(!proposed.is_empty());
    for pattern in &proposed {
        b.confirm(pattern);
    }
    let game = b.game();
    assert!(
        game.files.iter().all(|f| !f.logical.as_str().contains("Extra")),
        "{:?}",
        game.files
    );
    let report = b.check().await;
    assert!(
        matches!(outcome(&report), Some(Ok(SyncOutcome::Blocked(blockers)))
            if blockers.iter().any(|b| matches!(b, Blocker::Symlink(_)))),
        "{:?}",
        report.outcomes
    );
    assert!(!private.join("monde.bin").exists());
    assert_eq!(read(&private.join("journal.txt")).as_deref(), Some("secret"));
    stop(server).await;
}

/// La règle d'ici suit tout le dossier ; un autre appareil en exclut une partie par le vrai serveur.
async fn an_exclusion_changes_nothing_here(kind: SaveLocationKind) {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut b = Device::new(&server, "Deck", &["<xdgData>/Mystere/Saves"]).await;
    let saves = b.save().parent().unwrap().to_path_buf();
    write_old(&b.save(), b"partie 1");
    write_old(&saves.join("profil.json"), b"{}");
    assert_eq!(sent(b.backup().await).snapshot.file_count, 2);
    let a = Device::new(&server, "PC", &[]).await;
    let pattern = "<xdgData>/Mystere/Saves/*.sav";
    a.exclude(pattern, kind).await;
    a.exclude("<xdgData>/Mystere/Autre/*.sav", kind).await;

    for _ in 0..3 {
        b.checker.examine_soon(MYSTERE.parse().unwrap());
        b.check().await;
    }
    let announced = b.summary().await.save_locations;
    assert!(
        announced
            .iter()
            .any(|l| l.pattern.as_str() == pattern && l.kind == kind && l.confirmed)
    );
    let log = b.log();
    assert_eq!(log.matches("exclusion d'un autre appareil").count(), 1, "{log}");
    assert!(b.game().shared.to_confirm.is_empty());

    write_old(&b.save(), b"partie 2 importante");
    let version = sent(b.backup().await);
    assert_eq!(version.snapshot.file_count, 2);
    let part = Sha256::digest(b"partie 2 importante");
    assert!(b.head_entries().await.iter().any(|e| e.sha256 == part));

    let mut fresh = Device::new(&server, "PC neuf", &["<xdgData>/Mystere/Saves"]).await;
    assert!(retrieved(&fresh.check().await));
    assert_eq!(read(&fresh.save()).as_deref(), Some("partie 2 importante"));
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ignored_location_from_another_device_never_stops_a_save() {
    an_exclusion_changes_nothing_here(SaveLocationKind::Ignore).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_local_location_from_another_device_never_stops_a_save() {
    an_exclusion_changes_nothing_here(SaveLocationKind::DeviceLocal).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_kind_is_not_a_save() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let a = Device::new(&server, "PC", &[SAVES]).await;
    write_old(&a.save(), b"partie 1");
    a.receives("<home>/Inconnu/*.xyz", SaveLocationKind::Unknown);
    let game = a.game();
    assert!(game.shared.to_confirm.is_empty());
    assert_eq!(game.files.len(), 1);
    stop(server).await;
}

/// Contenu gardé par l'une au moins des versions du serveur.
async fn on_server(device: &Device, content: &[u8]) -> bool {
    let wanted = Sha256::digest(content);
    let client = device.linked.engine.client();
    for version in versions(&device.linked, MYSTERE).await {
        let detail = client.snapshot(&MYSTERE.parse().unwrap(), &version.id).await.unwrap();
        if detail.manifest.entries.iter().any(|e| e.sha256 == wanted) {
            return true;
        }
    }
    false
}

fn conflicts(all: &[SnapshotSummary]) -> usize {
    all.iter().filter(|v| v.reason == SnapshotReason::Conflict).count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_location_confirmed_while_the_head_moved_is_placed_then_followed() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let (a, mut b) = two_devices(&server).await;
    write_old(&a.save(), b"partie 2 du PC");
    write_old(&a.extra(), b"monde 2 du PC");
    sent(a.backup().await);
    b.confirm(EXTRA);
    assert!(retrieved(&b.check().await));
    assert_eq!(read(&b.save()).as_deref(), Some("partie 2 du PC"));
    assert!(retrieved(&b.check().await), "le nouvel emplacement vient ensuite");
    assert_eq!(read(&b.extra()).as_deref(), Some("monde 2 du PC"));
    assert!(b.check().await.outcomes.is_empty(), "plus rien à examiner");

    write_old(&b.extra(), b"monde 3 du Deck");
    sent(b.backup().await);
    assert!(on_server(&a, b"monde 3 du Deck").await);
    no_conflict(&a).await;
    stop(server).await;
}

/// Confirmé puis joué alors qu'aucune vérification ne comparera l'emplacement : la partie d'ici part, en conflit avec
/// celle de l'autre appareil, une seule fois.
async fn sent_without_a_check(steam_cloud: bool, already_there: bool, reason: SnapshotReason) {
    let label = format!("Steam Cloud {steam_cloud}, déjà là {already_there}, {reason:?}");
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let (a, b) = two_devices(&server).await;
    b.linked.state.set_auto_retrieve(steam_cloud).unwrap();
    let game = || {
        let mut game = b.game();
        game.steam_cloud = steam_cloud;
        game
    };
    if already_there {
        write_old(&b.extra(), b"monde du Deck");
    }
    b.confirm(EXTRA);
    let mode = SyncMode::Background {
        running: false,
        reinstalled: false,
    };
    let syncer = Syncer::new(&b.linked.engine, b.tree.host(), idle());
    syncer.sync_game(&game(), Some(&b.summary().await), mode).await.unwrap();
    write_old(&b.extra(), b"monde du Deck");
    // Déjà envoyé si la confirmation a pu comparer les deux contenus.
    b.linked.engine.backup(&game(), reason).await.unwrap();
    assert!(b.summary().await.needs_review, "{label}");
    assert_eq!(read(&b.extra()).as_deref(), Some("monde du Deck"), "{label}");
    for world in [&b"monde 1"[..], b"monde du Deck"] {
        assert!(on_server(&a, world).await, "{label}");
    }

    write_old(&b.extra(), b"monde du Deck, suite");
    let outcome = b.linked.engine.backup(&game(), reason).await.unwrap();
    assert!(
        matches!(outcome, BackupOutcome::Sent(_)),
        "{label}, suite : {outcome:?}"
    );
    let outcome = b.linked.engine.backup(&game(), reason).await.unwrap();
    assert!(matches!(outcome, BackupOutcome::UpToDate), "{label}");
    assert!(on_server(&a, b"monde du Deck, suite").await, "{label}");
    assert_eq!(conflicts(&versions(&a.linked, MYSTERE).await), 1, "{label}");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_confirmed_location_is_sent_with_retrieval_switched_off() {
    for already_there in [false, true] {
        for reason in [SnapshotReason::Auto, SnapshotReason::Manual] {
            sent_without_a_check(false, already_there, reason).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_confirmed_location_is_sent_under_steam_cloud() {
    for already_there in [false, true] {
        for reason in [SnapshotReason::Auto, SnapshotReason::Manual] {
            sent_without_a_check(true, already_there, reason).await;
        }
    }
}

/// Quel que soit le chemin qui a laissé l'emplacement non comparé, ses fichiers partent, sans retirer ceux qui n'ont
/// jamais été mis en place ici.
#[tokio::test(flavor = "multi_thread")]
async fn a_followed_file_never_stays_out_of_the_backups() {
    let key: GameKey = MYSTERE.parse().unwrap();
    for (name, how) in [("Auto", 0), ("Manuel", 1), ("Commande", 2), ("Choix", 3)] {
        let root = tempfile::tempdir().unwrap();
        let server = start_server(&root.path().join("data"), None).await;
        let a = Device::new(&server, "PC", &[SAVES, EXTRA]).await;
        write_old(&a.save(), b"partie 1");
        write_old(&a.extra(), b"monde 1");
        write_old(&a.tree.home.join("Mystere Extra/second.bin"), b"second monde");
        sent(a.backup().await);
        let mut b = Device::new(&server, name, &[SAVES]).await;
        assert!(retrieved(&b.check().await));
        b.confirm(EXTRA);
        write_old(&b.extra(), b"monde du Deck");
        b.scan();
        b.linked
            .state
            .update_shared(&key, |shared| shared.recheck = false)
            .unwrap();
        assert_eq!(b.game().shared.joining.len(), 1, "{name}");
        // Connu aussi sous une ancienne clé, avec la même base.
        let alias: GameKey = "nonsteam:mystere".parse().unwrap();
        let base = b.linked.state.head(&key).unwrap().unwrap();
        b.linked.state.set_head(&alias, &base).unwrap();
        let game = || {
            let mut game = b.game();
            game.aliases = vec![alias.clone()];
            game
        };
        let syncer = Syncer::new(&b.linked.engine, b.tree.host(), idle());
        let summary = b.summary().await;
        match how {
            0 | 1 => {
                let reason = [SnapshotReason::Auto, SnapshotReason::Manual][how];
                sent(b.linked.engine.backup(&game(), reason).await.unwrap());
            }
            2 => {
                let outcome = syncer
                    .sync_game(&game(), Some(&summary), SyncMode::Manual)
                    .await
                    .unwrap();
                assert!(
                    matches!(outcome, SyncOutcome::Sent(BackupOutcome::Sent(_))),
                    "{outcome:?}"
                );
            }
            _ => {
                sent(syncer.keep_here(&game(), &summary).await.unwrap());
                no_conflict(&b).await;
            }
        }
        let head = b.head_entries().await;
        for content in [&b"monde du Deck"[..], b"second monde", b"partie 1"] {
            let wanted = Sha256::digest(content);
            assert!(head.iter().any(|e| e.sha256 == wanted), "{name} : {head:?}");
        }
        assert!(b.game().shared.joining.is_empty(), "{name}");
        let expected = usize::from(how != 3);
        assert_eq!(conflicts(&versions(&b.linked, MYSTERE).await), expected, "{name}");
        stop(server).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_content_in_two_places_does_not_bring_an_old_file_back() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let mut a = Device::new(&server, "PC", &[SAVES, EXTRA]).await;
    write_old(&a.save(), b"partie 1");
    write_old(&a.save().with_file_name("2.sav"), b"");
    write_old(&a.extra(), b"");
    sent(a.backup().await);
    let mut b = Device::new(&server, "Deck", &[SAVES]).await;
    assert!(retrieved(&b.check().await));
    write_old(&a.extra(), b"monde 2, plus grand");
    sent(a.backup().await);
    write_old(&b.save(), b"partie 2 du Deck");
    sent(b.backup().await);
    no_conflict(&b).await;
    assert!(retrieved(&a.check().await));
    assert_eq!(read(&a.save()).as_deref(), Some("partie 2 du Deck"));
    assert_eq!(read(&a.extra()).as_deref(), Some("monde 2, plus grand"));
    stop(server).await;
}

fn engine_to(device: &Device, address: String) -> Engine {
    let link = device.linked.state.server_link().unwrap().unwrap();
    let client = ServerClient::new(address, link.fingerprint).unwrap();
    Engine::new(Arc::clone(&device.linked.state), client)
}

/// Une partie du Deck attend en file, l'app redémarre, et la tête n'a bougé que chez ce qu'il ne suit pas.
async fn queued_before_a_restart(server: &RunningServer) -> (Device, Device) {
    let (a, mut b) = two_devices(server).await;
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    write_old(&b.save(), b"partie 2 hors ligne");
    let offline = engine_to(&b, format!("https://127.0.0.1:{port}"));
    let outcome = offline.backup(&b.game(), SnapshotReason::Auto).await.unwrap();
    assert!(matches!(outcome, BackupOutcome::Queued { .. }), "{outcome:?}");
    write_old(&a.extra(), b"monde 2, plus grand");
    sent(a.backup().await);
    b.linked.engine = Engine::new(Arc::clone(&b.linked.state), b.linked.engine.client().clone());
    b.checker = Checker::new();
    (a, b)
}

async fn followed_the_head(a: &Device) {
    no_conflict(a).await;
    let head = a.head_entries().await;
    for content in [&b"partie 2 hors ligne"[..], b"monde 2, plus grand"] {
        let wanted = Sha256::digest(content);
        assert!(head.iter().any(|e| e.sha256 == wanted), "{head:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_queued_before_a_restart_follows_the_head_after_a_check() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let (a, mut b) = queued_before_a_restart(&server).await;
    b.check().await;
    b.linked.engine.flush_queue().await.unwrap();
    followed_the_head(&a).await;
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_queued_before_a_restart_follows_the_head_with_retrieval_switched_off() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let (a, b) = queued_before_a_restart(&server).await;
    b.linked.state.set_auto_retrieve(false).unwrap();
    let b = Arc::new(b);
    let scanned = Arc::clone(&b);
    let setup = Watch {
        probe: idle(),
        scan: Arc::new(move || scanned.scan()),
        config: WatchConfig {
            poll: Duration::from_millis(100),
            ..WatchConfig::default()
        },
        sync: None,
    };
    watch::run(
        &b.linked.engine,
        setup,
        |_| {},
        tokio::time::sleep(Duration::from_secs(3)),
    )
    .await;
    followed_the_head(&a).await;
    stop(server).await;
}
