use std::collections::BTreeSet;

use savesync_core::save_location::is_sensitive_path;
use savesync_core::snapshot::Entry;
use savesync_core::{LogicalPath, RootToken, Sha256};

use super::glob::{component_matches, escape, has_literal, literal_name, matches_path, pattern_covers};
use super::manifest::FileRule;

pub const JUNK_DIRS: &[&str] = &[
    "logs",
    "log",
    "crashes",
    "crashdumps",
    "crashreports",
    "crash reports",
    "crashpad",
    "minidumps",
    "dumps",
    "temp",
    "tmp",
    "cache",
    "webcache*",
    "shadercache*",
    "dxcache",
    "glcache",
    "pipelinecache*",
];

pub const JUNK_FILES: &[&str] = &[
    "*.log",
    "*.log.[0-9]",
    "output_log*.txt",
    "*.dmp",
    "*.mdmp",
    "*.tmp",
    "*.etl",
    "*.crdownload",
    "desktop.ini",
    "thumbs.db",
    ".ds_store",
    "steam_autocloud.vdf",
    "remotecache.vdf",
];

pub const DEVICE_LOCAL_NAMES: &[&str] = &[
    "gameusersettings.ini",
    "engine.ini",
    "scalability.ini",
    "graphics*.ini",
    "graphics*.cfg",
    "graphics*.json",
    "display*.ini",
    "video*.ini",
    "settings_graphics*",
    "*gpu*.json",
    "*gpu*.txt",
    "hardwareinfo*",
    "systeminfo*",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FileClass {
    Save,
    /// Réglages propres à cet appareil : envoyés avec une vraie partie, jamais comptés comme un changement.
    DeviceLocal,
    Junk,
    /// Suivi par un autre appareil, à un emplacement que celui-ci ne suit pas (encore) : ni comparé, ni écrit d'office,
    /// ni retiré des versions envoyées.
    Elsewhere,
}

pub fn is_junk_name(name: &str, is_dir: bool) -> bool {
    let list = if is_dir { JUNK_DIRS } else { JUNK_FILES };
    list.iter().any(|pattern| component_matches(pattern, name, true))
}

pub fn is_device_local_name(name: &str) -> bool {
    DEVICE_LOCAL_NAMES
        .iter()
        .any(|pattern| component_matches(pattern, name, true))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pattern {
    pub root: RootToken,
    pub parts: Vec<String>,
}

impl Pattern {
    pub fn parse(text: &str) -> Option<Self> {
        let (token, after) = text.strip_prefix('<')?.split_once('>')?;
        Some(Self {
            root: RootToken::from_name(token).ok()?,
            parts: after.split('/').filter(|p| !p.is_empty()).map(str::to_owned).collect(),
        })
    }

    pub fn text(&self) -> String {
        format!("{}/{}", self.root, self.parts.join("/"))
    }

    pub fn covers(&self, other: &Self) -> bool {
        self.root == other.root && pattern_covers(&self.parts, &other.parts)
    }

    /// Règle d'ici : un dossier désigné compte avec tout ce qu'il contient.
    pub fn holds(&self, path: &LogicalPath) -> bool {
        self.root == *path.root() && matches_path(&self.parts, true, &path.components().collect::<Vec<_>>())
    }

    /// Emplacement partagé : seul un dernier composant sans joker désigne aussi un dossier entier.
    pub fn matches(&self, path: &LogicalPath) -> bool {
        self.root == *path.root() && matches_path(&self.parts, self.whole_dir(), &path.components().collect::<Vec<_>>())
    }

    pub fn whole_dir(&self) -> bool {
        self.parts.last().is_some_and(|last| literal_name(last).is_some())
    }

    /// Le dossier fixe qui contient tout ce que ce motif peut désigner, s'il n'est pas la racine elle-même.
    pub fn folder(&self, is_file: bool) -> Option<Self> {
        let fixed = self.parts.iter().take_while(|part| literal_name(part).is_some());
        let mut parts: Vec<String> = fixed.cloned().collect();
        if is_file && parts.len() == self.parts.len() {
            parts.pop();
        }
        (!parts.is_empty()).then(|| Self {
            root: self.root.clone(),
            parts,
        })
    }
}

/// Emplacements partagés entre appareils, vus par celui-ci.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Sharing {
    /// Confirmés sur cet appareil.
    pub followed: Vec<Pattern>,
    /// Suivis parce qu'une règle d'ici dit la même chose.
    pub verified: Vec<Pattern>,
    pub elsewhere: Vec<Pattern>,
    /// Fichiers trouvés ici autrement, bien qu'un emplacement non suivi les couvre.
    pub here: BTreeSet<String>,
    /// Fichiers de la dernière version connue, jamais mis en place ici, dont l'emplacement vient d'être suivi.
    pub joining: BTreeSet<String>,
    /// Tous les motifs reçus déjà classés, même écartés.
    pub seen: BTreeSet<String>,
    /// La détection trouvait trop de fichiers : seuls comptent les emplacements suivis ci-dessus. Le reste d'une version
    /// est la part des autres appareils, gardée telle quelle.
    pub only_chosen: bool,
}

impl Sharing {
    pub fn follows(&self, pattern: &Pattern) -> bool {
        self.followed.contains(pattern) || self.verified.contains(pattern)
    }

    pub fn holds(&self, path: &LogicalPath) -> bool {
        self.followed.iter().chain(&self.verified).any(|p| p.matches(path))
    }

    /// Une version peut contenir des fichiers que cet appareil ne suit pas.
    pub fn partial(&self) -> bool {
        self.only_chosen || !self.elsewhere.is_empty()
    }
}

/// Règles de tous les systèmes à la fois : deux appareils classent un même chemin logique de la même façon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileClasses {
    protected: Vec<Pattern>,
    roots: Vec<Pattern>,
    rules: Vec<Pattern>,
    /// Règles qui désignent des saves, sans les réglages.
    saves: Vec<Pattern>,
    pub(crate) sharing: Sharing,
    /// Dossier choisi par l'utilisateur : tout ce qu'il contient est sauvegardé.
    everything: bool,
}

impl FileClasses {
    pub fn everything() -> Self {
        Self {
            everything: true,
            ..Self::default()
        }
    }

    pub(crate) fn from_rules<'a>(
        rules: impl IntoIterator<Item = &'a FileRule>,
        game_dir: Option<&str>,
        store_game_id: Option<&str>,
    ) -> Self {
        let mut classes = Self::default();
        for rule in rules {
            let Some(pattern) = logical_pattern(&rule.path, game_dir, store_game_id) else {
                continue;
            };
            let root = Pattern {
                root: pattern.root.clone(),
                parts: pattern
                    .parts
                    .iter()
                    .map_while(|part| literal_name(part).map(|_| part.clone()))
                    .collect(),
            };
            if !classes.roots.contains(&root) {
                classes.roots.push(root);
            }
            let protects = rule.wanted(false) && pattern.parts.last().is_some_and(|last| has_literal(last));
            if protects && !classes.protected.contains(&pattern) {
                classes.protected.push(pattern.clone());
            }
            if rule.wanted(false) {
                classes.add_saves(pattern.clone());
            }
            if !classes.rules.contains(&pattern) {
                classes.rules.push(pattern);
            }
        }
        classes
    }

    pub(crate) fn merge(&mut self, other: &Self) {
        self.everything |= other.everything;
        for pattern in &other.protected {
            if !self.protected.contains(pattern) {
                self.protected.push(pattern.clone());
            }
        }
        for root in &other.roots {
            if !self.roots.contains(root) {
                self.roots.push(root.clone());
            }
        }
        for rule in &other.rules {
            if !self.rules.contains(rule) {
                self.rules.push(rule.clone());
            }
        }
        for rule in &other.saves {
            self.add_saves(rule.clone());
        }
    }

    pub(crate) fn add_saves(&mut self, rule: Pattern) {
        if !rule.parts.is_empty() && !self.saves.contains(&rule) {
            self.saves.push(rule);
        }
    }

    pub(crate) fn save_rules(&self) -> &[Pattern] {
        &self.saves
    }

    /// Désigné par une règle de cet appareil, sans l'aide des autres.
    pub fn local_rule_holds(&self, path: &LogicalPath) -> bool {
        self.saves.iter().any(|rule| rule.holds(path))
    }

    /// Désigné par une règle ou par un choix de l'utilisateur, pas seulement déduit.
    pub(crate) fn settled(&self, path: &LogicalPath) -> bool {
        self.sharing.holds(path) || self.local_rule_holds(path)
    }

    /// La règle d'ici écrit elle-même l'extension de ce fichier (`*.rpy`), au lieu de désigner tout un dossier.
    pub fn local_rule_names(&self, path: &LogicalPath) -> bool {
        let parts: Vec<&str> = path.components().collect();
        let Some((_, ext)) = path.file_name().rsplit_once('.') else {
            return false;
        };
        self.protected.iter().any(|rule| {
            let own = rule.parts.last().and_then(|last| last.rsplit_once('.'));
            own.is_some_and(|(_, own)| own.eq_ignore_ascii_case(ext))
                && rule.root == *path.root()
                && matches_parts(&rule.parts, &parts)
        })
    }

    /// Trouvé grâce à un autre appareil : aucune règle d'ici ne le désigne.
    pub fn only_shared(&self, path: &LogicalPath) -> bool {
        self.sharing
            .followed
            .iter()
            .chain(&self.sharing.elsewhere)
            .any(|p| p.matches(path))
            && !self.sharing.here.contains(path.as_str())
            && !self.local_rule_holds(path)
    }

    fn elsewhere(&self, path: &LogicalPath) -> bool {
        if self.sharing.elsewhere.is_empty() && self.sharing.followed.is_empty() || !self.only_shared(path) {
            return false;
        }
        is_sensitive_path(path) || !self.sharing.followed.iter().any(|p| p.matches(path))
    }

    pub fn rule_patterns(&self) -> Vec<String> {
        self.rules.iter().map(Pattern::text).collect()
    }

    /// Le motif logique de la règle qui a trouvé ce fichier ; une règle de dossier devient `<dossier>/**/*`.
    pub fn rule_for(&self, path: &LogicalPath) -> Option<String> {
        let parts: Vec<&str> = path.components().collect();
        let same_root = || self.rules.iter().filter(|r| r.root == *path.root());
        let text = |rule: &Pattern| format!("{}/{}", rule.root, rule.parts.join("/"));
        if let Some(rule) = same_root().find(|r| matches_parts(&r.parts, &parts)) {
            return Some(text(rule));
        }
        same_root()
            .filter(|r| !r.parts.is_empty() && (1..parts.len()).any(|end| matches_parts(&r.parts, &parts[..end])))
            .max_by_key(|r| r.parts.len())
            .map(|rule| format!("{}/**/*", text(rule)))
    }

    pub fn class(&self, path: &LogicalPath) -> FileClass {
        if self.sharing.only_chosen && !self.sharing.holds(path) {
            return FileClass::Elsewhere;
        }
        if self.everything || matches!(path.root(), RootToken::WinRegistry | RootToken::Other(_)) {
            return FileClass::Save;
        }
        if self.sharing.joining.contains(path.as_str()) {
            return FileClass::Elsewhere;
        }
        let parts: Vec<&str> = path.components().collect();
        if self.is_protected(path.root(), &parts) {
            return FileClass::Save;
        }
        let Some((name, dirs)) = parts.split_last() else {
            return FileClass::Save;
        };
        let below = self.root_len(path.root(), &parts).min(dirs.len());
        if is_junk_name(name, false) || junk_dirs(&dirs[below..]) {
            FileClass::Junk
        } else if is_device_local_name(name) {
            FileClass::DeviceLocal
        } else if self.elsewhere(path) {
            FileClass::Elsewhere
        } else {
            FileClass::Save
        }
    }

    /// Un fichier de la base que la nouvelle version n'a plus : retiré seulement s'il n'a l'air ni d'un journal ni
    /// d'un réglage, même si une règle d'ici le protège.
    pub fn removable(&self, path: &LogicalPath) -> bool {
        if self.class(path) != FileClass::Save {
            return false;
        }
        if self.everything {
            return true;
        }
        let parts: Vec<&str> = path.components().collect();
        let Some((name, dirs)) = parts.split_last() else {
            return false;
        };
        !(is_junk_name(name, false) || is_device_local_name(name) || junk_dirs(dirs))
    }

    /// Élagage pendant le parcours : un nom qu'aucune règle protectrice ne pourrait viser.
    pub(crate) fn prunable(&self, name: &str, is_dir: bool) -> bool {
        if self.everything || !is_junk_name(name, is_dir) {
            return false;
        }
        !self.protected.iter().any(|pattern| {
            let Some((last, dirs)) = pattern.parts.split_last() else {
                return false;
            };
            if is_dir {
                dirs.iter()
                    .any(|part| part == "**" || component_matches(part, name, true))
            } else {
                component_matches(last, name, true)
            }
        })
    }

    pub fn saves<'a>(&'a self, entries: &'a [Entry]) -> impl Iterator<Item = &'a Entry> + 'a {
        entries.iter().filter(|e| self.class(&e.path) == FileClass::Save)
    }

    pub fn same_saves(&self, a: &[Entry], b: &[Entry]) -> bool {
        self.keys(a, FileClass::Save) == self.keys(b, FileClass::Save)
    }

    pub fn same_except_junk(&self, a: &[Entry], b: &[Entry]) -> bool {
        self.same_saves(a, b) && self.keys(a, FileClass::DeviceLocal) == self.keys(b, FileClass::DeviceLocal)
    }

    pub fn has_saves(&self, entries: &[Entry]) -> bool {
        self.saves(entries).next().is_some()
    }

    pub fn has_saves_in(&self, files: &[super::SaveFile]) -> bool {
        files.iter().any(|f| self.class(&f.logical) == FileClass::Save)
    }

    /// Réglages de cet appareil nouveaux ou changés par rapport à `before` ; un réglage retiré ne compte pas.
    pub fn device_local_news(&self, now: &[Entry], before: &[Entry]) -> bool {
        let before = self.keys(before, FileClass::DeviceLocal);
        self.keys(now, FileClass::DeviceLocal)
            .iter()
            .any(|key| !before.contains(key))
    }

    fn keys(&self, entries: &[Entry], class: FileClass) -> BTreeSet<(String, Sha256)> {
        entries
            .iter()
            .filter(|e| self.class(&e.path) == class)
            .map(|e| (e.path.as_str().to_owned(), e.sha256))
            .collect()
    }

    fn is_protected(&self, root: &RootToken, parts: &[&str]) -> bool {
        self.protected
            .iter()
            .any(|pattern| pattern.root == *root && matches_parts(&pattern.parts, parts))
    }

    /// Sans règle qui le couvre, seul le nom compte sous `<root>` : un chemin absolu traverse des dossiers comme `tmp`.
    fn root_len(&self, root: &RootToken, parts: &[&str]) -> usize {
        self.roots
            .iter()
            .filter(|r| r.root == *root && r.parts.len() < parts.len())
            .filter(|r| {
                r.parts
                    .iter()
                    .zip(parts)
                    .all(|(pattern, part)| component_matches(pattern, part, true))
            })
            .map(|r| r.parts.len())
            .max()
            .unwrap_or(if *root == RootToken::Root { parts.len() } else { 0 })
    }
}

fn junk_dirs(dirs: &[&str]) -> bool {
    if dirs.iter().any(|dir| is_junk_name(dir, true)) {
        return true;
    }
    // Unity range ses statistiques sous `Unity/<identifiant>/Analytics` à côté des saves.
    dirs.iter()
        .position(|dir| dir.eq_ignore_ascii_case("unity"))
        .is_some_and(|at| dirs[at + 1..].iter().any(|dir| dir.eq_ignore_ascii_case("analytics")))
}

fn matches_parts(pattern: &[String], parts: &[&str]) -> bool {
    match pattern.split_first() {
        None => parts.is_empty(),
        Some((first, rest)) if first == "**" => (0..=parts.len()).any(|skip| matches_parts(rest, &parts[skip..])),
        Some((first, rest)) => parts
            .split_first()
            .is_some_and(|(part, others)| component_matches(first, part, true) && matches_parts(rest, others)),
    }
}

fn logical_pattern(rule: &str, game_dir: Option<&str>, store_game_id: Option<&str>) -> Option<Pattern> {
    let text = rule.replace('\\', "/");
    let (token, after) = text.strip_prefix('<')?.split_once('>')?;
    let root = RootToken::from_name(token).ok()?;
    if !(after.is_empty() || after.starts_with('/')) {
        return None;
    }
    let mut parts = Vec::new();
    for part in after.split('/').filter(|p| !p.is_empty()) {
        if part.trim_end_matches(['.', ' ']).is_empty() {
            return None;
        }
        parts.push(substitute(part, game_dir, store_game_id)?);
    }
    Some(Pattern { root, parts })
}

fn substitute(part: &str, game_dir: Option<&str>, store_game_id: Option<&str>) -> Option<String> {
    let mut out = String::new();
    let mut rest = part;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let end = after.find('>')?;
        match &after[..end] {
            "storeUserId" | "osUserName" => out.push('*'),
            "storeGameId" => out.push_str(&store_game_id.map(escape).unwrap_or_else(|| "*".into())),
            "game" => out.push_str(&escape(game_dir?)),
            _ => return None,
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests;
