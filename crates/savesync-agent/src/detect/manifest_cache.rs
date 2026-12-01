use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::manifest::{Manifest, ManifestError, ManifestGame};

pub const CACHE_FORMAT: u32 = 2;
pub const CACHE_FILE: &str = "ludusavi-manifest.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    NotModified,
    Modified { body: Vec<u8>, etag: Option<String> },
}

pub trait ManifestFetcher {
    fn fetch(&self, url: &str, etag: Option<&str>) -> Result<Fetched, String>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    Unchanged,
    Updated { games: usize, skipped: usize },
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    format: u32,
    url: String,
    etag: Option<String>,
    games: Vec<ManifestGame>,
}

#[derive(Debug, Clone)]
pub struct ManifestCache {
    dir: PathBuf,
}

impl ManifestCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join(CACHE_FILE)
    }

    fn read(&self) -> Result<Option<CacheFile>, ManifestError> {
        let bytes = match fs::read(self.path()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let cache: CacheFile = serde_json::from_slice(&bytes).map_err(|e| ManifestError::Cache(e.to_string()))?;
        // Un cache plus ancien reste utilisable en attendant le prochain téléchargement (sans clés de registre).
        if cache.format == 0 || cache.format > CACHE_FORMAT {
            return Ok(None);
        }
        Ok(Some(cache))
    }

    /// Lu au début du fichier : le cache complet fait des dizaines de Mo.
    pub fn is_current(&self) -> bool {
        let mut head = [0u8; 32];
        let read = fs::File::open(self.path()).and_then(|mut file| std::io::Read::read(&mut file, &mut head));
        let Ok(read) = read else {
            return false;
        };
        let text = String::from_utf8_lossy(&head[..read]);
        let digits: String = text
            .strip_prefix("{\"format\":")
            .unwrap_or_default()
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        digits.parse::<u32>().is_ok_and(|format| format == CACHE_FORMAT)
    }

    pub fn load(&self) -> Result<Option<Manifest>, ManifestError> {
        Ok(self.read()?.map(|cache| Manifest::from_games(cache.games)))
    }

    pub fn etag(&self) -> Option<String> {
        self.read().ok().flatten().and_then(|cache| cache.etag)
    }

    pub fn update(&self, fetcher: &dyn ManifestFetcher, url: &str) -> Result<UpdateOutcome, ManifestError> {
        let current = self
            .read()
            .ok()
            .flatten()
            .filter(|cache| cache.url == url && cache.format == CACHE_FORMAT);
        let etag = current.as_ref().and_then(|cache| cache.etag.as_deref());
        match fetcher.fetch(url, etag).map_err(ManifestError::Fetch)? {
            Fetched::NotModified if current.is_some() => Ok(UpdateOutcome::Unchanged),
            Fetched::NotModified => Err(ManifestError::Fetch(
                "réponse 304 alors qu'aucune version n'est en cache".into(),
            )),
            Fetched::Modified { body, etag } => {
                let parsed = Manifest::from_yaml(&body)?;
                if parsed.manifest.is_empty() {
                    return Err(ManifestError::Empty {
                        skipped: parsed.skipped,
                    });
                }
                let games = parsed.manifest.games().to_vec();
                let count = games.len();
                self.write(&CacheFile {
                    format: CACHE_FORMAT,
                    url: url.to_owned(),
                    etag,
                    games,
                })?;
                Ok(UpdateOutcome::Updated {
                    games: count,
                    skipped: parsed.skipped,
                })
            }
        }
    }

    fn write(&self, cache: &CacheFile) -> Result<(), ManifestError> {
        fs::create_dir_all(&self.dir)?;
        let bytes = serde_json::to_vec(cache).map_err(|e| ManifestError::Cache(e.to_string()))?;
        let partial = self.dir.join(format!("{CACHE_FILE}.part"));
        {
            let mut file = fs::File::create(&partial)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        fs::rename(&partial, self.path())?;
        Ok(())
    }
}

pub fn load_yaml_file(path: &Path) -> Result<Manifest, ManifestError> {
    let file = fs::File::open(path)?;
    Ok(Manifest::from_yaml_reader(std::io::BufReader::new(file))?.manifest)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::detect::manifest::MANIFEST_URL;
    use crate::detect::manifest::tests::MINI;

    struct FakeServer {
        body: RefCell<Vec<u8>>,
        etag: RefCell<String>,
        requests: RefCell<Vec<Option<String>>>,
        fail: RefCell<bool>,
    }

    impl FakeServer {
        fn new(body: &str, etag: &str) -> Self {
            Self {
                body: RefCell::new(body.as_bytes().to_vec()),
                etag: RefCell::new(etag.into()),
                requests: RefCell::default(),
                fail: RefCell::new(false),
            }
        }
    }

    impl ManifestFetcher for FakeServer {
        fn fetch(&self, _url: &str, etag: Option<&str>) -> Result<Fetched, String> {
            self.requests.borrow_mut().push(etag.map(str::to_owned));
            if *self.fail.borrow() {
                return Err("réseau injoignable".into());
            }
            if etag == Some(self.etag.borrow().as_str()) {
                return Ok(Fetched::NotModified);
            }
            Ok(Fetched::Modified {
                body: self.body.borrow().clone(),
                etag: Some(self.etag.borrow().clone()),
            })
        }
    }

    #[test]
    fn first_download_then_etag_then_new_version() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = ManifestCache::new(tmp.path().join("cache"));
        assert!(cache.load().unwrap().is_none());
        let server = FakeServer::new(MINI, "\"v1\"");

        let outcome = cache.update(&server, MANIFEST_URL).unwrap();
        assert!(matches!(outcome, UpdateOutcome::Updated { skipped: 1, .. }));
        assert_eq!(cache.etag().as_deref(), Some("\"v1\""));
        let loaded = cache.load().unwrap().unwrap();
        assert_eq!(loaded.by_steam_id(504_230)[0].title, "Celeste");

        assert_eq!(cache.update(&server, MANIFEST_URL).unwrap(), UpdateOutcome::Unchanged);
        *server.etag.borrow_mut() = "\"v2\"".into();
        *server.body.borrow_mut() = b"Nouveau Jeu:\n  files:\n    <home>/x: {}\n".to_vec();
        assert_eq!(
            cache.update(&server, MANIFEST_URL).unwrap(),
            UpdateOutcome::Updated { games: 1, skipped: 0 }
        );
        assert_eq!(cache.load().unwrap().unwrap().len(), 1);
        assert_eq!(
            *server.requests.borrow(),
            [None, Some("\"v1\"".into()), Some("\"v1\"".into())]
        );
    }

    #[test]
    fn failures_keep_the_previous_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = ManifestCache::new(tmp.path());
        let server = FakeServer::new(MINI, "\"v1\"");
        cache.update(&server, MANIFEST_URL).unwrap();
        let before = fs::read(cache.path()).unwrap();

        *server.fail.borrow_mut() = true;
        assert!(matches!(
            cache.update(&server, MANIFEST_URL),
            Err(ManifestError::Fetch(_))
        ));
        *server.fail.borrow_mut() = false;
        *server.etag.borrow_mut() = "\"v2\"".into();
        *server.body.borrow_mut() = b"not: [valid".to_vec();
        assert!(matches!(
            cache.update(&server, MANIFEST_URL),
            Err(ManifestError::Yaml(_))
        ));
        *server.body.borrow_mut() = b"Vide:\n  steam:\n    id: 3\n".to_vec();
        assert!(matches!(
            cache.update(&server, MANIFEST_URL),
            Err(ManifestError::Empty { .. })
        ));
        assert_eq!(fs::read(cache.path()).unwrap(), before);
    }

    #[test]
    fn damaged_cache_triggers_a_full_download() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = ManifestCache::new(tmp.path());
        fs::write(cache.path(), b"{ abim").unwrap();
        assert!(matches!(cache.load(), Err(ManifestError::Cache(_))));
        let server = FakeServer::new(MINI, "\"v1\"");
        cache.update(&server, MANIFEST_URL).unwrap();
        assert_eq!(*server.requests.borrow(), [None]);
        cache.update(&server, "https://tower.local:7420/manifest.yaml").unwrap();
        assert_eq!(server.requests.borrow()[1], None);
        fs::write(cache.path(), br#"{"format":0,"url":"u","etag":null,"games":[]}"#).unwrap();
        assert!(cache.load().unwrap().is_none());
    }

    #[test]
    fn a_cache_without_registry_keys_is_used_then_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = ManifestCache::new(tmp.path());
        let server = FakeServer::new(MINI, "\"v1\"");
        cache.update(&server, MANIFEST_URL).unwrap();
        assert!(cache.is_current());
        let current = fs::read_to_string(cache.path()).unwrap();
        let old = current.replacen(&format!("{{\"format\":{CACHE_FORMAT}"), "{\"format\":1", 1);
        fs::write(cache.path(), old).unwrap();
        assert!(!cache.is_current());
        assert!(cache.load().unwrap().is_some(), "toujours utilisable en attendant");
        cache.update(&server, MANIFEST_URL).unwrap();
        assert_eq!(server.requests.borrow()[1], None, "pas d'ETag : téléchargement complet");
        assert!(cache.is_current());
        assert!(!ManifestCache::new(tmp.path().join("absent")).is_current());
    }

    #[test]
    fn yaml_file_loader() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("manifest.yaml");
        fs::write(&path, MINI).unwrap();
        assert!(!load_yaml_file(&path).unwrap().is_empty());
        assert!(load_yaml_file(&tmp.path().join("absent.yaml")).is_err());
    }
}
