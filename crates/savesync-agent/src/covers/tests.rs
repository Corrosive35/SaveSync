use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::detect::launchers::LutrisDirs;

const JPEG: &[u8] = b"\xff\xd8\xff\xe0jaquette";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";

fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn steam(root: &Path, appid: u32) -> CoverTarget {
    CoverTarget::from_key(&GameKey::steam(appid).unwrap(), "Celeste", &[root.to_path_buf()])
}

#[test]
fn formats_are_read_from_the_content() {
    assert_eq!(image_mime(JPEG), Some("image/jpeg"));
    assert_eq!(image_mime(PNG), Some("image/png"));
    assert_eq!(image_mime(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
    assert_eq!(image_mime(b"<html>"), None);
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("page.jpg"), b"<html>pas une image</html>");
    assert!(read_image(&dir.path().join("page.jpg")).is_none());
    write(&dir.path().join("vraie.png"), PNG);
    assert_eq!(read_image(&dir.path().join("vraie.png")).unwrap().1, "image/png");
}

#[test]
fn steam_images_on_the_device() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Steam");
    let cache = root.join("appcache/librarycache");
    let art = LauncherArt::default();
    assert_eq!(find_local(&steam(&root, 504_230), &art), None);

    write(&cache.join("504230_header.jpg"), JPEG);
    assert_eq!(
        find_local(&steam(&root, 504_230), &art),
        Some(cache.join("504230_header.jpg"))
    );
    write(&cache.join("504230/4f3c2a/library_600x900.jpg"), JPEG);
    assert_eq!(
        find_local(&steam(&root, 504_230), &art),
        Some(cache.join("504230/4f3c2a/library_600x900.jpg")),
        "la jaquette passe avant la bannière"
    );
    write(&cache.join("504230/library_600x900.jpg"), JPEG);
    assert_eq!(
        find_local(&steam(&root, 504_230), &art),
        Some(cache.join("504230/library_600x900.jpg"))
    );
    write(&cache.join("504230_library_600x900.jpg"), b"abime");
    assert_eq!(
        find_local(&steam(&root, 504_230), &art),
        Some(cache.join("504230/library_600x900.jpg")),
        "un fichier qui n'est pas une image est ignoré"
    );

    let grid = root.join("userdata/12345/config/grid/504230p.png");
    write(&grid, PNG);
    assert_eq!(
        find_local(&steam(&root, 504_230), &art),
        Some(grid),
        "le choix de l'utilisateur d'abord"
    );
}

#[test]
fn non_steam_shortcuts_use_their_custom_image_and_never_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Steam");
    let appid = 3_000_000_001;
    let target = CoverTarget {
        key: GameKey::non_steam_from_name("Mon jeu"),
        name: "Mon jeu".into(),
        steam_appid: Some(appid),
        steam_roots: vec![root.clone()],
    };
    write(
        &root.join(format!("appcache/librarycache/{appid}_library_600x900.jpg")),
        JPEG,
    );
    assert_eq!(find_local(&target, &LauncherArt::default()), None);
    let grid = root.join(format!("userdata/12345/config/grid/{appid}p.jpg"));
    write(&grid, JPEG);
    assert_eq!(find_local(&target, &LauncherArt::default()), Some(grid));

    let fetcher = CoverFetcher::new(None).unwrap();
    assert!(!fetcher.can_fetch(&target), "pas de magasin pour un raccourci");
    assert!(fetcher.can_fetch(&steam(&root, 504_230)));
    assert!(CoverFetcher::new(Some("cle".into())).unwrap().can_fetch(&target));
    assert!(!CoverFetcher::new(Some("  ".into())).unwrap().can_fetch(&target));
}

#[test]
fn heroic_and_lutris_images() {
    let dir = tempfile::tempdir().unwrap();
    let heroic = dir.path().join("heroic");
    let square = "https://cdn1.epicgames.com/item/hades/square.jpg";
    write(
        &heroic.join("store_cache/legendary_library.json"),
        serde_json::json!({ "library": [{ "app_name": "Min", "title": "Hades", "art_square": square }] })
            .to_string()
            .as_bytes(),
    );
    write(
        &heroic
            .join("images-cache")
            .join(Sha256::digest(square.as_bytes()).to_hex()),
        JPEG,
    );
    let local = dir.path().join("mes images/jeu.png");
    write(&local, PNG);
    write(
        &heroic.join("sideload_apps/library.json"),
        serde_json::json!({ "games": [{ "app_name": "x1", "title": "Mon Jeu", "art_cover": format!("file://{}", local.display()) }] })
            .to_string()
            .as_bytes(),
    );

    let lutris = LutrisDirs {
        data: dir.path().join("lutris"),
        configs: Vec::new(),
    };
    fs::create_dir_all(&lutris.data).unwrap();
    let db = rusqlite::Connection::open(lutris.data.join("pga.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE games (id INTEGER PRIMARY KEY, name TEXT, slug TEXT, runner TEXT, directory TEXT, \
         configpath TEXT, installed INTEGER, service TEXT, service_id TEXT);
         INSERT INTO games (name, slug, runner, installed) VALUES ('Celeste', 'celeste', 'linux', 1);
         INSERT INTO games (name, slug, runner, installed) VALUES ('Danger', '../x', 'linux', 1);",
    )
    .unwrap();
    drop(db);
    let lutris_cache = dir.path().join("cache/lutris");
    write(&lutris_cache.join("coverart/celeste.jpg"), JPEG);

    let roots = LauncherRoots {
        heroic: vec![heroic.clone()],
        lutris: vec![lutris],
        ..LauncherRoots::default()
    };
    let art = LauncherArt::from_roots(&roots, Some(&lutris_cache));
    let epic = CoverTarget::from_key(&"epic:Min".parse().unwrap(), "Hades", &[]);
    assert_eq!(
        art.find(&epic),
        Some(
            heroic
                .join("images-cache")
                .join(Sha256::digest(square.as_bytes()).to_hex())
        )
    );
    let sideload = CoverTarget::from_key(&GameKey::non_steam_from_name("Mon Jeu"), "Mon Jeu", &[]);
    assert_eq!(art.find(&sideload), Some(local));
    let celeste = CoverTarget::from_key(&GameKey::non_steam_from_name("Celeste"), "Celeste", &[]);
    assert_eq!(art.find(&celeste), Some(lutris_cache.join("coverart/celeste.jpg")));
    let by_name = CoverTarget::from_key(&"gog:1207658924".parse().unwrap(), "Celeste", &[]);
    assert!(art.find(&by_name).is_some(), "un autre identifiant, même nom");
    assert_eq!(
        art.find(&CoverTarget::from_key(
            &GameKey::non_steam_from_name("Danger"),
            "Danger",
            &[]
        )),
        None
    );
}

#[test]
fn the_cache_is_bounded_and_remembers_misses() {
    let dir = tempfile::tempdir().unwrap();
    let cache = CoverCache::new(dir.path().join("covers")).with_limits(3, 1 << 20);
    let keys: Vec<GameKey> = (1..=4).map(|n| GameKey::steam(n).unwrap()).collect();
    assert!(cache.store(&keys[0], b"<html>").is_err());
    for (n, key) in keys.iter().enumerate() {
        let path = cache.store(key, PNG).unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(1000 - n as u64 * 10))
            .unwrap();
    }
    cache.store(&keys[3], JPEG).unwrap();
    assert_eq!(cache.get(&keys[0]), None, "le plus ancien part");
    assert!(cache.get(&keys[1]).is_some() && cache.get(&keys[3]).is_some());
    assert_eq!(fs::read_dir(cache.dir()).unwrap().count(), 3);

    let missing = GameKey::steam(99).unwrap();
    assert!(!cache.missed_recently(&missing));
    cache.remember_miss(&missing).unwrap();
    assert!(cache.missed_recently(&missing));
    let fetcher = CoverFetcher::new(None).unwrap();
    let target = CoverTarget::from_key(&missing, "Absent", &[]);
    assert_eq!(
        resolve(&target, &LauncherArt::default(), &cache, Some(&fetcher)),
        Cover::None
    );
    cache.forget_misses();
    assert_eq!(
        resolve(&target, &LauncherArt::default(), &cache, Some(&fetcher)),
        Cover::Download
    );
    assert_eq!(resolve(&target, &LauncherArt::default(), &cache, None), Cover::None);
}

type Routes = Arc<std::sync::Mutex<Vec<(String, &'static str, Vec<u8>)>>>;

const ENDLESS: &str = "endless";

struct FakeWeb {
    base: String,
    hits: Arc<AtomicUsize>,
    paths: Arc<std::sync::Mutex<Vec<String>>>,
    routes: Routes,
}

impl FakeWeb {
    fn route(&self, path: &str, kind: &'static str, body: Vec<u8>) {
        self.routes.lock().unwrap().push((path.to_owned(), kind, body));
    }
}

async fn fake_web() -> FakeWeb {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let paths = Arc::new(std::sync::Mutex::new(Vec::new()));
    let routes: Routes = Arc::default();
    let (counter, seen, table) = (Arc::clone(&hits), Arc::clone(&paths), Arc::clone(&routes));
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") && socket.read(&mut byte).await.unwrap_or(0) == 1 {
                head.push(byte[0]);
            }
            let text = String::from_utf8_lossy(&head).into_owned();
            let path = text.split_whitespace().nth(1).unwrap_or_default().to_owned();
            counter.fetch_add(1, Ordering::SeqCst);
            seen.lock().unwrap().push(path.clone());
            let found = table.lock().unwrap().iter().find(|(p, _, _)| path == *p).cloned();
            if found.as_ref().is_some_and(|(_, kind, _)| *kind == ENDLESS) {
                let head = "HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(head.as_bytes()).await;
                let mut chunk = JPEG.to_vec();
                chunk.resize(64 << 10, 0);
                while socket.write_all(&chunk).await.is_ok() {}
                continue;
            }
            let (status, kind, body) = match found {
                Some((_, kind, body)) => ("200 OK", kind, body),
                None => ("404 Not Found", "text/plain", b"absent".to_vec()),
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.write_all(&body).await;
        }
    });
    FakeWeb {
        base,
        hits,
        paths,
        routes,
    }
}

#[tokio::test]
async fn downloads_only_what_is_missing_here() {
    let web = fake_web().await;
    web.route("/cdn/504230/header.jpg", "image/jpeg", JPEG.to_vec());
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Steam");
    let cache = CoverCache::new(dir.path().join("covers"));
    let fetcher = CoverFetcher::new(None)
        .unwrap()
        .with_endpoints(&format!("{}/cdn", web.base), None);
    let art = LauncherArt::default();

    write(&root.join("appcache/librarycache/620_library_600x900.jpg"), JPEG);
    let local = ensure(&steam(&root, 620), &art, &cache, &fetcher).await.unwrap();
    assert_eq!(local, Some(root.join("appcache/librarycache/620_library_600x900.jpg")));
    assert_eq!(
        web.hits.load(Ordering::SeqCst),
        0,
        "aucune requête si l'image est sur l'appareil"
    );

    let downloaded = ensure(&steam(&root, 504_230), &art, &cache, &fetcher)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fs::read(&downloaded).unwrap(), JPEG);
    assert_eq!(
        *web.paths.lock().unwrap(),
        ["/cdn/504230/library_600x900.jpg", "/cdn/504230/header.jpg"]
    );
    assert_eq!(
        ensure(&steam(&root, 504_230), &art, &cache, &fetcher).await.unwrap(),
        Some(downloaded)
    );
    assert_eq!(web.hits.load(Ordering::SeqCst), 2, "déjà en cache");

    assert_eq!(ensure(&steam(&root, 70), &art, &cache, &fetcher).await.unwrap(), None);
    assert_eq!(web.hits.load(Ordering::SeqCst), 4);
    assert_eq!(ensure(&steam(&root, 70), &art, &cache, &fetcher).await.unwrap(), None);
    assert_eq!(web.hits.load(Ordering::SeqCst), 4, "absence retenue");
}

#[tokio::test]
async fn steamgriddb_only_with_a_key() {
    let web = fake_web().await;
    let search = serde_json::json!({ "success": true, "data": [{ "id": 4242, "name": "Mon Jeu" }] });
    web.route(
        "/sgdb/search/autocomplete/Mon%20Jeu",
        "application/json",
        search.to_string().into_bytes(),
    );
    let grids = serde_json::json!({ "success": true, "data": [{ "url": format!("{}/sgdb/img/grid.png", web.base) }] });
    web.route(
        "/sgdb/grids/game/4242?dimensions=600x900&types=static",
        "application/json",
        grids.to_string().into_bytes(),
    );
    web.route("/sgdb/img/grid.png", "image/png", PNG.to_vec());
    let target = CoverTarget::from_key(&GameKey::non_steam_from_name("Mon Jeu"), "Mon Jeu", &[]);
    let dir = tempfile::tempdir().unwrap();
    let cache = CoverCache::new(dir.path().join("covers"));
    let art = LauncherArt::default();

    let without = CoverFetcher::new(None)
        .unwrap()
        .with_endpoints(&format!("{}/cdn", web.base), None);
    assert_eq!(ensure(&target, &art, &cache, &without).await.unwrap(), None);
    assert_eq!(web.hits.load(Ordering::SeqCst), 0, "sans clé, rien");

    let secret = CoverFetcher::new(Some("cle-secrete-0123".into())).unwrap();
    assert!(!format!("{secret:?}").contains("cle-secrete"), "{secret:?}");
    let with = CoverFetcher::new(Some("cle".into()))
        .unwrap()
        .with_endpoints(&format!("{}/cdn", web.base), Some(&format!("{}/sgdb", web.base)));
    let found = ensure(&target, &art, &cache, &with).await.unwrap().unwrap();
    assert_eq!(fs::read(found).unwrap(), PNG);
    assert_eq!(web.hits.load(Ordering::SeqCst), 3, "recherche, liste, image");
}

#[tokio::test]
async fn an_endless_answer_is_cut_at_the_size_limit() {
    let web = fake_web().await;
    web.route("/cdn/504230/library_600x900.jpg", ENDLESS, Vec::new());
    web.route("/cdn/504230/header.jpg", "image/jpeg", JPEG.to_vec());
    let dir = tempfile::tempdir().unwrap();
    let cache = CoverCache::new(dir.path().join("covers"));
    let fetcher = CoverFetcher::new(None)
        .unwrap()
        .with_endpoints(&format!("{}/cdn", web.base), None);
    let started = std::time::Instant::now();
    let found = ensure(&steam(dir.path(), 504_230), &LauncherArt::default(), &cache, &fetcher)
        .await
        .unwrap()
        .unwrap();
    assert!(started.elapsed() < Duration::from_secs(15), "{:?}", started.elapsed());
    assert_eq!(
        fs::read(found).unwrap(),
        JPEG,
        "image trop grande écartée, bannière prise"
    );
}

#[tokio::test]
async fn steamgriddb_images_come_only_from_steamgriddb() {
    let web = fake_web().await;
    let search = serde_json::json!({ "success": true, "data": [{ "id": 7, "name": "Jeu" }] });
    web.route(
        "/sgdb/search/autocomplete/Jeu",
        "application/json",
        search.to_string().into_bytes(),
    );
    let grids = serde_json::json!({ "success": true, "data": [{ "url": format!("{}/ailleurs.png", web.base.replace("http://", "https://")) }] });
    web.route(
        "/sgdb/grids/game/7?dimensions=600x900&types=static",
        "application/json",
        grids.to_string().into_bytes(),
    );
    let target = CoverTarget::from_key(&GameKey::non_steam_from_name("Jeu"), "Jeu", &[]);
    let dir = tempfile::tempdir().unwrap();
    let cache = CoverCache::new(dir.path().join("covers"));
    let fetcher = CoverFetcher::new(Some("cle".into()))
        .unwrap()
        .with_endpoints(&format!("{}/cdn", web.base), Some(&format!("{}/sgdb", web.base)));
    assert_eq!(
        ensure(&target, &LauncherArt::default(), &cache, &fetcher)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        web.hits.load(Ordering::SeqCst),
        2,
        "recherche et liste, aucune image ailleurs"
    );
    assert!(steamgriddb_image("https://cdn2.steamgriddb.com/grid/x.png"));
    assert!(!steamgriddb_image("http://cdn2.steamgriddb.com/grid/x.png"));
    assert!(!steamgriddb_image("https://steamgriddb.com.exemple.fr/x.png"));
    assert!(!steamgriddb_image("https://exemple.fr/steamgriddb.com/x.png"));
}
