use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use reqwest::StatusCode;
use savesync_core::game_key::GameKeyKind;
use savesync_core::{GameKey, Sha256};
use serde_json::Value;

use crate::detect::launchers::lutris_slugs;
use crate::detect::steam::is_shortcut_appid;
use crate::detect::{DetectedGame, GameSource, Host, LauncherRoots};

#[cfg(test)]
mod tests;

pub const MAX_IMAGE: u64 = 8 << 20;
pub const STEAM_CDN: &str = "https://cdn.cloudflare.steamstatic.com/steam/apps";
pub const STEAMGRIDDB_API: &str = "https://www.steamgriddb.com/api/v2";
const MAX_JSON: u64 = 1 << 20;
const MAX_FILES: usize = 600;
const MAX_BYTES: u64 = 120 << 20;
/// Une image absente du CDN n'est pas redemandée à chaque ouverture de l'app.
const MISS_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const IMAGE_EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "webp"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverTarget {
    pub key: GameKey,
    pub name: String,
    pub steam_appid: Option<u32>,
    pub steam_roots: Vec<PathBuf>,
}

impl CoverTarget {
    pub fn from_game(game: &DetectedGame, steam_roots: &[PathBuf]) -> Self {
        let mut roots = steam_roots.to_vec();
        if game.steam_root.is_absolute() && !roots.contains(&game.steam_root) {
            roots.insert(0, game.steam_root.clone());
        }
        let appid = match game.source {
            GameSource::Steam | GameSource::NonSteam | GameSource::ProtonPrefix => game.steam_appid,
            _ => None,
        };
        Self {
            key: game.key.clone(),
            name: game.name.clone(),
            steam_appid: appid.or_else(|| steam_appid(&game.key)),
            steam_roots: roots,
        }
    }

    pub fn from_key(key: &GameKey, name: &str, steam_roots: &[PathBuf]) -> Self {
        Self {
            key: key.clone(),
            name: name.to_owned(),
            steam_appid: steam_appid(key),
            steam_roots: steam_roots.to_vec(),
        }
    }

    /// Un raccourci non-Steam n'a d'image que dans Steam (personnalisée) ou chez son lanceur.
    fn store_appid(&self) -> Option<u32> {
        self.steam_appid.filter(|id| !is_shortcut_appid(*id))
    }
}

fn steam_appid(key: &GameKey) -> Option<u32> {
    match key {
        GameKey::Steam(appid) => Some(appid.get()),
        _ => None,
    }
}

pub fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn extension(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "jpg",
    }
}

/// N'importe quel fichier ne sert pas d'image : taille bornée et format reconnu à son contenu.
pub fn read_image(path: &Path) -> Option<(Vec<u8>, &'static str)> {
    let file = fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_IMAGE {
        return None;
    }
    let mime = image_mime(&bytes)?;
    Some((bytes, mime))
}

fn usable(path: &Path) -> bool {
    fs::File::open(path)
        .and_then(|mut file| {
            let mut head = [0u8; 16];
            let read = file.read(&mut head)?;
            let size = file.metadata()?.len();
            Ok(size <= MAX_IMAGE && image_mime(&head[..read]).is_some())
        })
        .unwrap_or(false)
}

fn first_usable(candidates: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    candidates.into_iter().find(|path| usable(path))
}

/// Image personnalisée dans Steam (`grid/<appid>p.png`), choix de l'utilisateur : elle passe avant tout.
fn steam_grid(target: &CoverTarget) -> Option<PathBuf> {
    let appid = target.steam_appid?;
    let mut candidates = Vec::new();
    for root in &target.steam_roots {
        let Ok(users) = fs::read_dir(root.join("userdata")) else {
            continue;
        };
        let mut accounts: Vec<PathBuf> = users.flatten().map(|e| e.path()).collect();
        accounts.sort();
        for account in accounts {
            let grid = account.join("config").join("grid");
            candidates.extend(IMAGE_EXTENSIONS.iter().map(|ext| grid.join(format!("{appid}p.{ext}"))));
        }
    }
    first_usable(candidates)
}

/// Cache de la bibliothèque Steam : ancienne forme `<appid>_library_600x900.jpg`, nouvelle `<appid>/…`.
fn steam_library_cache(target: &CoverTarget) -> Option<PathBuf> {
    let appid = target.store_appid()?;
    for name in ["library_600x900", "header"] {
        let mut candidates = Vec::new();
        for root in &target.steam_roots {
            let cache = root.join("appcache").join("librarycache");
            candidates.push(cache.join(format!("{appid}_{name}.jpg")));
            let dir = cache.join(appid.to_string());
            candidates.push(dir.join(format!("{name}.jpg")));
            let mut nested: Vec<PathBuf> = fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .map(|p| p.join(format!("{name}.jpg")))
                .collect();
            nested.sort();
            candidates.extend(nested);
        }
        if let Some(found) = first_usable(candidates) {
            return Some(found);
        }
    }
    None
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LauncherArt {
    by_key: HashMap<GameKey, Vec<PathBuf>>,
}

impl LauncherArt {
    pub fn load(host: &Host) -> Self {
        let cache = match host {
            Host::Linux(dirs) => Some(dirs.xdg_cache.join("lutris")),
            Host::Windows(_) => None,
        };
        Self::from_roots(&LauncherRoots::from_host(host), cache.as_deref())
    }

    pub fn from_roots(roots: &LauncherRoots, lutris_cache: Option<&Path>) -> Self {
        let mut art = Self::default();
        for heroic in &roots.heroic {
            art.add_heroic(heroic);
        }
        for dirs in &roots.lutris {
            let mut folders = vec![dirs.data.clone()];
            folders.extend(lutris_cache.map(Path::to_path_buf));
            if let Some(sandbox) = dirs.data.parent().and_then(Path::parent) {
                folders.push(sandbox.join("cache").join("lutris"));
            }
            for (name, slug) in lutris_slugs(dirs) {
                if !is_plain(&slug) {
                    continue;
                }
                let file = format!("{slug}.jpg");
                let mut files = Vec::new();
                for kind in ["coverart", "banners"] {
                    files.extend(folders.iter().map(|f| f.join(kind).join(&file)));
                }
                art.add(GameKey::non_steam_from_name(&name), files);
            }
        }
        art
    }

    fn add(&mut self, key: GameKey, files: Vec<PathBuf>) {
        self.by_key.entry(key).or_default().extend(files);
    }

    /// Heroic range chaque image téléchargée sous le SHA-256 de son adresse, dans `images-cache`.
    fn add_heroic(&mut self, config: &Path) {
        let images = config.join("images-cache");
        let files = [
            "store_cache/legendary_library.json",
            "store_cache/gog_library.json",
            "store_cache/nile_library.json",
            "sideload_apps/library.json",
        ];
        for file in files {
            let Some(value) = fs::read(config.join(file))
                .ok()
                .filter(|b| b.len() as u64 <= 64 << 20)
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            else {
                continue;
            };
            let mut entries = Vec::new();
            collect_heroic(&value, &mut entries);
            for entry in entries {
                let paths: Vec<PathBuf> = entry.art.iter().filter_map(|art| heroic_file(&images, art)).collect();
                if paths.is_empty() {
                    continue;
                }
                let kind = match file {
                    "store_cache/legendary_library.json" => Some(GameKeyKind::Epic),
                    "store_cache/gog_library.json" => Some(GameKeyKind::Gog),
                    _ => None,
                };
                if let Some(kind) = kind
                    && let Ok(key) = format!("{}:{}", kind.prefix(), entry.app).parse::<GameKey>()
                {
                    self.add(key, paths.clone());
                }
                if let Some(title) = &entry.title {
                    self.add(GameKey::non_steam_from_name(title), paths);
                }
            }
        }
    }

    pub fn find(&self, target: &CoverTarget) -> Option<PathBuf> {
        let by_name = GameKey::non_steam_from_name(&target.name);
        [&target.key, &by_name]
            .into_iter()
            .filter_map(|key| self.by_key.get(key))
            .find_map(|files| first_usable(files.iter().cloned()))
    }
}

struct HeroicEntry {
    app: String,
    title: Option<String>,
    art: Vec<String>,
}

fn collect_heroic(value: &Value, out: &mut Vec<HeroicEntry>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect_heroic(item, out)),
        Value::Object(map) => {
            let text = |name: &str| map.get(name).and_then(Value::as_str).filter(|t| !t.trim().is_empty());
            if let Some(app) = text("app_name") {
                let art = ["art_square", "art_cover"]
                    .iter()
                    .filter_map(|name| text(name))
                    .map(str::to_owned)
                    .collect();
                out.push(HeroicEntry {
                    app: app.to_owned(),
                    title: text("title").map(str::to_owned),
                    art,
                });
            } else {
                map.values().for_each(|item| collect_heroic(item, out));
            }
        }
        _ => {}
    }
}

fn heroic_file(images: &Path, art: &str) -> Option<PathBuf> {
    if let Some(local) = art.strip_prefix("file://") {
        let local = local
            .strip_prefix('/')
            .filter(|rest| rest.get(1..2) == Some(":"))
            .unwrap_or(local);
        return Some(PathBuf::from(local)).filter(|p| p.is_absolute());
    }
    if art.starts_with("http://") || art.starts_with("https://") {
        return Some(images.join(Sha256::digest(art.as_bytes()).to_hex()));
    }
    Some(PathBuf::from(art)).filter(|p| p.is_absolute())
}

fn is_plain(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\', '\0']) && !name.starts_with('.')
}

/// Images déjà sur l'appareil, dans l'ordre : choix de l'utilisateur dans Steam, cache de Steam, autre lanceur.
pub fn find_local(target: &CoverTarget, art: &LauncherArt) -> Option<PathBuf> {
    steam_grid(target)
        .or_else(|| steam_library_cache(target))
        .or_else(|| art.find(target))
}

#[derive(Debug, Clone)]
pub struct CoverCache {
    dir: PathBuf,
    max_files: usize,
    max_bytes: u64,
}

impl CoverCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            max_files: MAX_FILES,
            max_bytes: MAX_BYTES,
        }
    }

    pub fn with_limits(mut self, max_files: usize, max_bytes: u64) -> Self {
        self.max_files = max_files;
        self.max_bytes = max_bytes;
        self
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn stem(key: &GameKey) -> String {
        Sha256::digest(key.to_string().as_bytes()).to_hex()[..32].to_owned()
    }

    pub fn get(&self, key: &GameKey) -> Option<PathBuf> {
        let stem = Self::stem(key);
        first_usable(["jpg", "png", "webp"].map(|ext| self.dir.join(format!("{stem}.{ext}"))))
    }

    pub fn missed_recently(&self, key: &GameKey) -> bool {
        fs::metadata(self.dir.join(format!("{}.none", Self::stem(key))))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .is_some_and(|age| age < MISS_TTL)
    }

    /// Une nouvelle source (clé SteamGridDB) peut trouver ce qui manquait.
    pub fn forget_misses(&self) {
        for entry in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if entry.path().extension().is_some_and(|e| e == "none") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    pub fn remember_miss(&self, key: &GameKey) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        fs::write(self.dir.join(format!("{}.none", Self::stem(key))), b"")
    }

    pub fn store(&self, key: &GameKey, bytes: &[u8]) -> io::Result<PathBuf> {
        let mime = image_mime(bytes).ok_or_else(|| io::Error::other("ce n'est pas une image"))?;
        if bytes.len() as u64 > MAX_IMAGE {
            return Err(io::Error::other("image trop grande"));
        }
        fs::create_dir_all(&self.dir)?;
        let stem = Self::stem(key);
        let target = self.dir.join(format!("{stem}.{}", extension(mime)));
        let temp = self.dir.join(format!(".{stem}.tmp"));
        {
            let mut file = fs::File::create(&temp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        fs::rename(&temp, &target)?;
        for other in ["jpg", "png", "webp", "none"]
            .iter()
            .filter(|ext| **ext != extension(mime))
        {
            let _ = fs::remove_file(self.dir.join(format!("{stem}.{other}")));
        }
        self.prune();
        Ok(target)
    }

    fn prune(&self) {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                meta.is_file()
                    .then(|| (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), e.path()))
            })
            .collect();
        files.sort();
        let mut count = files.len();
        let mut bytes: u64 = files.iter().map(|f| f.1).sum();
        for (_, size, path) in files {
            if count <= self.max_files && bytes <= self.max_bytes {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                count -= 1;
                bytes = bytes.saturating_sub(size);
            }
        }
    }
}

/// Téléchargements publics : autorités du système. SteamGridDB seulement avec une clé de l'utilisateur.
#[derive(Clone)]
pub struct CoverFetcher {
    http: reqwest::Client,
    steam_cdn: String,
    steamgriddb: Option<(String, String)>,
}

/// La clé SteamGridDB ne doit finir dans aucun journal.
impl std::fmt::Debug for CoverFetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoverFetcher")
            .field("steam_cdn", &self.steam_cdn)
            .field("steamgriddb", &self.steamgriddb.as_ref().map(|(base, _)| base))
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetched {
    Stored,
    Missing,
}

impl CoverFetcher {
    pub fn new(steamgriddb_key: Option<String>) -> Result<Self, String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent(concat!("SaveSync/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            steam_cdn: STEAM_CDN.into(),
            steamgriddb: steamgriddb_key
                .filter(|k| !k.trim().is_empty())
                .map(|k| (STEAMGRIDDB_API.into(), k.trim().to_owned())),
        })
    }

    pub fn with_endpoints(mut self, steam_cdn: &str, steamgriddb: Option<&str>) -> Self {
        self.steam_cdn = steam_cdn.trim_end_matches('/').to_owned();
        if let (Some(base), Some((_, key))) = (steamgriddb, self.steamgriddb.take()) {
            self.steamgriddb = Some((base.trim_end_matches('/').to_owned(), key));
        }
        self
    }

    async fn image(&self, url: &str) -> Result<Option<Vec<u8>>, String> {
        let response = self.http.get(url).send().await.map_err(|e| e.to_string())?;
        match response.status() {
            StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => return Ok(None),
            status if !status.is_success() => return Err(format!("HTTP {status}")),
            _ => {}
        }
        let bytes = read_limited(response, MAX_IMAGE).await?;
        Ok(bytes.filter(|b| image_mime(b).is_some()))
    }

    async fn json(&self, url: &str, key: &str) -> Result<Option<Value>, String> {
        let response = self
            .http
            .get(url)
            .bearer_auth(key)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        match response.status() {
            StatusCode::NOT_FOUND => return Ok(None),
            status if !status.is_success() => return Err(format!("HTTP {status}")),
            _ => {}
        }
        match read_limited(response, MAX_JSON).await? {
            Some(body) => serde_json::from_slice(&body).map(Some).map_err(|e| e.to_string()),
            None => Ok(None),
        }
    }

    async fn steamgriddb(&self, target: &CoverTarget) -> Result<Option<Vec<u8>>, String> {
        let Some((base, key)) = &self.steamgriddb else {
            return Ok(None);
        };
        let grids = match target.store_appid() {
            Some(appid) => format!("{base}/grids/steam/{appid}?dimensions=600x900&types=static"),
            None => {
                let search = format!("{base}/search/autocomplete/{}", encode(&target.name));
                let Some(found) = self.json(&search, key).await? else {
                    return Ok(None);
                };
                let Some(id) = found["data"][0]["id"].as_u64() else {
                    return Ok(None);
                };
                format!("{base}/grids/game/{id}?dimensions=600x900&types=static")
            }
        };
        let Some(list) = self.json(&grids, key).await? else {
            return Ok(None);
        };
        let Some(url) = list["data"][0]["url"]
            .as_str()
            .filter(|u| steamgriddb_image(u) || u.starts_with(&format!("{base}/")))
        else {
            return Ok(None);
        };
        self.image(url).await
    }

    pub async fn fetch(&self, target: &CoverTarget, cache: &CoverCache) -> Result<Fetched, String> {
        if let Some(appid) = target.store_appid() {
            for name in ["library_600x900.jpg", "header.jpg"] {
                if let Some(bytes) = self.image(&format!("{}/{appid}/{name}", self.steam_cdn)).await? {
                    cache.store(&target.key, &bytes).map_err(|e| e.to_string())?;
                    return Ok(Fetched::Stored);
                }
            }
        }
        if let Some(bytes) = self.steamgriddb(target).await? {
            cache.store(&target.key, &bytes).map_err(|e| e.to_string())?;
            return Ok(Fetched::Stored);
        }
        cache.remember_miss(&target.key).map_err(|e| e.to_string())?;
        Ok(Fetched::Missing)
    }

    pub fn can_fetch(&self, target: &CoverTarget) -> bool {
        target.store_appid().is_some() || self.steamgriddb.is_some()
    }
}

/// Sans `Content-Length`, un serveur pourrait envoyer sans fin : la limite vaut pendant la lecture.
async fn read_limited(mut response: reqwest::Response, limit: u64) -> Result<Option<Vec<u8>>, String> {
    if response.content_length().is_some_and(|n| n > limit) {
        return Ok(None);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if (body.len() + chunk.len()) as u64 > limit {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

fn steamgriddb_image(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|host| host == "steamgriddb.com" || host.ends_with(".steamgriddb.com"))
    })
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cover {
    File(PathBuf),
    Download,
    None,
}

/// Aucun appel réseau ici : seulement le disque.
pub fn resolve(target: &CoverTarget, art: &LauncherArt, cache: &CoverCache, fetcher: Option<&CoverFetcher>) -> Cover {
    if let Some(local) = find_local(target, art).or_else(|| cache.get(&target.key)) {
        return Cover::File(local);
    }
    match fetcher {
        Some(fetcher) if fetcher.can_fetch(target) && !cache.missed_recently(&target.key) => Cover::Download,
        _ => Cover::None,
    }
}

pub async fn ensure(
    target: &CoverTarget,
    art: &LauncherArt,
    cache: &CoverCache,
    fetcher: &CoverFetcher,
) -> Result<Option<PathBuf>, String> {
    match resolve(target, art, cache, Some(fetcher)) {
        Cover::File(path) => Ok(Some(path)),
        Cover::None => Ok(None),
        Cover::Download => match fetcher.fetch(target, cache).await? {
            Fetched::Stored => Ok(cache.get(&target.key)),
            Fetched::Missing => Ok(None),
        },
    }
}
