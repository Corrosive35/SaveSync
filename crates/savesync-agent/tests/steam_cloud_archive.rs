use std::fs;
use std::path::PathBuf;

use savesync_agent::detect::{DetectedGame, Host, LinuxDirs, SaveLocation};
use savesync_agent::engine::{ARCHIVE_LABEL, BackupOutcome, SkipReason};
use savesync_agent::sync::{Decision, Evaluation, Hold, SyncMode, Syncer};
use savesync_core::SnapshotReason;
use savesync_core::api::GameSummary;

mod common;

use common::{Linked, hand_game, idle, link, sent, start_server, stop, versions};

const CELESTE: &str = "steam:504230";
const SAVE: &str = "<xdgData>/Celeste/Saves/0.celeste";

struct Device {
    linked: Linked,
    file: PathBuf,
}

impl Device {
    async fn new(server: &savesync_server::RunningServer, name: &str) -> Self {
        let linked = link(server, name).await;
        let file = linked.dir.path().join("home/.local/share/Celeste/Saves/0.celeste");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        Self { linked, file }
    }

    fn play(&self, content: &[u8]) {
        fs::write(&self.file, content).unwrap();
        self.linked.state.note_played_here(&CELESTE.parse().unwrap()).unwrap();
    }

    /// Steam a remis les fichiers en place sans qu'aucune partie ne soit jouée ici.
    fn synced_by_steam(&self, content: &[u8]) {
        fs::write(&self.file, content).unwrap();
    }

    fn game(&self, steam_cloud: bool) -> DetectedGame {
        let files: Vec<(&str, &std::path::Path)> = if self.file.exists() {
            vec![(SAVE, self.file.as_path())]
        } else {
            Vec::new()
        };
        let mut game = hand_game(CELESTE, "Celeste", &files);
        game.steam_cloud = steam_cloud;
        game.save_locations = vec![SaveLocation::dir(self.file.parent().unwrap())];
        game
    }

    async fn backup(&self, steam_cloud: bool) -> BackupOutcome {
        self.linked
            .engine
            .backup(&self.game(steam_cloud), SnapshotReason::Auto)
            .await
            .unwrap()
    }

    async fn summary(&self) -> Option<GameSummary> {
        self.linked
            .engine
            .client()
            .game(&CELESTE.parse().unwrap())
            .await
            .unwrap()
    }

    async fn evaluate(&self, steam_cloud: bool) -> Evaluation {
        let host = Host::Linux(LinuxDirs::under_home(&self.linked.dir.path().join("home"), "deck"));
        let syncer = Syncer::new(&self.linked.engine, host, idle());
        let summary = self.summary().await;
        syncer
            .evaluate(
                &self.game(steam_cloud),
                summary.as_ref(),
                SyncMode::BeforeLaunch { reinstalled: false },
            )
            .await
            .unwrap()
    }

    async fn act(&self, steam_cloud: bool) -> String {
        let host = Host::Linux(LinuxDirs::under_home(&self.linked.dir.path().join("home"), "deck"));
        let syncer = Syncer::new(&self.linked.engine, host, idle());
        let summary = self.summary().await;
        syncer
            .sync_game(
                &self.game(steam_cloud),
                summary.as_ref(),
                SyncMode::BeforeLaunch { reinstalled: false },
            )
            .await
            .map(|o| format!("{o:?}"))
            .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_steam_cloud_devices_take_turns_without_any_conflict() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let a = Device::new(&server, "PC").await;
    let b = Device::new(&server, "Steam Deck").await;

    a.play(b"partie 1");
    sent(a.backup(true).await);
    // Steam a remis la partie de A sur B avant le lancement.
    b.synced_by_steam(b"partie 1");
    assert_eq!(b.evaluate(true).await.decision, Decision::Adopt);
    b.act(true).await;
    b.play(b"partie 2");
    sent(b.backup(true).await);
    // A rejoue sans que Steam ait ramené la partie 2 : sa base reste la partie 1.
    a.play(b"partie 3");
    sent(a.backup(true).await);

    let all = versions(&a.linked, CELESTE).await;
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all.iter().all(|v| v.reason == SnapshotReason::Auto), "{all:?}");
    assert!(all.iter().all(|v| v.label.as_deref() == Some(ARCHIVE_LABEL)), "{all:?}");
    assert!(!a.summary().await.unwrap().needs_review);

    // B n'a pas rejoué depuis : son local égale sa base, rien n'est envoyé ni récupéré.
    let late = b.evaluate(true).await;
    assert_eq!(late.decision, Decision::Retrieve);
    assert_eq!(late.hold, Some(Hold::SteamCloud));
    assert!(matches!(b.backup(true).await, BackupOutcome::UpToDate));
    assert_eq!(versions(&a.linked, CELESTE).await.len(), 3);
    assert_eq!(fs::read(&b.file).unwrap(), b"partie 2");

    // Steam Cloud coupé sur B : la table normale reprend, B en retard récupère.
    let off = b.evaluate(false).await;
    assert_eq!(off.decision, Decision::Retrieve);
    assert_eq!(off.hold, None);

    // Steam a déjà ramené la partie 3 ailleurs : elle est reprise, sans nouvelle version.
    let d = Device::new(&server, "Salon").await;
    d.synced_by_steam(b"partie 3");
    assert!(matches!(d.backup(true).await, BackupOutcome::UpToDate));
    assert_eq!(versions(&a.linked, CELESTE).await.len(), 3);

    // Sans base ni partie jouée ici, des fichiers plus anciens ne sont que des restes : rien n'est envoyé.
    let e = Device::new(&server, "Bureau").await;
    e.synced_by_steam(b"partie 0");
    assert!(matches!(
        e.backup(true).await,
        BackupOutcome::Skipped(SkipReason::Examining)
    ));
    assert_eq!(versions(&a.linked, CELESTE).await.len(), 3);

    // Un appareil neuf sous Steam Cloud ne récupère jamais tout seul, même sans base.
    let c = Device::new(&server, "Portable").await;
    let fresh = c.evaluate(true).await;
    assert_eq!(fresh.decision, Decision::Retrieve);
    assert_eq!(fresh.hold, Some(Hold::SteamCloud));
    c.act(true).await;
    assert!(!c.file.exists(), "Steam Cloud s'en charge");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_outside_steam_cloud_never_takes_an_archive_over_its_own_game() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let bazzite = Device::new(&server, "Bazzite").await;
    let pc = Device::new(&server, "PC").await;

    bazzite.play(b"B0");
    sent(bazzite.backup(false).await);
    pc.play(b"B0");
    pc.act(true).await;
    bazzite.play(b"B1");
    sent(bazzite.backup(false).await);

    // Le PC sous Steam Cloud archive sur sa base B0 : la tête B1 n'est pas une archive, les deux sont gardées.
    pc.play(b"P1");
    let archived = sent(pc.backup(true).await);
    assert_eq!(archived.snapshot.reason, SnapshotReason::Conflict);
    assert_eq!(archived.snapshot.label.as_deref(), Some(ARCHIVE_LABEL));
    let all = versions(&pc.linked, CELESTE).await;
    assert_eq!(all.len(), 3, "{all:?}");

    let seen = bazzite.evaluate(false).await;
    assert_eq!(seen.decision, Decision::BothChanged);
    bazzite.act(false).await;
    assert_eq!(fs::read(&bazzite.file).unwrap(), b"B1", "rien n'est récupéré tout seul");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_archive_that_descends_from_the_base_is_retrieved_by_a_device_that_did_not_play() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let bazzite = Device::new(&server, "Bazzite").await;
    let pc = Device::new(&server, "PC").await;

    bazzite.play(b"B0");
    sent(bazzite.backup(false).await);
    pc.play(b"B0");
    pc.act(true).await;
    pc.play(b"P1");
    let archived = sent(pc.backup(true).await);
    assert_eq!(archived.snapshot.reason, SnapshotReason::Auto, "la tête était sa base");
    assert!(!pc.summary().await.unwrap().needs_review);

    let seen = bazzite.evaluate(false).await;
    assert_eq!(
        seen.decision,
        Decision::Retrieve,
        "rien n'est perdu : son parent est la base"
    );
    assert_eq!(seen.hold, None);
    let outcome = bazzite.act(false).await;
    assert_eq!(fs::read(&bazzite.file).unwrap(), b"P1", "{outcome}");
    stop(server).await;
}
