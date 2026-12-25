use std::collections::HashMap;
use std::io::Read;

use savesync_core::slugify;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;

/// Jamais embarqué (données PCGamingWiki sous CC BY-NC-SA 3.0) : téléchargé puis mis en cache.
pub const MANIFEST_URL: &str =
    "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/refs/heads/data/data/manifest.yaml";

pub const ATTRIBUTION: &str = "Emplacements des sauvegardes : manifeste Ludusavi (licence MIT), \
     d'après PCGamingWiki (CC BY-NC-SA 3.0).";

pub const MAX_NAME_CANDIDATES: usize = 5;

#[derive(Debug, Clone, Default)]
pub struct Manifest {
    games: Vec<ManifestGame>,
    by_steam: HashMap<u32, Vec<usize>>,
    by_gog: HashMap<u64, Vec<usize>>,
    by_lutris: HashMap<String, Vec<usize>>,
    by_install_dir: HashMap<String, Vec<usize>>,
    by_name: HashMap<String, Vec<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestGame {
    pub title: String,
    #[serde(default)]
    pub files: Vec<FileRule>,
    #[serde(default)]
    pub install_dirs: Vec<String>,
    #[serde(default)]
    pub steam_ids: Vec<u32>,
    #[serde(default)]
    pub gog_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lutris_id: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub steam_cloud: bool,
    #[serde(default)]
    pub has_registry: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry: Vec<FileRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub launch_exes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRule {
    pub path: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub when: Vec<Constraint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Constraint {
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub store: Option<String>,
}

impl FileRule {
    pub fn applies_to(&self, os: &str, store: Option<&str>) -> bool {
        self.when.is_empty()
            || self.when.iter().any(|c| {
                c.os.as_deref().is_none_or(|o| o.eq_ignore_ascii_case(os))
                    && match (c.store.as_deref(), store) {
                        (Some(wanted), Some(store)) => wanted.eq_ignore_ascii_case(store),
                        _ => true,
                    }
            })
    }

    pub fn wanted(&self, include_config: bool) -> bool {
        self.tags.is_empty()
            || self.tags.iter().any(|t| t.eq_ignore_ascii_case("save"))
            || (include_config && self.tags.iter().any(|t| t.eq_ignore_ascii_case("config")))
    }
}

impl ManifestGame {
    pub fn rules<'a>(
        &'a self,
        os: &'a str,
        store: Option<&'a str>,
        include_config: bool,
    ) -> impl Iterator<Item = &'a FileRule> + 'a {
        self.files
            .iter()
            .filter(move |rule| rule.applies_to(os, store) && rule.wanted(include_config))
    }
}

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("manifeste Ludusavi : YAML invalide : {0}")]
    Yaml(String),
    #[error("manifeste Ludusavi : {0}")]
    Io(#[from] std::io::Error),
    #[error("manifeste Ludusavi : cache illisible : {0}")]
    Cache(String),
    #[error("manifeste Ludusavi : téléchargement impossible : {0}")]
    Fetch(String),
    #[error("manifeste Ludusavi : aucun jeu lu ({skipped} entrées ignorées)")]
    Empty { skipped: usize },
}

#[derive(Debug)]
pub struct Parsed {
    pub manifest: Manifest,
    pub skipped: usize,
}

impl Manifest {
    pub fn from_yaml(bytes: &[u8]) -> Result<Parsed, ManifestError> {
        let raw: RawManifest = yaml_serde::from_slice(bytes).map_err(|e| ManifestError::Yaml(e.to_string()))?;
        Ok(Self::from_raw(raw))
    }

    pub fn from_yaml_reader(mut reader: impl Read) -> Result<Parsed, ManifestError> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        Self::from_yaml(&bytes)
    }

    pub fn from_games(games: Vec<ManifestGame>) -> Self {
        let mut manifest = Self {
            games,
            ..Self::default()
        };
        manifest.reindex();
        manifest
    }

    fn from_raw(raw: RawManifest) -> Parsed {
        let mut games = Vec::new();
        let mut aliases: Vec<(String, String)> = Vec::new();
        for (title, entry) in raw.entries {
            let Some(entry) = entry else {
                continue;
            };
            if let Some(target) = entry.alias.filter(|t| !t.is_empty()) {
                aliases.push((title, target));
                continue;
            }
            let rules = |map: Option<indexmap_like::OrderedMap<Option<RawFile>>>| -> Vec<FileRule> {
                map.unwrap_or_default()
                    .into_iter()
                    .map(|(path, file)| {
                        let file = file.unwrap_or_default();
                        FileRule {
                            path,
                            tags: file.tags.unwrap_or_default(),
                            when: file
                                .when
                                .unwrap_or_default()
                                .into_iter()
                                .map(|c| Constraint {
                                    os: c.os,
                                    store: c.store,
                                })
                                .collect(),
                        }
                    })
                    .collect()
            };
            let files = rules(entry.files);
            let registry = rules(entry.registry);
            let has_registry = !registry.is_empty();
            let mut launch_exes: Vec<String> = entry
                .launch
                .iter()
                .flat_map(|launch| launch.iter())
                .filter_map(|(path, _)| scalar_text(path))
                .filter_map(|path| path.rsplit(['/', '\\']).next().map(str::to_lowercase))
                .filter(|name| !name.is_empty())
                .collect();
            launch_exes.sort();
            launch_exes.dedup();
            if files.is_empty() && !has_registry {
                continue;
            }
            let ids = entry.id.unwrap_or_default();
            let lutris_id = ids.lutris.clone().filter(|id| !id.is_empty());
            let steam_ids = entry
                .steam
                .and_then(|s| s.id)
                .into_iter()
                .chain(ids.steam_extra.unwrap_or_default())
                .filter_map(|id| u32::try_from(id).ok().filter(|&id| id != 0))
                .collect();
            let gog_ids = entry
                .gog
                .and_then(|g| g.id)
                .into_iter()
                .chain(ids.gog_extra.unwrap_or_default())
                .filter(|&id| id != 0)
                .collect();
            games.push(ManifestGame {
                title,
                files,
                install_dirs: entry
                    .install_dir
                    .map(|dirs| dirs.iter().filter_map(|(k, _)| scalar_text(k)).collect())
                    .unwrap_or_default(),
                steam_ids,
                gog_ids,
                lutris_id,
                aliases: Vec::new(),
                steam_cloud: entry.cloud.and_then(|c| c.steam).unwrap_or(false),
                has_registry,
                registry,
                launch_exes,
            });
        }
        let positions: HashMap<String, usize> = games.iter().enumerate().map(|(i, g)| (g.title.clone(), i)).collect();
        for (alias, target) in aliases {
            // Un seul niveau d'alias : le manifeste principal n'en a jamais plus (et refuse les boucles).
            if let Some(&index) = positions.get(&target) {
                games[index].aliases.push(alias);
            }
        }
        Parsed {
            manifest: Self::from_games(games),
            skipped: raw.skipped,
        }
    }

    fn reindex(&mut self) {
        self.by_steam.clear();
        self.by_gog.clear();
        self.by_lutris.clear();
        self.by_install_dir.clear();
        self.by_name.clear();
        for (index, game) in self.games.iter().enumerate() {
            for &id in &game.steam_ids {
                self.by_steam.entry(id).or_default().push(index);
            }
            for &id in &game.gog_ids {
                self.by_gog.entry(id).or_default().push(index);
            }
            if let Some(id) = &game.lutris_id {
                self.by_lutris.entry(id.clone()).or_default().push(index);
            }
            for dir in &game.install_dirs {
                let slots = self.by_install_dir.entry(dir.to_lowercase()).or_default();
                if !slots.contains(&index) {
                    slots.push(index);
                }
            }
            for name in std::iter::once(&game.title).chain(&game.aliases) {
                let slots = self.by_name.entry(name_key(name)).or_default();
                if !slots.contains(&index) {
                    slots.push(index);
                }
            }
        }
    }

    pub fn games(&self) -> &[ManifestGame] {
        &self.games
    }

    pub fn len(&self) -> usize {
        self.games.len()
    }

    pub fn is_empty(&self) -> bool {
        self.games.is_empty()
    }

    pub fn by_steam_id(&self, appid: u32) -> Vec<&ManifestGame> {
        self.lookup(self.by_steam.get(&appid))
    }

    pub fn by_gog_id(&self, id: u64) -> Vec<&ManifestGame> {
        self.lookup(self.by_gog.get(&id))
    }

    pub fn by_lutris_id(&self, slug: &str) -> Vec<&ManifestGame> {
        self.lookup(self.by_lutris.get(slug))
    }

    /// Nom de dossier d'installation (`installDir`), sans tenir compte de la casse.
    pub fn by_install_dir(&self, folder: &str) -> Vec<&ManifestGame> {
        let mut found = self.lookup(self.by_install_dir.get(&folder.to_lowercase()));
        found.truncate(MAX_NAME_CANDIDATES);
        found
    }

    pub fn by_name(&self, name: &str) -> Vec<&ManifestGame> {
        let mut found = self.lookup(self.by_name.get(&name_key(name)));
        found.truncate(MAX_NAME_CANDIDATES);
        found
    }

    pub fn for_steam_game(&self, appid: u32, name: &str) -> Vec<&ManifestGame> {
        let by_id = self.by_steam_id(appid);
        if !by_id.is_empty() || name.trim().is_empty() {
            return by_id;
        }
        self.by_name(name)
    }

    fn lookup(&self, indices: Option<&Vec<usize>>) -> Vec<&ManifestGame> {
        indices
            .into_iter()
            .flatten()
            .filter_map(|&i| self.games.get(i))
            .collect()
    }
}

pub fn name_key(name: &str) -> String {
    let cleaned: String = name.chars().filter(|c| !matches!(c, '™' | '®' | '©')).collect();
    slugify(&cleaned)
}

fn scalar_text(value: &yaml_serde::Value) -> Option<String> {
    match value {
        yaml_serde::Value::String(text) => Some(text.clone()),
        yaml_serde::Value::Number(number) => Some(number.to_string()),
        yaml_serde::Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// Lecture entrée par entrée : une entrée mal formée est comptée et ignorée, pas fatale.
struct RawManifest {
    entries: Vec<(String, Option<RawGame>)>,
    skipped: usize,
}

impl<'de> Deserialize<'de> for RawManifest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RawVisitor;

        impl<'de> Visitor<'de> for RawVisitor {
            type Value = RawManifest;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("une table titre → entrée")
            }

            fn visit_unit<E: de::Error>(self) -> Result<RawManifest, E> {
                Ok(RawManifest {
                    entries: Vec::new(),
                    skipped: 0,
                })
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<RawManifest, A::Error> {
                let mut entries = Vec::new();
                let mut skipped = 0;
                while let Some(key) = map.next_key::<yaml_serde::Value>()? {
                    let value: yaml_serde::Value = map.next_value()?;
                    let Some(title) = scalar_text(&key) else {
                        skipped += 1;
                        continue;
                    };
                    if value.is_null() {
                        entries.push((title, None));
                        continue;
                    }
                    match yaml_serde::from_value::<RawGame>(value) {
                        Ok(game) => entries.push((title, Some(game))),
                        Err(_) => skipped += 1,
                    }
                }
                Ok(RawManifest { entries, skipped })
            }
        }

        deserializer.deserialize_map(RawVisitor)
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawGame {
    files: Option<indexmap_like::OrderedMap<Option<RawFile>>>,
    #[serde(rename = "installDir")]
    install_dir: Option<yaml_serde::Mapping>,
    launch: Option<yaml_serde::Mapping>,
    registry: Option<indexmap_like::OrderedMap<Option<RawFile>>>,
    steam: Option<RawStore>,
    gog: Option<RawStore>,
    id: Option<RawIds>,
    alias: Option<String>,
    cloud: Option<RawCloud>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawFile {
    tags: Option<Vec<String>>,
    when: Option<Vec<RawConstraint>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawConstraint {
    os: Option<String>,
    store: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawStore {
    id: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawIds {
    #[serde(rename = "steamExtra")]
    steam_extra: Option<Vec<u64>>,
    #[serde(rename = "gogExtra")]
    gog_extra: Option<Vec<u64>>,
    lutris: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RawCloud {
    steam: Option<bool>,
}

mod indexmap_like {
    use serde::de::{MapAccess, Visitor};
    use serde::{Deserialize, Deserializer};

    pub(super) struct OrderedMap<V>(pub Vec<(String, V)>);

    impl<V> IntoIterator for OrderedMap<V> {
        type Item = (String, V);
        type IntoIter = std::vec::IntoIter<(String, V)>;

        fn into_iter(self) -> Self::IntoIter {
            self.0.into_iter()
        }
    }

    impl<V> Default for OrderedMap<V> {
        fn default() -> Self {
            Self(Vec::new())
        }
    }

    impl<'de, V: Deserialize<'de>> Deserialize<'de> for OrderedMap<V> {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct MapVisitor<V>(std::marker::PhantomData<V>);

            impl<'de, V: Deserialize<'de>> Visitor<'de> for MapVisitor<V> {
                type Value = OrderedMap<V>;

                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("une table")
                }

                fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                    Ok(OrderedMap(Vec::new()))
                }

                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut out = Vec::new();
                    while let Some((key, value)) = map.next_entry::<String, V>()? {
                        out.push((key, value));
                    }
                    Ok(OrderedMap(out))
                }
            }

            deserializer.deserialize_map(MapVisitor(std::marker::PhantomData))
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const MINI: &str = include_str!("../../testdata/ludusavi-mini.yaml");

    pub(crate) fn mini() -> Manifest {
        Manifest::from_yaml(MINI.as_bytes())
            .expect("manifeste de test")
            .manifest
    }

    #[test]
    fn parses_the_hand_written_manifest() {
        let parsed = Manifest::from_yaml(MINI.as_bytes()).unwrap();
        assert_eq!(parsed.skipped, 1, "l'entrée « Entrée cassée » est ignorée");
        let m = parsed.manifest;
        let celeste = m.by_steam_id(504_230);
        assert_eq!(celeste.len(), 1);
        assert_eq!(celeste[0].title, "Celeste");
        assert_eq!(celeste[0].install_dirs, ["Celeste"]);
        assert!(celeste[0].steam_cloud);
        assert_eq!(m.by_steam_id(999_001)[0].title, "Celeste");
        assert_eq!(m.by_name("CÉLESTE")[0].title, "Celeste");
        assert_eq!(m.by_name("Celeste Classic")[0].title, "Celeste");
        assert_eq!(m.by_name("Hollow Knight™")[0].title, "Hollow Knight");
        assert_eq!(m.by_gog_id(1_234)[0].title, "Hollow Knight");
        assert_eq!(m.by_name("2048")[0].title, "2048");
        assert!(m.by_name("Sans infos").is_empty());
        let prefs = m.by_name("Unity Prefs")[0];
        assert!(prefs.has_registry);
        assert!(prefs.files.is_empty());
        assert_eq!(prefs.registry[0].path, "HKEY_CURRENT_USER/Software/Studio/Unity Prefs");
        assert!(prefs.registry[0].wanted(false));
        assert!(
            m.for_steam_game(1, "Hollow Knight")
                .iter()
                .any(|g| g.title == "Hollow Knight")
        );
        assert!(m.for_steam_game(1, "").is_empty());
    }

    #[test]
    fn rules_are_filtered_by_os_store_and_tags() {
        let m = mini();
        let celeste = m.by_steam_id(504_230)[0];
        let paths =
            |os, store, config| -> Vec<&str> { celeste.rules(os, store, config).map(|r| r.path.as_str()).collect() };
        assert_eq!(
            paths("windows", Some("steam"), false),
            [
                "<winLocalAppData>/Celeste/Saves",
                "<base>/Saves/*.celeste",
                "<root>/userdata/<storeUserId>/504230/remote"
            ]
        );
        assert_eq!(
            paths("linux", Some("steam"), false),
            [
                "<xdgData>/Celeste/Saves",
                "<base>/Saves/*.celeste",
                "<root>/userdata/<storeUserId>/504230/remote"
            ]
        );
        assert!(paths("windows", Some("steam"), true).contains(&"<winLocalAppData>/Celeste/Settings.celeste"));
        assert!(!paths("windows", Some("steam"), false).contains(&"<winDocuments>/Celeste GOG"));
        assert!(paths("windows", None, false).contains(&"<winDocuments>/Celeste GOG"));
    }

    #[test]
    fn broken_yaml_is_an_error_and_empty_is_fine() {
        assert!(matches!(
            Manifest::from_yaml(b"- a\n- b\n"),
            Err(ManifestError::Yaml(_))
        ));
        assert!(matches!(
            Manifest::from_yaml(b"a: [unclosed"),
            Err(ManifestError::Yaml(_))
        ));
        assert!(Manifest::from_yaml(b"").unwrap().manifest.is_empty());
    }

    #[test]
    fn json_round_trip_of_entries() {
        let m = mini();
        let json = serde_json::to_string(m.games()).unwrap();
        let games: Vec<ManifestGame> = serde_json::from_str(&json).unwrap();
        let again = Manifest::from_games(games);
        assert_eq!(again.games(), m.games());
        assert_eq!(again.by_name("celeste classic")[0].title, "Celeste");
    }

    #[test]
    #[ignore = "mesure de performance, à lancer à la main"]
    fn manifest_the_size_of_the_real_one() {
        let mut yaml = String::new();
        for i in 0..50_000 {
            yaml.push_str(&format!(
                "\"Jeu numéro {i}: Édition \\\"spéciale\\\"\":\n  files:\n    <winAppData>/Studio {i}/Saves:\n      tags:\n        - save\n      when:\n        - os: windows\n    <base>/config-{i}.ini:\n      tags:\n        - config\n    <home>/.local/share/jeu{i}/*.sav:\n      when:\n        - os: linux\n          store: steam\n  installDir:\n    Jeu{i}: {{}}\n  steam:\n    id: {}\n  id:\n    steamExtra:\n      - {}\n  cloud:\n    steam: true\n  notes:\n    - message: texte libre pour grossir l'entrée comme dans le vrai manifeste\n",
                i + 10,
                i + 1_000_000,
            ));
        }
        let started = std::time::Instant::now();
        let parsed = Manifest::from_yaml(yaml.as_bytes()).unwrap();
        let yaml_time = started.elapsed();
        assert_eq!(parsed.manifest.len(), 50_000);
        let json = serde_json::to_vec(parsed.manifest.games()).unwrap();
        let started = std::time::Instant::now();
        let games: Vec<ManifestGame> = serde_json::from_slice(&json).unwrap();
        let again = Manifest::from_games(games);
        let json_time = started.elapsed();
        assert_eq!(
            again.by_steam_id(1_000_123)[0].title,
            "Jeu numéro 123: Édition \"spéciale\""
        );
        println!(
            "YAML : {} Mo en {yaml_time:?} ; cache JSON : {} Mo relu et indexé en {json_time:?}",
            yaml.len() / 1_000_000,
            json.len() / 1_000_000
        );
    }
}
