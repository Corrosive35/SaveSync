use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};

use super::host::{LinuxDirs, WindowsDirs};
use super::paths::PROTON_USER_DIR;
use super::vdf::{self, Table, Value};

pub(crate) fn write_files(base: &Path, files: &[(&str, &[u8])]) {
    for (rel, content) in files {
        let path = base.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("dossier");
        fs::write(&path, content).expect("écriture");
    }
}

/// Steam en a toujours un : sans lui, les règles Steam Cloud sont inconnues et le scan incomplet.
pub(crate) const EMPTY_APPINFO: [u8; 24] = [
    0x29, 0x44, 0x56, 0x07, 1, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

pub(crate) struct SteamTree {
    pub root: PathBuf,
    pub home: PathBuf,
    shortcuts: RefCell<Vec<(u32, Table)>>,
    libraries: RefCell<Vec<PathBuf>>,
    users: RefCell<Vec<(u32, String, bool)>>,
}

impl SteamTree {
    pub fn linux(tmp: &Path) -> Self {
        let home = tmp.join("home/deck");
        Self::at(&home.join(".local/share/Steam"), &home)
    }

    pub fn windows(tmp: &Path) -> Self {
        let drive = tmp.join("C");
        Self::at(&drive.join("Program Files (x86)/Steam"), &drive.join("Users/Ana"))
    }

    pub fn at(root: &Path, home: &Path) -> Self {
        fs::create_dir_all(root.join("steamapps")).expect("steamapps");
        write_files(root, &[("appcache/appinfo.vdf", &EMPTY_APPINFO)]);
        fs::create_dir_all(home).expect("home");
        Self {
            root: root.to_path_buf(),
            home: home.to_path_buf(),
            shortcuts: RefCell::default(),
            libraries: RefCell::default(),
            users: RefCell::default(),
        }
    }

    pub fn linux_dirs(&self) -> LinuxDirs {
        LinuxDirs::under_home(&self.home, "deck")
    }

    pub fn windows_dirs(&self) -> WindowsDirs {
        let drive = self.home.parent().and_then(Path::parent).expect("C:");
        WindowsDirs::under_profile(&self.home, drive, "Ana")
    }

    pub fn game(&self, appid: u32, name: &str, library: Option<&Path>) -> PathBuf {
        let apps = library.unwrap_or(&self.root).join("steamapps");
        let state = vdf::table([(
            "AppState",
            Value::Table(vdf::table([
                ("appid", Value::Str(appid.to_string())),
                ("name", Value::Str(name.into())),
                ("installdir", Value::Str(name.into())),
                ("StateFlags", Value::Str("4".into())),
            ])),
        )]);
        fs::create_dir_all(&apps).expect("steamapps");
        fs::write(apps.join(format!("appmanifest_{appid}.acf")), vdf::write_text(&state)).expect("acf");
        let dir = apps.join("common").join(name);
        fs::create_dir_all(&dir).expect("common");
        dir
    }

    pub fn tool_manifest(&self, name: &str, library: Option<&Path>) {
        let dir = library.unwrap_or(&self.root).join("steamapps/common").join(name);
        write_files(&dir, &[("toolmanifest.vdf", b"\"manifest\"\n{\n}\n")]);
    }

    pub fn prefix(&self, appid: u32, files: &[(&str, &[u8])]) -> PathBuf {
        self.prefix_in(&self.root, appid, files)
    }

    pub fn prefix_in(&self, library: &Path, appid: u32, files: &[(&str, &[u8])]) -> PathBuf {
        let folder = library.join("steamapps/compatdata").join(appid.to_string());
        write_files(
            &folder,
            &[
                ("version", b"9.0"),
                ("pfx/system.reg", b"sys"),
                ("pfx/user.reg", b"usr"),
            ],
        );
        fs::create_dir_all(folder.join(PROTON_USER_DIR)).expect("steamuser");
        write_files(&folder, files);
        folder
    }

    pub fn shortcut(&self, account: u32, appid: u32, name: &str, exe: &str) {
        let entry = vdf::table([
            ("appid", Value::Int(appid as i32)),
            ("AppName", Value::Str(name.into())),
            ("Exe", Value::Str(format!("\"{exe}\""))),
            ("StartDir", Value::Str(String::new())),
            ("LaunchOptions", Value::Str(String::new())),
            ("LastPlayTime", Value::Int(0)),
            ("tags", Value::Table(Table::default())),
        ]);
        self.push_shortcut(account, entry);
    }

    pub fn legacy_shortcut(&self, account: u32, name: &str, exe: &str) {
        let entry = vdf::table([("appname", Value::Str(name.into())), ("exe", Value::Str(exe.into()))]);
        self.push_shortcut(account, entry);
    }

    fn push_shortcut(&self, account: u32, entry: Table) {
        let mut all = self.shortcuts.borrow_mut();
        all.push((account, entry));
        let mine: Vec<(String, Value)> = all
            .iter()
            .filter(|(a, _)| *a == account)
            .enumerate()
            .map(|(i, (_, entry))| (i.to_string(), Value::Table(entry.clone())))
            .collect();
        let file = vdf::table([("shortcuts", Value::Table(Table(mine)))]);
        let path = self.root.join(format!("userdata/{account}/config/shortcuts.vdf"));
        fs::create_dir_all(path.parent().expect("parent")).expect("config");
        fs::write(path, vdf::write_binary(&file)).expect("shortcuts.vdf");
    }

    pub fn cloud(&self, account: u32, appid: u32) {
        let cache = format!(
            "\"{appid}\"\n{{\n\t\"ChangeNumber\"\t\t\"3\"\n\t\"save.dat\"\n\t{{\n\t\t\"root\"\t\t\"0\"\n\t}}\n}}\n"
        );
        write_files(
            &self.root,
            &[(&format!("userdata/{account}/{appid}/remotecache.vdf"), cache.as_bytes())],
        );
    }

    /// `sharedconfig.vdf` du compte : réglage Steam Cloud global, puis jeu par jeu (`true` = actif).
    pub fn cloud_switches(&self, account: u32, global_on: bool, apps: &[(u32, bool)]) {
        let flag = |on: bool| if on { "1" } else { "0" };
        let mut config = String::from("\"UserRoamingConfigStore\"\n{\n\"Software\"\n{\n\"Valve\"\n{\n\"Steam\"\n{\n");
        config.push_str(&format!("\"cloudenabled\" \"{}\"\n\"apps\"\n{{\n", flag(global_on)));
        for (appid, on) in apps {
            config.push_str(&format!("\"{appid}\"\n{{\n\"CloudEnabled\" \"{}\"\n}}\n", flag(*on)));
        }
        config.push_str("}\n}\n}\n}\n}\n");
        write_files(
            &self.root,
            &[(
                &format!("userdata/{account}/7/remote/sharedconfig.vdf"),
                config.as_bytes(),
            )],
        );
    }

    pub fn remote_file(&self, account: u32, appid: u32, rel: &str, content: &[u8]) {
        write_files(
            &self.root,
            &[(&format!("userdata/{account}/{appid}/remote/{rel}"), content)],
        );
    }

    pub fn library(&self, path: &Path) {
        let mut libraries = self.libraries.borrow_mut();
        libraries.push(path.to_path_buf());
        let mut entries = vec![(
            "0".to_owned(),
            Value::Table(vdf::table([(
                "path",
                Value::Str(self.root.to_string_lossy().into_owned()),
            )])),
        )];
        for (i, library) in libraries.iter().enumerate() {
            entries.push((
                (i + 1).to_string(),
                Value::Table(vdf::table([
                    ("path", Value::Str(library.to_string_lossy().into_owned())),
                    ("label", Value::Str(String::new())),
                ])),
            ));
        }
        let file = vdf::table([("libraryfolders", Value::Table(Table(entries)))]);
        fs::write(self.root.join("steamapps/libraryfolders.vdf"), vdf::write_text(&file)).expect("libraryfolders");
    }

    pub fn login_user(&self, account: u32, persona: &str, most_recent: bool) {
        let mut users = self.users.borrow_mut();
        users.push((account, persona.into(), most_recent));
        let entries: Vec<(String, Value)> = users
            .iter()
            .map(|(id, persona, recent)| {
                (
                    (super::steam::STEAM_ID64_BASE + u64::from(*id)).to_string(),
                    Value::Table(vdf::table([
                        ("AccountName", Value::Str(format!("compte{id}"))),
                        ("PersonaName", Value::Str(persona.clone())),
                        ("MostRecent", Value::Str(if *recent { "1" } else { "0" }.into())),
                    ])),
                )
            })
            .collect();
        let file = vdf::table([("users", Value::Table(Table(entries)))]);
        write_files(
            &self.root,
            &[("config/loginusers.vdf", vdf::write_text(&file).as_bytes())],
        );
        fs::create_dir_all(self.root.join(format!("userdata/{account}"))).expect("userdata");
    }
}
