use std::collections::{BTreeSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};

use savesync_core::RootToken;
use savesync_core::save_location::GENERIC_DIRS;

use super::super::glob::escape;
use super::super::{GENERIC_FOLDERS, OTHER_PROGRAMS};
use super::{Place, packed};

const MAX_DEPTH: usize = 2;
const MAX_FOLDERS: usize = 100;
const MAX_NAMES: usize = 2000;
const MAX_TEXT: u64 = 256 << 10;
const MAX_CANDIDATES: usize = 8;
const MAX_NAME_CHARS: usize = 100;
/// L'exemple de Steam, que beaucoup de jeux gardent.
const SPACEWAR: u32 = 480;

const NOT_ONE_GAME: [&str; 30] = [
    "unity",
    "unity3d",
    "unrealengine",
    "epic",
    "epic games",
    "epicgameslauncher",
    "gog.com",
    "godot",
    "app_userdata",
    "renpy",
    "google",
    "mozilla",
    "apple",
    "adobe",
    "nvidia",
    "nvidia corporation",
    "amd",
    "intel",
    "temp",
    "tmp",
    "cache",
    "packages",
    "connecteddevicesplatform",
    "publishers",
    "unnamed",
    "[unnamed project]",
    "my project",
    "new unity project",
    "new project",
    "game project",
];

#[derive(Debug, Default)]
pub(super) struct Clues {
    pub steam_app: Option<u32>,
    pub places: Vec<Place>,
    pub notes: Vec<String>,
}

/// Un nom lu dans un fichier du jeu devient un dossier : jamais un chemin, ni un nom commun à d'autres programmes.
pub(super) fn reliable(name: &str) -> Option<String> {
    let name = name.trim();
    let lower = name.to_lowercase();
    let generic = GENERIC_FOLDERS
        .iter()
        .chain(&OTHER_PROGRAMS)
        .chain(GENERIC_DIRS)
        .chain(&NOT_ONE_GAME)
        .any(|other| other.eq_ignore_ascii_case(&lower));
    let plain = name.chars().count() > 1
        && name.chars().count() <= MAX_NAME_CHARS
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|', '%'])
        && !name.chars().any(char::is_control);
    (plain && !generic).then(|| name.to_owned())
}

struct Folder {
    path: PathBuf,
    rel: Vec<String>,
    files: Vec<String>,
    dirs: Vec<String>,
}

impl Folder {
    fn has_dir(&self, name: &str) -> bool {
        self.dirs.iter().any(|dir| dir.eq_ignore_ascii_case(name))
    }

    fn has_file(&self, name: &str) -> bool {
        self.files.iter().any(|file| file.eq_ignore_ascii_case(name))
    }

    fn with_extension<'f>(&'f self, extensions: &'f [&str]) -> impl Iterator<Item = &'f str> {
        self.files.iter().map(String::as_str).filter(|file| {
            file.rsplit_once('.')
                .is_some_and(|(_, ext)| extensions.iter().any(|e| e.eq_ignore_ascii_case(ext)))
        })
    }

    fn stems<'f>(&'f self, extensions: &'f [&str]) -> impl Iterator<Item = &'f str> {
        self.with_extension(extensions)
            .filter_map(|file| file.rsplit_once('.').map(|(stem, _)| stem))
    }

    fn base(&self, parts: &[&str]) -> Place {
        let rel = self.rel.iter().map(|part| escape(part));
        Place::new(
            RootToken::Base,
            rel.chain(parts.iter().map(|p| (*p).to_owned())).collect(),
        )
    }
}

fn folders(base: &Path, depth: usize) -> Vec<Folder> {
    let mut queue = VecDeque::from([(base.to_path_buf(), Vec::new())]);
    let mut found = Vec::new();
    while let Some((path, rel)) = queue.pop_front() {
        let mut folder = Folder {
            files: Vec::new(),
            dirs: Vec::new(),
            path,
            rel,
        };
        for entry in std::fs::read_dir(&folder.path)
            .into_iter()
            .flatten()
            .flatten()
            .take(MAX_NAMES)
        {
            let (Ok(kind), Ok(name)) = (entry.file_type(), entry.file_name().into_string()) else {
                continue;
            };
            if kind.is_dir() {
                folder.dirs.push(name);
            } else if kind.is_file() {
                folder.files.push(name);
            }
        }
        folder.files.sort();
        folder.dirs.sort();
        if folder.rel.len() < depth {
            for name in &folder.dirs {
                let rel = folder.rel.iter().chain([name]).cloned().collect();
                queue.push_back((folder.path.join(name), rel));
            }
        }
        found.push(folder);
        if found.len() == MAX_FOLDERS {
            break;
        }
    }
    found
}

/// Le chemin réel, sans lien en route.
fn inside(dir: &Path, parts: &[&str]) -> Option<(PathBuf, std::fs::FileType)> {
    let mut path = dir.to_path_buf();
    let mut kind = None;
    for part in parts {
        if kind.is_some_and(|kind: std::fs::FileType| !kind.is_dir()) {
            return None;
        }
        path.push(part);
        kind = Some(std::fs::symlink_metadata(&path).ok()?.file_type());
    }
    Some((path, kind?))
}

fn file_in(dir: &Path, parts: &[&str]) -> Option<PathBuf> {
    inside(dir, parts)
        .filter(|(_, kind)| kind.is_file())
        .map(|(path, _)| path)
}

fn dir_in(dir: &Path, parts: &[&str]) -> bool {
    inside(dir, parts).is_some_and(|(_, kind)| kind.is_dir())
}

fn text(path: &Path, limit: u64) -> Option<String> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    Some(text.trim_start_matches('\u{feff}').to_owned())
}

const PLATFORMS: [&str; 5] = ["Win64", "Win32", "WinGDK", "Linux", "LinuxNoEditor"];

/// Un moteur reconnu : son nom, celui du jeu, et les dossiers habituels de ses saves.
struct Engine {
    label: String,
    places: Vec<Place>,
}

/// `alone` : le dossier vient d'un raccourci, d'autres jeux peuvent être rangés dans ses sous-dossiers.
pub(super) fn read(base: &Path, alone: bool) -> Clues {
    let mut clues = Clues::default();
    let mut engines: Vec<Engine> = Vec::new();
    let mut ids: BTreeSet<u32> = BTreeSet::new();
    for folder in folders(base, if alone { 0 } else { MAX_DEPTH }) {
        ids.extend(steam_app(&folder.path));
        for found in [
            unity(&folder, &mut clues.notes),
            unreal(&folder, &mut ids),
            godot(&folder, &mut clues.notes),
            game_maker(&folder, &mut clues.notes),
            renpy(&folder),
            rpg_maker(&folder),
        ]
        .into_iter()
        .flatten()
        {
            if !engines.iter().any(|known| known.label == found.label) {
                engines.push(found);
            }
        }
    }
    ids.remove(&SPACEWAR);
    ids.remove(&0);
    match ids.len() {
        0 => {}
        1 => clues.steam_app = ids.pop_first(),
        _ => clues
            .notes
            .push("steam_appid.txt : plusieurs numéros différents, aucun retenu".into()),
    }
    match engines.len() {
        0 => {}
        1 => {
            for engine in engines {
                clues.places.extend(engine.places.into_iter().map(|place| Place {
                    label: engine.label.clone(),
                    ..place
                }));
            }
        }
        _ => clues.notes.push(format!(
            "plusieurs jeux reconnus dans ce dossier, aucun retenu : {}",
            engines.iter().map(|e| e.label.as_str()).collect::<Vec<_>>().join(" ; ")
        )),
    }
    clues
}

fn steam_app(dir: &Path) -> Option<u32> {
    text(&file_in(dir, &["steam_appid.txt"])?, 64)?
        .lines()
        .next()?
        .trim()
        .parse()
        .ok()
}

fn unity(folder: &Folder, notes: &mut Vec<String>) -> Option<Engine> {
    let mut found: Vec<Engine> = Vec::new();
    for dir in folder
        .dirs
        .iter()
        .filter(|dir| dir.to_ascii_lowercase().ends_with("_data"))
        .take(MAX_CANDIDATES)
    {
        let Some(info) = file_in(&folder.path, &[dir, "app.info"]).and_then(|path| text(&path, 1024)) else {
            continue;
        };
        // Unity remplace les caractères que Windows refuse dans un nom de dossier.
        let clean = |line: Option<&str>| {
            reliable(
                &line
                    .unwrap_or_default()
                    .replace([':', '*', '?', '"', '<', '>', '|'], "_"),
            )
        };
        let mut lines = info.lines();
        let (Some(company), Some(product)) = (clean(lines.next()), clean(lines.next())) else {
            notes.push(format!("Unity : nom vide, générique ou refusé dans {dir}/app.info"));
            continue;
        };
        let names = [escape(&company), escape(&product)];
        let linux = std::iter::once("unity3d".to_owned()).chain(names.clone()).collect();
        found.push(Engine {
            label: format!("Unity ({company} / {product})"),
            places: vec![
                Place::new(RootToken::WinLocalAppDataLow, names.to_vec()),
                Place::new(RootToken::XdgConfig, linux),
            ],
        });
    }
    if found.len() > 1 {
        notes.push("Unity : plusieurs jeux dans ce dossier, aucun retenu".into());
        return None;
    }
    found.pop()
}

fn unreal(folder: &Folder, ids: &mut BTreeSet<u32>) -> Option<Engine> {
    let platforms = |project: &Path| -> Vec<&str> {
        PLATFORMS
            .into_iter()
            .filter(|platform| dir_in(project, &["Binaries", platform]))
            .collect()
    };
    let mut project = |dir: &Path, saved: Option<Place>| -> Option<Engine> {
        let found = platforms(dir);
        if found.is_empty() || !dir_in(dir, &["Content"]) {
            return None;
        }
        let name = reliable(dir.file_name()?.to_str()?)?;
        ids.extend(
            found
                .iter()
                .filter_map(|platform| steam_app(&dir.join("Binaries").join(platform))),
        );
        let saves = |before: &[&str]| -> Vec<String> {
            before
                .iter()
                .map(|p| (*p).to_owned())
                .chain([escape(&name), "Saved".into(), "SaveGames".into()])
                .collect()
        };
        let places = [
            Place::new(RootToken::WinLocalAppData, saves(&[])),
            Place::new(RootToken::XdgConfig, saves(&["Epic"])),
        ];
        Some(Engine {
            label: format!("Unreal ({name})"),
            places: places.into_iter().chain(saved).collect(),
        })
    };
    let parent = |path: &Path| path.parent().map(Path::to_path_buf);
    let binaries = parent(&folder.path).filter(|dir| {
        dir.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("Binaries"))
            && folder
                .path
                .file_name()
                .is_some_and(|name| PLATFORMS.iter().any(|platform| name.eq_ignore_ascii_case(platform)))
    });
    if folder.rel.is_empty()
        && let Some(dir) = binaries.as_deref().and_then(parent)
    {
        return project(&dir, None);
    }
    if folder.rel.is_empty() && folder.has_dir("Binaries") && folder.has_dir("Content") {
        return project(&folder.path, Some(folder.base(&["Saved", "SaveGames"])));
    }
    let mut found: Vec<Engine> = folder
        .dirs
        .iter()
        .filter(|dir| folder.has_dir("Engine") || folder.has_file(&format!("{dir}.exe")))
        .filter_map(|dir| {
            project(
                &folder.path.join(dir),
                Some(folder.base(&[&escape(dir), "Saved", "SaveGames"])),
            )
        })
        .collect();
    if found.len() == 1 { found.pop() } else { None }
}

fn godot(folder: &Folder, notes: &mut Vec<String>) -> Option<Engine> {
    let packs: Vec<&str> = folder.with_extension(&["pck"]).take(MAX_CANDIDATES).collect();
    let programs = folder.with_extension(&["exe", "x86_64", "x86"]).take(MAX_CANDIDATES);
    let files = if packs.is_empty() { programs.collect() } else { packs };
    let mut found: Vec<Engine> = Vec::new();
    for file in files {
        let project = match packed::godot(&folder.path.join(file)) {
            None => continue,
            Some(Ok(project)) => project,
            Some(Err(reason)) => {
                notes.push(format!("{file} : {reason}"));
                continue;
            }
        };
        let clean = |name: &str| {
            let name = name.trim().replace([':', '*', '?', '"', '<', '>', '|'], "-");
            reliable(name.trim_end_matches('.'))
        };
        let parts: Option<Vec<String>> = match &project.custom_dir {
            Some(dir) => dir
                .replace('\\', "/")
                .split('/')
                .filter(|part| !part.is_empty())
                .map(|part| clean(part).map(|name| escape(&name)))
                .collect(),
            None => clean(&project.name.replace(['/', '\\'], "-")).map(|name| vec![escape(&name)]),
        };
        let Some(parts) = parts.filter(|parts| !parts.is_empty()) else {
            notes.push(format!("Godot : nom vide, générique ou refusé dans {file}"));
            continue;
        };
        let under = |engine: &str| -> Vec<String> {
            if project.custom_dir.is_some() {
                return parts.clone();
            }
            [engine, "app_userdata"]
                .map(str::to_owned)
                .into_iter()
                .chain(parts.iter().cloned())
                .collect()
        };
        let engine = Engine {
            label: format!("Godot ({})", project.name),
            places: vec![
                Place::new(RootToken::WinAppData, under("Godot")),
                Place::new(RootToken::XdgData, under("godot")),
            ],
        };
        if !found.iter().any(|known| known.label == engine.label) {
            found.push(engine);
        }
    }
    if found.len() == 1 { found.pop() } else { None }
}

fn game_maker(folder: &Folder, notes: &mut Vec<String>) -> Option<Engine> {
    let path = [&["data.win"][..], &["game.unx"], &["assets", "game.unx"]]
        .into_iter()
        .find_map(|parts| file_in(&folder.path, parts))?;
    let names: Vec<String> = packed::game_maker(&path)?
        .iter()
        .filter_map(|name| reliable(name))
        .collect();
    if names.is_empty() {
        notes.push("GameMaker : nom vide, générique ou refusé".into());
        return None;
    }
    Some(Engine {
        label: format!("GameMaker ({})", names.join(", ")),
        places: names
            .iter()
            .flat_map(|name| {
                [RootToken::WinLocalAppData, RootToken::XdgConfig].map(|root| Place::new(root, vec![escape(name)]))
            })
            .collect(),
    })
}

fn renpy(folder: &Folder) -> Option<Engine> {
    if !(folder.has_dir("renpy") && folder.has_dir("game")) {
        return None;
    }
    let mut scripts = folder.stems(&["py"]);
    let script = scripts.next().filter(|_| scripts.next().is_none());
    if script.is_none() && !folder.has_dir("lib") {
        return None;
    }
    let mut places = vec![folder.base(&["game", "saves"])];
    let written = file_in(&folder.path, &["game", "options.rpy"])
        .and_then(|path| text(&path, MAX_TEXT))
        .and_then(|options| renpy_save_directory(&options));
    // Sans les options (souvent compilées), le modèle de Ren'Py : le nom du jeu suivi d'un numéro.
    let name = match written {
        Some(name) => reliable(&name).map(|name| escape(&name)),
        None => script.and_then(reliable).map(|stem| format!("{}-*", escape(&stem))),
    };
    places.extend(name.map(|name| Place::new(RootToken::WinAppData, vec!["RenPy".into(), name]).single()));
    Some(Engine {
        label: "Ren'Py".into(),
        places,
    })
}

fn renpy_save_directory(options: &str) -> Option<String> {
    options.lines().find_map(|line| {
        let value = line
            .trim()
            .trim_start_matches("define ")
            .trim_start()
            .strip_prefix("config.save_directory")?
            .trim_start()
            .strip_prefix('=')?
            .trim();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        value[1..].split_once(quote).map(|(name, _)| name.to_owned())
    })
}

fn rpg_maker(folder: &Folder) -> Option<Engine> {
    let script = |parts: &[&str]| file_in(&folder.path, parts).is_some();
    let archive = |archive: &str, data: &str| folder.has_file(archive) || script(&["Data", data]);
    let (version, place) = if script(&["www", "js", "rpg_core.js"]) {
        ("MV", folder.base(&["www", "save"]))
    } else if script(&["js", "rpg_core.js"]) {
        ("MV", folder.base(&["save"]))
    } else if script(&["js", "rmmz_core.js"]) {
        ("MZ", folder.base(&["save"]))
    } else if archive("Game.rgss3a", "System.rvdata2") {
        ("VX Ace", folder.base(&["Save*.rvdata2"]))
    } else if archive("Game.rgss2a", "System.rvdata") {
        ("VX", folder.base(&["Save*.rvdata"]))
    } else if archive("Game.rgssad", "System.rxdata") {
        ("XP", folder.base(&["Save*.rxdata"]))
    } else if folder.has_file("RPG_RT.ldb") {
        ("2000/2003", folder.base(&["Save*.lsd"]))
    } else {
        return None;
    };
    Some(Engine {
        label: format!("RPG Maker {version}"),
        places: vec![place],
    })
}
