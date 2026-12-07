use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

use savesync_agent::detect::{Host, LinuxDirs};
use savesync_agent::engine::watch::{GameProbe, NoProbe, WatchConfig};
use savesync_agent::state::TokenStore;
use serde_json::Value;

use super::*;
use crate::agent::AgentConfig;
use crate::status::StatusView;
use crate::view::{PairingResult, ProgressView};

#[test]
fn the_installed_version_chooses_the_channel_until_the_user_does() {
    assert_eq!(Channel::of(None, "1.0.0"), Channel::Stable);
    assert_eq!(Channel::of(None, "0.2.0-beta.2"), Channel::Prerelease);
    assert_eq!(Channel::of(None, "1.0.0+build.5"), Channel::Stable);
    assert_eq!(Channel::of(Some(true), "1.0.0"), Channel::Prerelease);
    assert_eq!(Channel::of(Some(false), "0.2.0-beta.2"), Channel::Stable);
}

#[test]
fn each_channel_reads_its_own_file_over_https() {
    assert_ne!(Channel::Stable.endpoint(), Channel::Prerelease.endpoint());
    for channel in [Channel::Stable, Channel::Prerelease] {
        let url: Url = channel.endpoint().parse().unwrap();
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.host_str(), Some("github.com"));
        assert!(url.path().ends_with("/latest.json"));
    }
    assert!(STABLE_ENDPOINT.contains("/releases/latest/download/"));
    assert!(PRERELEASE_ENDPOINT.contains("/releases/download/prerelease-channel/"));
}

#[test]
fn only_the_appimage_and_the_windows_installer_replace_themselves() {
    assert_eq!(mode(Some(BundleType::AppImage)), Mode::Install);
    assert_eq!(mode(Some(BundleType::Nsis)), Mode::Install);
    for other in [BundleType::Deb, BundleType::Rpm, BundleType::Msi, BundleType::Pacman] {
        assert_eq!(mode(Some(other)), Mode::Notify);
    }
    assert_eq!(mode(None), Mode::Notify);
}

#[test]
fn a_package_that_only_watches_reads_an_existing_entry() {
    let Some(target) = notify_target() else {
        return;
    };
    assert!(target.ends_with("-appimage") || target.ends_with("-nsis"), "{target}");
}

#[test]
fn never_installed_during_a_game_or_while_saves_are_handled() {
    let calm = Activity::default();
    assert_eq!(wait_reason(calm, false), None);
    assert_eq!(wait_reason(calm, true), None);

    let game = Activity {
        game_running: true,
        ..calm
    };
    assert_eq!(wait_reason(game, false), Some(Wait::Game));
    assert_eq!(wait_reason(game, true), Some(Wait::Game));

    let busy = Activity { busy: true, ..calm };
    assert_eq!(wait_reason(busy, false), Some(Wait::Busy));
    assert_eq!(wait_reason(busy, true), Some(Wait::Busy));

    let window = Activity {
        window_open: true,
        ..calm
    };
    assert_eq!(wait_reason(window, false), Some(Wait::Window));
    assert_eq!(
        wait_reason(window, true),
        None,
        "le bouton « Installer maintenant » n'attend pas la fenêtre"
    );

    let all = Activity {
        game_running: true,
        busy: true,
        window_open: true,
    };
    assert_eq!(wait_reason(all, true), Some(Wait::Game));
    assert!(Wait::Game.text().is_some() && Wait::Busy.text().is_some());
    assert_eq!(Wait::Window.text(), None);
}

#[test]
fn the_window_stays_hidden_only_after_a_fresh_successful_update() {
    let now = 1_800_000_000_000;
    let note = Relaunch {
        version: "1.1.0".into(),
        hidden: true,
        at_ms: now - 30_000,
    };
    assert_eq!(
        resume(Some(&note), "1.1.0", now),
        Resume {
            updated: true,
            hidden: Some(true)
        }
    );

    let shown = Relaunch {
        hidden: false,
        ..note.clone()
    };
    assert_eq!(resume(Some(&shown), "1.1.0", now).hidden, Some(false));

    assert_eq!(
        resume(Some(&note), "1.0.0", now),
        Resume::default(),
        "installation ratée"
    );
    let old = Relaunch {
        at_ms: now - RELAUNCH_MAX_AGE_MS - 1,
        ..note.clone()
    };
    assert_eq!(
        resume(Some(&old), "1.1.0", now),
        Resume {
            updated: true,
            hidden: None
        }
    );
    let future = Relaunch {
        at_ms: now + 60_000,
        ..note
    };
    assert_eq!(resume(Some(&future), "1.1.0", now).hidden, None);
    assert_eq!(resume(None, "1.1.0", now), Resume::default());
}

#[test]
fn the_release_page_never_takes_a_strange_version() {
    assert_eq!(
        release_page(Some("1.2.0-beta.1")),
        "https://github.com/Corrosive35/SaveSync/releases/tag/v1.2.0-beta.1"
    );
    assert_eq!(
        release_page(Some("1.2.0/../../evil")),
        "https://github.com/Corrosive35/SaveSync/releases/latest"
    );
    assert_eq!(
        release_page(None),
        "https://github.com/Corrosive35/SaveSync/releases/latest"
    );
}

#[test]
fn texts_address_the_user_formally() {
    let updated = updated_text("1.0.0");
    let available = available_text("1.0.0");
    let texts: [&str; 10] = [
        CHECK_FAILED,
        DOWNLOAD_FAILED,
        REJECTED,
        INSTALL_FAILED,
        NOTHING_TO_INSTALL,
        ALREADY_INSTALLING,
        WAIT_GAME,
        WAIT_BUSY,
        &updated,
        &available,
    ];
    for text in texts {
        let lower = text.to_lowercase();
        for banned in [" tu ", " ton ", " ta ", " tes ", "synchro", "token", "manifest"] {
            assert!(!lower.contains(banned), "{text}");
        }
    }
}

fn updater_config() -> Value {
    let config: Value = serde_json::from_str(include_str!("../../tauri.conf.json")).unwrap();
    assert_ne!(
        config["bundle"]["createUpdaterArtifacts"],
        Value::Bool(true),
        "sans la clé privée, une construction locale doit rester possible"
    );
    config["plugins"]["updater"].clone()
}

#[test]
fn the_configuration_refuses_unsigned_older_or_plain_http_updates() {
    let updater = updater_config();
    let pubkey = updater["pubkey"].as_str().unwrap();
    assert!(pubkey.len() > 100 && !pubkey.contains(char::is_whitespace));
    assert_eq!(updater["requireSignedVersion"], Value::Bool(true));
    assert!(updater.get("allowDowngrades").is_none_or(|v| v == &Value::Bool(false)));
    assert!(updater.get("dangerousInsecureTransportProtocol").is_none());
    assert!(updater.get("dangerousAcceptInvalidCerts").is_none());
    assert!(updater.get("dangerousAcceptInvalidHostnames").is_none());
    assert!(
        updater.get("endpoints").is_none(),
        "l'adresse dépend du canal, choisie au moment de vérifier"
    );
    assert_eq!(updater["windows"]["installMode"], "quiet");
}

#[test]
fn the_published_file_is_read_by_the_updater() {
    let text = include_str!("../../../../.github/scripts/testdata/latest.json");
    let release: tauri_plugin_updater::RemoteRelease = serde_json::from_str(text).unwrap();
    assert_eq!(release.version.to_string(), "9.9.9");
    assert!(release.pub_date.is_some());
    for (target, file) in [
        ("linux-x86_64-appimage", "SaveSync_9.9.9_amd64.AppImage"),
        ("windows-x86_64-nsis", "SaveSync_9.9.9_x64-setup.exe"),
    ] {
        let url = release.download_url(target).unwrap();
        assert_eq!(url.scheme(), "https");
        assert!(url.path().ends_with(file), "{url}");
        assert!(!release.signature(target).unwrap().is_empty());
    }
    for generic in ["linux-x86_64", "windows-x86_64", "linux-x86_64-deb"] {
        assert!(release.download_url(generic).is_err(), "{generic}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_appimage_is_swapped_in_one_rename() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("SaveSync.AppImage");
    fs::write(&path, b"\x7fELF ancienne").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let names = || {
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };

    assert!(replace_appimage(&path, b"<html>portail captif</html>").is_err());
    assert_eq!(fs::read(&path).unwrap(), b"\x7fELF ancienne");
    assert_eq!(names(), ["SaveSync.AppImage"]);

    fs::write(dir.path().join(".SaveSync.AppImage.new"), b"\x7fELF copie coup").unwrap();
    replace_appimage(&path, b"\x7fELF nouvelle").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"\x7fELF nouvelle");
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(
        names(),
        ["SaveSync.AppImage"],
        "copie d'une coupure précédente remplacée puis renommée"
    );

    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
    let writable = fs::write(dir.path().join("sonde"), b"").is_ok();
    if !writable {
        assert!(replace_appimage(&path, b"\x7fELF refusee").is_err());
        assert_eq!(
            fs::read(&path).unwrap(),
            b"\x7fELF nouvelle",
            "dossier en lecture seule : rien ne change"
        );
    }
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
}

struct Running(io::Result<BTreeSet<u32>>);

impl GameProbe for Running {
    fn running(&mut self) -> io::Result<BTreeSet<u32>> {
        match &self.0 {
            Ok(set) => Ok(set.clone()),
            Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
        }
    }
}

struct Silent;

impl Events for Silent {
    fn status(&self, _status: &StatusView) {}
    fn games_changed(&self) {}
    fn progress(&self, _progress: &ProgressView) {}
    fn pairing(&self, _result: &PairingResult) {}
    fn notify(&self, _body: &str) {}
}

fn agent_with(probe: fn() -> Box<dyn GameProbe>) -> (tempfile::TempDir, Arc<Agent>, tokio::runtime::Runtime) {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let data_dir = root.path().join("state");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let config = AgentConfig {
        host: Host::Linux(LinuxDirs::under_home(&home, "deck")),
        tokens: TokenStore::file_only(&data_dir),
        data_dir,
        steam_dir: None,
        download_manifest: false,
        probe,
        watch: WatchConfig::default(),
    };
    let agent = Agent::new(config, Arc::new(Silent), runtime.handle().clone()).unwrap();
    (root, agent, runtime)
}

#[test]
fn the_agent_tells_when_a_game_is_open() {
    let (_root, agent, _rt) = agent_with(|| Box::new(NoProbe));
    assert!(agent.idle());
    assert!(!agent.game_running());

    let (_root, agent, _rt) = agent_with(|| Box::new(Running(Ok(BTreeSet::from([504_230])))));
    assert!(agent.game_running());

    let (_root, agent, _rt) = agent_with(|| Box::new(Running(Err(io::Error::other("/proc illisible")))));
    assert!(agent.game_running(), "dans le doute, un jeu est peut-être ouvert");
}

#[test]
fn the_chosen_channel_is_remembered() {
    let (_root, agent, _rt) = agent_with(|| Box::new(NoProbe));
    let updates = Updates {
        mode: Mode::Install,
        installed: "1.0.0".into(),
        inner: Mutex::new(Inner::default()),
        wake: Notify::new(),
    };
    assert_eq!(updates.channel(&agent), Channel::Stable);
    assert!(!updates.view(&agent).prerelease);
    settings::set(agent.state(), PRERELEASE, &Some(true)).unwrap();
    assert_eq!(updates.channel(&agent), Channel::Prerelease);
    let view = updates.view(&agent);
    assert!(view.prerelease);
    assert_eq!(view.phase, Phase::Idle);
    assert_eq!(view.version, None);
}
