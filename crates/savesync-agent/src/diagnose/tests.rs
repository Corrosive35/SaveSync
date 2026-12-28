use super::*;
use crate::detect::fixtures::{SteamTree, write_files};
use crate::detect::manifest::tests::mini;

#[test]
fn the_diagnostic_names_what_it_found_without_any_content() {
    let tmp = tempfile::tempdir().unwrap();
    let state = LocalState::open(&tmp.path().join("data")).unwrap();
    let deck = SteamTree::linux(&tmp.path().join("deck"));
    deck.login_user(12_345, "Ana", true);
    let install = deck.game(504_230, "Celeste", None);
    write_files(&install, &[("Saves/0.celeste", b"contenu secret de la partie")]);
    write_files(
        &deck.home,
        &[(".local/share/Celeste/Saves/0.celeste", b"contenu secret de la partie")],
    );
    fs::write(
        state.dir().join(launch::LOG_FILE),
        "ligne ancienne\nlancement de Celeste\n",
    )
    .unwrap();
    let manifest = mini();
    let mut options = ScanOptions::new(Host::Linux(deck.linux_dirs()));
    options.manifest = Some(&manifest);
    options.steam_roots = Some(vec![deck.root.clone()]);
    let context = Context {
        app_version: "0.3.0-test".into(),
        server_version: None,
        server_games: Vec::new(),
        game: Some("steam:504230".parse().unwrap()),
    };
    let text = diagnose(options, &state, &context);
    assert!(text.contains("Application : 0.3.0-test"), "{text}");
    assert!(text.contains("« Celeste » (steam:504230)"), "{text}");
    assert!(text.contains("appinfo.vdf"), "{text}");
    assert!(
        text.contains("fichier : <xdgData>/Celeste/Saves/0.celeste (sauvegarde"),
        "{text}"
    );
    assert!(text.contains("lancement de Celeste"), "{text}");
    assert!(!text.contains("contenu secret"), "jamais le contenu d'un fichier");
    assert!(
        !text.contains(&*deck.home.to_string_lossy()),
        "dossier personnel remplacé par ~"
    );
    assert!(text.contains("Dossier personnel : ~"), "{text}");
    assert!(state.presences().unwrap().is_empty(), "rien n'est écrit");
    assert!(!state.dir().join(detect::SCAN_LOG_FILE).exists());

    let path = export(&tmp.path().join("Documents"), &text).unwrap();
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("savesync-diagnostic-") && name.ends_with(".txt"),
        "{name}"
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
}

#[test]
fn the_diagnostic_tells_which_clue_was_used_or_why_none() {
    let tmp = tempfile::tempdir().unwrap();
    let state = LocalState::open(&tmp.path().join("data")).unwrap();
    let deck = SteamTree::linux(&tmp.path().join("deck"));
    for (index, name) in ["Trouve", "Vide", "Muet"].into_iter().enumerate() {
        let dir = deck.home.join("Games").join(name);
        write_files(&dir, &[("jeu.x86_64", b"x")]);
        if name != "Muet" {
            write_files(&dir, &[("jeu_Data/app.info", format!("Studio\n{name}").as_bytes())]);
        }
        let appid = 3_000_000_000 + u32::try_from(index).unwrap();
        deck.shortcut(12_345, appid, name, &dir.join("jeu.x86_64").to_string_lossy());
    }
    write_files(&deck.home, &[(".config/unity3d/Studio/Trouve/a.sav", b"x")]);
    let manifest = mini();
    let mut options = ScanOptions::new(Host::Linux(deck.linux_dirs()));
    options.manifest = Some(&manifest);
    options.steam_roots = Some(vec![deck.root.clone()]);
    let context = Context {
        app_version: "0.3.0-test".into(),
        server_version: None,
        server_games: Vec::new(),
        game: None,
    };
    let text = diagnose(options, &state, &context);
    for line in [
        "indice : Unity (Studio / Trouve) : <xdgConfig>/unity3d/Studio/Trouve : utilisé, 1 fichier(s)",
        "indice : Unity (Studio / Vide) : <xdgConfig>/unity3d/Studio/Vide : aucun fichier à cet emplacement",
        "indice : aucun moteur de jeu reconnu",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}

#[test]
fn only_the_last_lines_of_the_logs_are_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("scan.log");
    fs::write(tmp.path().join("scan.log.1"), "a\nb\n").unwrap();
    let recent: String = (0..300).map(|i| format!("{i}\n")).collect();
    fs::write(&log, recent).unwrap();
    let lines = last_lines(&log, 200);
    assert_eq!(lines.len(), 200);
    assert_eq!(lines.first().map(String::as_str), Some("100"));
    assert_eq!(last_lines(&tmp.path().join("absent.log"), 200), Vec::<String>::new());
}

#[test]
fn the_home_folder_is_hidden_whatever_its_case_and_separators_on_windows() {
    let home = Path::new(r"C:\Users\Ana");
    let text = r"C:\Users\Ana\AppData ; c:/users/ana/Saved Games ; C:\USERS\ANA ; C:\Users\Anabelle ; D:\Jeux";
    assert_eq!(
        hide_home(text, home, true),
        r"~\AppData ; ~/Saved Games ; ~ ; C:\Users\Anabelle ; D:\Jeux"
    );
    assert_eq!(
        hide_home("/home/Ana/x /home/ana/y", Path::new("/home/Ana"), false),
        "~/x /home/ana/y"
    );
    assert_eq!(
        hide_home(r"C:\Jeux", Path::new(r"C:\"), true),
        r"C:\Jeux",
        "racine d'un disque"
    );
}
