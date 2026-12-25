use std::path::Path;

use super::*;
use crate::detect::fixtures::{SteamTree, write_files};
use crate::detect::{Manifest, scan};

const KEY: &str = "steam:700001";

fn rules(patterns: &[&str]) -> Manifest {
    let mut yaml = String::from("Mystere:\n  files:\n");
    for pattern in patterns {
        yaml.push_str(&format!("    \"{pattern}\":\n      tags:\n        - save\n"));
    }
    yaml.push_str("  steam:\n    id: 700001\n");
    Manifest::from_yaml(yaml.as_bytes()).unwrap().manifest
}

fn tree(tmp: &Path) -> SteamTree {
    let tree = SteamTree::linux(tmp);
    tree.login_user(12_345, "Ana", true);
    tree.game(700_001, "Mystere", None);
    tree
}

fn game(tree: &SteamTree, patterns: &[&str], state: SharedState) -> DetectedGame {
    let manifest = rules(patterns);
    let mut options = ScanOptions::new(Host::Linux(tree.linux_dirs()));
    options.steam_roots = Some(vec![tree.root.clone()]);
    options.manifest = Some(&manifest);
    options.shared.insert(
        KEY.parse().unwrap(),
        SharedInput {
            state,
            base: Vec::new(),
        },
    );
    scan(&options).game(&KEY.parse().unwrap()).unwrap().clone()
}

fn texts(publication: &Publication) -> Vec<String> {
    let mut texts: Vec<String> = publication.add.iter().map(|n| n.pattern.to_string()).collect();
    texts.sort();
    texts
}

fn received(pattern: &str, kind: SaveLocationKind) -> Received {
    Received {
        pattern: SavePattern::parse(pattern).unwrap(),
        kind,
        source: LocationSource::Manifest,
        confirmed: true,
        added_by: None,
        added_at_ms: savesync_core::UnixMillis(1),
    }
}

#[test]
fn files_are_grouped_by_folder_and_extension() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tree(tmp.path());
    for i in 0..40 {
        write_files(
            &tree.home,
            &[
                (&format!(".local/share/Mystere/Saves/partie {i}.sav"), b"x"),
                (&format!(".local/share/Mystere/Saves/partie {i}.meta"), b"x"),
            ],
        );
    }
    write_files(&tree.home, &[(".local/share/Mystere/Saves/profil", b"x")]);
    let found = game(&tree, &["<xdgData>/Mystere/Saves"], SharedState::default());
    let publication = to_publish(&found, &[], &SharedState::default());
    assert_eq!(
        texts(&publication),
        [
            "<xdgData>/Mystere/Saves/*.meta",
            "<xdgData>/Mystere/Saves/*.sav",
            "<xdgData>/Mystere/Saves/profil"
        ]
    );
    assert_eq!(publication.left_out, 0);
    assert!(
        publication
            .add
            .iter()
            .all(|n| n.confirmed && n.source == LocationSource::Manifest)
    );
}

#[test]
fn many_folders_still_fit_the_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tree(tmp.path());
    for i in 0..40 {
        write_files(
            &tree.home,
            &[(&format!(".local/share/Mystere/Saves/monde {i}/niveau.sav"), b"x")],
        );
    }
    let found = game(&tree, &["<xdgData>/Mystere/Saves"], SharedState::default());
    let publication = to_publish(&found, &[], &SharedState::default());
    assert_eq!(texts(&publication), ["<xdgData>/Mystere/Saves/**/*.sav"]);

    // Sans dossier commun propre au jeu dans la règle, le surplus reste local.
    let many: Vec<String> = (0..40).map(|i| format!("<home>/Mystere {i}/niveau.sav")).collect();
    for i in 0..40 {
        write_files(&tree.home, &[(&format!("Mystere {i}/niveau.sav"), b"x")]);
    }
    let rules: Vec<&str> = many.iter().map(String::as_str).collect();
    let found = game(&tree, &rules, SharedState::default());
    let publication = to_publish(&found, &[], &SharedState::default());
    assert_eq!(publication.add.len(), MAX_SAVE_LOCATIONS);
    assert!(publication.left_out > 0);
}

#[test]
fn steam_accounts_become_a_wildcard() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tree(tmp.path());
    tree.remote_file(12_345, 700_001, "profil/1.sav", b"x");
    let found = game(&tree, &[], SharedState::default());
    let publication = to_publish(&found, &[], &SharedState::default());
    assert_eq!(texts(&publication), ["<root>/userdata/*/700001/remote/profil/*.sav"]);
    assert_eq!(publication.add[0].source, LocationSource::SteamCloud);
}

#[cfg(unix)]
#[test]
fn wildcards_in_a_real_name_stay_ordinary() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tree(tmp.path());
    write_files(
        &tree.home,
        &[
            (".local/share/Mystere/[Mods] a*b/1.sav", b"x"),
            (".local/share/Mystere/[Mods] a*b/quoi?", b"x"),
        ],
    );
    let found = game(&tree, &["<xdgData>/Mystere"], SharedState::default());
    let publication = to_publish(&found, &[], &SharedState::default());
    assert_eq!(publication.add.len(), 2, "{:?}", texts(&publication));
    let state = SharedState {
        received: publication
            .add
            .iter()
            .map(|n| received(n.pattern.as_str(), SaveLocationKind::Save))
            .collect(),
        ..SharedState::default()
    };
    let again = game(&tree, &["<xdgData>/Mystere"], state);
    assert_eq!(again.files.len(), 2);
    assert!(again.shared.to_confirm.is_empty());
}

#[test]
fn what_is_already_shared_is_only_confirmed() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tree(tmp.path());
    write_files(&tree.home, &[(".local/share/Mystere/Saves/1.sav", b"x")]);
    let shared = SharedState {
        received: vec![received("<xdgData>/Mystere/Saves/**", SaveLocationKind::Save)],
        ..SharedState::default()
    };
    let found = game(&tree, &["<xdgData>/Mystere/Saves"], shared.clone());
    let publication = to_publish(&found, &[], &shared);
    assert_eq!(texts(&publication), ["<xdgData>/Mystere/Saves/**"]);
    let published = SharedState {
        published: texts(&publication).into_iter().collect(),
        ..shared
    };
    assert!(to_publish(&found, &[], &published).add.is_empty(), "une seule fois");
}

#[test]
fn only_a_local_rule_verifies_a_received_location() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tree(tmp.path());
    write_files(
        &tree.home,
        &[
            (".local/share/Mystere/Saves/1.sav", b"x"),
            (".local/share/Mystere/Autre/1.sav", b"x"),
            ("Bureau/notes.txt", b"x"),
        ],
    );
    let shared = |patterns: &[&str], kind| SharedState {
        received: patterns.iter().map(|p| received(p, kind)).collect(),
        ..SharedState::default()
    };
    let rule = ["<xdgData>/Mystere/Saves"];
    let patterns = [
        "<xdgData>/Mystere/Saves/*.sav",
        "<xdgData>/Mystere/Autre/*.sav",
        "<xdgData>/Mystere/**",
        "<home>/Bureau/**",
    ];
    let found = game(&tree, &rule, shared(&patterns, SaveLocationKind::Save));
    assert_eq!(found.files.len(), 1);
    let waiting: Vec<&str> = found.shared.to_confirm.iter().map(|p| p.pattern.as_str()).collect();
    assert_eq!(waiting, patterns[1..], "plus large que la règle locale : à confirmer");

    let found = game(&tree, &rule, shared(&patterns, SaveLocationKind::Unknown));
    assert_eq!(found.files.len(), 1);
    assert!(found.shared.to_confirm.is_empty(), "type inconnu : jamais une save");

    // Une règle locale trop large ne garantit rien.
    let found = game(
        &tree,
        &["<home>/*/notes.txt", "<home>"],
        shared(&["<home>/Bureau/**"], SaveLocationKind::Save),
    );
    assert_eq!(found.shared.to_confirm.len(), 1);
}

#[test]
fn a_new_attempt_waits_for_something_new() {
    let add = |text: &str| Publication {
        add: vec![NewSaveLocation {
            pattern: SavePattern::parse(text).unwrap(),
            kind: SaveLocationKind::Save,
            source: LocationSource::Manifest,
            confirmed: true,
        }],
        left_out: 0,
    };
    let one = [received("<home>/Mystere A/*.sav", SaveLocationKind::Save)];
    let first = add("<home>/Mystere B/*.sav");
    assert_eq!(first.fingerprint(&one), first.fingerprint(&one));
    assert_ne!(
        first.fingerprint(&one),
        first.fingerprint(&[]),
        "de la place s'est libérée"
    );
    assert_ne!(first.fingerprint(&one), add("<home>/Mystere C/*.sav").fingerprint(&one));
}
