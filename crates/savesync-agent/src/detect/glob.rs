use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) const MAX_WALK_DEPTH: usize = 48;

pub(crate) fn has_wildcards(component: &str) -> bool {
    component.contains(['*', '?', '['])
}

pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '*' | '?' | '[' => {
                out.push('[');
                out.push(ch);
                out.push(']');
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Le seul nom que le motif accepte, s'il n'en accepte qu'un (`[*]` vaut `*`).
pub(crate) fn literal_name(pattern: &str) -> Option<String> {
    parse_pattern(pattern).into_iter().map(single_char).collect()
}

/// Les caractères fixes en tête du motif, avant le premier joker.
pub(crate) fn literal_prefix(pattern: &str) -> String {
    parse_pattern(pattern).into_iter().map_while(single_char).collect()
}

fn single_char(token: PatternToken) -> Option<char> {
    match token {
        PatternToken::Literal(ch) => Some(ch),
        PatternToken::Class { negated: false, items } => match items.as_slice() {
            [(low, high)] if low == high => Some(*low),
            _ => None,
        },
        _ => None,
    }
}

pub(crate) fn component_matches(pattern: &str, name: &str, case_insensitive: bool) -> bool {
    let (pattern, name) = if case_insensitive {
        (pattern.to_lowercase(), name.to_lowercase())
    } else {
        (pattern.to_owned(), name.to_owned())
    };
    let pattern = parse_pattern(&pattern);
    let name: Vec<char> = name.chars().collect();
    matches_tokens(&pattern, &name)
}

#[derive(Debug, PartialEq)]
enum PatternToken {
    Literal(char),
    AnyOne,
    AnyMany,
    Class { negated: bool, items: Vec<(char, char)> },
}

fn parse_pattern(pattern: &str) -> Vec<PatternToken> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => {
                if tokens.last() != Some(&PatternToken::AnyMany) {
                    tokens.push(PatternToken::AnyMany);
                }
                i += 1;
            }
            '?' => {
                tokens.push(PatternToken::AnyOne);
                i += 1;
            }
            '[' => match parse_class(&chars, i) {
                Some((token, next)) => {
                    tokens.push(token);
                    i = next;
                }
                None => {
                    tokens.push(PatternToken::Literal('['));
                    i += 1;
                }
            },
            ch => {
                tokens.push(PatternToken::Literal(ch));
                i += 1;
            }
        }
    }
    tokens
}

fn parse_class(chars: &[char], start: usize) -> Option<(PatternToken, usize)> {
    let mut i = start + 1;
    let negated = matches!(chars.get(i), Some('!' | '^'));
    if negated {
        i += 1;
    }
    let mut items = Vec::new();
    let mut first = true;
    loop {
        let ch = *chars.get(i)?;
        if ch == ']' && !first {
            return Some((PatternToken::Class { negated, items }, i + 1));
        }
        first = false;
        if chars.get(i + 1) == Some(&'-') && chars.get(i + 2).is_some_and(|&c| c != ']') {
            items.push((ch, chars[i + 2]));
            i += 3;
        } else {
            items.push((ch, ch));
            i += 1;
        }
    }
}

fn matches_tokens(pattern: &[PatternToken], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        let advance = match pattern.get(p) {
            Some(PatternToken::Literal(ch)) => *ch == name[n],
            Some(PatternToken::AnyOne) => true,
            Some(PatternToken::Class { negated, items }) => {
                let inside = items.iter().any(|&(lo, hi)| lo <= name[n] && name[n] <= hi);
                inside != *negated
            }
            Some(PatternToken::AnyMany) => {
                star = Some((p, n));
                p += 1;
                continue;
            }
            None => false,
        };
        if advance {
            p += 1;
            n += 1;
        } else if let Some((star_p, star_n)) = star {
            p = star_p + 1;
            n = star_n + 1;
            star = Some((star_p, star_n + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|t| *t == PatternToken::AnyMany)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FoundFile {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WalkIssue {
    Unreadable(PathBuf, String),
    NotUtf8(PathBuf),
}

#[derive(Debug)]
pub(crate) struct Collector {
    pub files: Vec<FoundFile>,
    pub issues: Vec<WalkIssue>,
    pub limit: usize,
    pub truncated: bool,
}

impl Collector {
    pub fn new(limit: usize) -> Self {
        Self {
            files: Vec::new(),
            issues: Vec::new(),
            limit,
            truncated: false,
        }
    }

    fn push(&mut self, path: PathBuf, meta: &fs::Metadata) {
        if self.files.len() >= self.limit {
            self.truncated = true;
            return;
        }
        self.files.push(FoundFile {
            path,
            size: meta.len(),
            modified: meta.modified().ok(),
        });
    }

    fn full(&self) -> bool {
        self.truncated
    }
}

struct DirEntry {
    name: String,
    path: PathBuf,
    meta: fs::Metadata,
}

fn read_dir(dir: &Path, collector: &mut Collector) -> Vec<DirEntry> {
    let reader = match fs::read_dir(dir) {
        Ok(reader) => reader,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                collector
                    .issues
                    .push(WalkIssue::Unreadable(dir.to_path_buf(), error.to_string()));
            }
            return Vec::new();
        }
    };
    let mut entries = Vec::new();
    for entry in reader.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            collector.issues.push(WalkIssue::NotUtf8(path));
            continue;
        };
        // Jamais suivre un lien : dans un prefix, `dosdevices/z:` pointe vers `/`.
        if let Ok(meta) = fs::symlink_metadata(&path) {
            entries.push(DirEntry { name, path, meta });
        }
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    entries
}

/// L'appelant décide si `base` peut être un lien ; en dessous, aucun lien n'est suivi.
pub(crate) fn expand(
    base: &Path,
    components: &[String],
    case_insensitive: bool,
    collector: &mut Collector,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if base.is_dir() {
        expand_from(base, components, case_insensitive, 0, collector, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

fn expand_from(
    dir: &Path,
    components: &[String],
    case_insensitive: bool,
    depth: usize,
    collector: &mut Collector,
    out: &mut Vec<PathBuf>,
) {
    let Some((component, rest)) = components.split_first() else {
        out.push(dir.to_path_buf());
        return;
    };
    if depth > MAX_WALK_DEPTH {
        return;
    }
    if component == "**" {
        expand_from(dir, rest, case_insensitive, depth + 1, collector, out);
        for entry in read_dir(dir, collector) {
            if entry.meta.is_dir() {
                expand_from(&entry.path, components, case_insensitive, depth + 1, collector, out);
            }
        }
        return;
    }
    // Insensible à la casse : on liste même sans motif (prefix sensible à la casse, casse réelle retrouvée).
    let list = has_wildcards(component) || case_insensitive;
    if list {
        for entry in read_dir(dir, collector) {
            if !component_matches(component, &entry.name, case_insensitive) {
                continue;
            }
            descend(&entry.path, &entry.meta, rest, case_insensitive, depth, collector, out);
        }
    } else {
        let path = dir.join(component);
        if let Ok(meta) = fs::symlink_metadata(&path) {
            descend(&path, &meta, rest, case_insensitive, depth, collector, out);
        }
    }
}

fn descend(
    path: &Path,
    meta: &fs::Metadata,
    rest: &[String],
    case_insensitive: bool,
    depth: usize,
    collector: &mut Collector,
    out: &mut Vec<PathBuf>,
) {
    if meta.file_type().is_symlink() {
        return;
    }
    if rest.is_empty() {
        if meta.is_file() || meta.is_dir() {
            out.push(path.to_path_buf());
        }
    } else if meta.is_dir() {
        expand_from(path, rest, case_insensitive, depth + 1, collector, out);
    }
}

pub(crate) fn collect_files(path: &Path, keep: &dyn Fn(&[&str], bool) -> bool, collector: &mut Collector) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_file() {
        collector.push(path.to_path_buf(), &meta);
    } else if meta.is_dir() {
        let mut rel = Vec::new();
        walk(path, &mut rel, keep, 0, collector);
    }
}

fn walk(
    dir: &Path,
    rel: &mut Vec<String>,
    keep: &dyn Fn(&[&str], bool) -> bool,
    depth: usize,
    collector: &mut Collector,
) {
    if depth > MAX_WALK_DEPTH || collector.full() {
        return;
    }
    for entry in read_dir(dir, collector) {
        if entry.meta.file_type().is_symlink() {
            continue;
        }
        rel.push(entry.name.clone());
        let parts: Vec<&str> = rel.iter().map(String::as_str).collect();
        let is_dir = entry.meta.is_dir();
        if keep(&parts, is_dir) {
            if is_dir {
                walk(&entry.path, rel, keep, depth + 1, collector);
            } else if entry.meta.is_file() {
                collector.push(entry.path, &entry.meta);
            }
        }
        rel.pop();
        if collector.full() {
            return;
        }
    }
}

pub(crate) fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards() {
        let m = |p: &str, n: &str| component_matches(p, n, false);
        assert!(m("*.sav", "slot1.sav"));
        assert!(!m("*.sav", "slot1.sav.bak"));
        assert!(m("slot?.sav", "slot1.sav"));
        assert!(!m("slot?.sav", "slot10.sav"));
        assert!(m("*", ""));
        assert!(m("a*b*c", "aXXbYYc"));
        assert!(!m("a*b*c", "aXXbYY"));
        assert!(m("[0-9]*", "7days"));
        assert!(!m("[!0-9]*", "7days"));
        assert!(m("[^0-9]*", "days"));
        assert!(m("[]x]", "]"));
        assert!(m("save[", "save["), "un [ non fermé est littéral");
        assert!(m(&escape("Game [GOTY] *?"), "Game [GOTY] *?"));
        assert!(!m(&escape("Game [GOTY]"), "Game G"));
        assert!(!m("Save", "save"));
        assert!(component_matches("Save*", "SAVEGAME", true));
        assert!(component_matches("Пример", "пример", true));
        assert!(has_wildcards("a*") && has_wildcards("[x]") && !has_wildcards("plain"));
    }

    fn write(root: &Path, rel: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, rel.as_bytes()).unwrap();
    }

    fn comps(pattern: &str) -> Vec<String> {
        pattern.split('/').map(str::to_owned).collect()
    }

    fn rels(base: &Path, paths: &[PathBuf]) -> Vec<String> {
        paths
            .iter()
            .map(|p| p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"))
            .collect()
    }

    #[test]
    fn expansion_with_globs_and_double_star() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        for rel in [
            "Game/Saves/1.sav",
            "Game/Saves/2.sav",
            "Game/Saves/x.cfg",
            "Game/deep/a/b/c.sav",
            "Other/1.sav",
        ] {
            write(base, rel);
        }
        let mut c = Collector::new(100);
        assert_eq!(
            rels(base, &expand(base, &comps("Game/Saves/*.sav"), false, &mut c)),
            ["Game/Saves/1.sav", "Game/Saves/2.sav"]
        );
        assert_eq!(
            rels(base, &expand(base, &comps("*/Saves"), false, &mut c)),
            ["Game/Saves"]
        );
        assert_eq!(
            rels(base, &expand(base, &comps("Game/**/*.sav"), false, &mut c)),
            ["Game/Saves/1.sav", "Game/Saves/2.sav", "Game/deep/a/b/c.sav"]
        );
        assert!(expand(base, &comps("Missing/*"), false, &mut c).is_empty());
        assert!(expand(&base.join("absent"), &comps("x"), false, &mut c).is_empty());
        assert!(c.issues.is_empty());
    }

    #[test]
    fn case_insensitive_expansion_for_windows_environments() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        write(base, "My Games/SKYRIM/Saves/a.ess");
        let mut c = Collector::new(100);
        let found = expand(base, &comps("my games/Skyrim/saves"), true, &mut c);
        assert_eq!(rels(base, &found), ["My Games/SKYRIM/Saves"]);
        if !cfg!(windows) {
            assert!(expand(base, &comps("my games/Skyrim/saves"), false, &mut c).is_empty());
        }
    }

    #[test]
    fn collect_whole_folders_with_filter_and_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        for rel in ["S/a.sav", "S/logs/x.log", "S/sub/b.sav", "S/sub/c.sav"] {
            write(base, rel);
        }
        let keep = |parts: &[&str], _dir: bool| parts.last() != Some(&"logs");
        let mut c = Collector::new(100);
        collect_files(&base.join("S"), &keep, &mut c);
        let mut found: Vec<String> = c
            .files
            .iter()
            .map(|f| rels(base, std::slice::from_ref(&f.path))[0].clone())
            .collect();
        found.sort();
        assert_eq!(found, ["S/a.sav", "S/sub/b.sav", "S/sub/c.sav"]);
        assert_eq!(c.files.iter().find(|f| f.path.ends_with("a.sav")).unwrap().size, 7);

        let mut small = Collector::new(2);
        collect_files(&base.join("S"), &|_, _| true, &mut small);
        assert_eq!(small.files.len(), 2);
        assert!(small.truncated);

        let mut single = Collector::new(10);
        collect_files(&base.join("S/a.sav"), &|_, _| true, &mut single);
        assert_eq!(single.files.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_never_followed() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("prefix");
        let outside = tmp.path().join("outside");
        write(&outside, "secret.txt");
        write(&base, "Saves/real.sav");
        std::os::unix::fs::symlink(&outside, base.join("Saves/link")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), base.join("Saves/file-link.sav")).unwrap();
        std::os::unix::fs::symlink(&outside, base.join("linkdir")).unwrap();

        let mut c = Collector::new(100);
        collect_files(&base.join("Saves"), &|_, _| true, &mut c);
        assert_eq!(c.files.len(), 1);
        assert!(c.files[0].path.ends_with("real.sav"));
        assert!(expand(&base, &comps("linkdir/*"), false, &mut c).is_empty());
        assert!(expand(&base, &comps("**/secret.txt"), false, &mut c).is_empty());
        assert!(
            expand(&base, &comps("Saves/*.sav"), false, &mut c)
                .iter()
                .all(|p| p.ends_with("real.sav"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_names_are_reported() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("S");
        fs::create_dir_all(&dir).unwrap();
        let bad = dir.join(std::ffi::OsStr::from_bytes(b"bad\xff.sav"));
        if fs::write(&bad, b"x").is_err() {
            return;
        }
        write(tmp.path(), "S/good.sav");
        let mut c = Collector::new(100);
        collect_files(&dir, &|_, _| true, &mut c);
        assert_eq!(c.files.len(), 1);
        assert!(matches!(&c.issues[..], [WalkIssue::NotUtf8(_)]));
    }
}
