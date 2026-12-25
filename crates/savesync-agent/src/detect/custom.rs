use std::collections::BTreeMap;
use std::path::PathBuf;

use savesync_core::GameKey;

use super::glob::{Collector, collect_files};
use super::paths::{EnvKind, Environment};
use super::{
    Confidence, DetectedGame, FileClasses, FileSet, GameSource, Host, SaveLocation, ScanOptions, ScanReport,
    ScanWarning,
};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CustomGame {
    pub key: GameKey,
    pub name: String,
    pub folder: PathBuf,
}

pub(super) fn scan(options: &ScanOptions<'_>, report: &mut ScanReport) {
    for custom in &options.custom_games {
        let game = detect(custom, &options.host, options.max_files_per_game, &mut report.warnings);
        report.games.push(game);
    }
}

pub fn detect(custom: &CustomGame, host: &Host, limit: usize, warnings: &mut Vec<ScanWarning>) -> DetectedGame {
    let kind = match host {
        Host::Windows(_) => EnvKind::WindowsNative,
        Host::Linux(_) => EnvKind::LinuxNative,
    };
    let env = Environment::only_base(kind, &custom.folder);
    let mut collector = Collector::new(limit);
    collect_files(&custom.folder, &|_, _| true, &mut collector);
    let mut set = FileSet {
        files: BTreeMap::new(),
        truncated: false,
        skipped: false,
    };
    set.add(collector, &env, Confidence::Manual, &custom.key, warnings);
    if set.truncated {
        warnings.push(ScanWarning::TooManyFiles {
            game: custom.key.clone(),
            limit,
        });
    }
    DetectedGame {
        key: custom.key.clone(),
        name: custom.name.clone(),
        source: GameSource::Manual,
        installed: custom.folder.is_dir(),
        steam_cloud: false,
        steam_appid: None,
        steam_root: PathBuf::new(),
        install_dir: Some(custom.folder.clone()),
        proton_prefix: None,
        manifest_titles: Vec::new(),
        registry_ignored: false,
        confidence: Confidence::Manual,
        files: set.files.into_values().collect(),
        save_locations: vec![SaveLocation::dir(&custom.folder)],
        truncated: set.truncated,
        key_collision: false,
        suggested_key: None,
        classes: FileClasses::everything(),
        foreign_prefixes: Vec::new(),
        cloud: Default::default(),
        pending_prefix: None,
        shared: Default::default(),
        incomplete: set.skipped,
        aliases: Vec::new(),
    }
}
