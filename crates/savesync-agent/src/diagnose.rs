use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use savesync_core::api::GameSummary;
use savesync_core::{GameKey, UnixMillis};

use crate::detect::{self, DetectedGame, FileClass, Host, ScanOptions, ScanReport};
use crate::launch;
use crate::state::LocalState;

const LOG_LINES: usize = 200;

pub struct Context {
    pub app_version: String,
    pub server_version: Option<String>,
    pub server_games: Vec<GameSummary>,
    pub game: Option<GameKey>,
}

/// Jamais de jeton, de clé ni de contenu de fichier : seulement des noms, des tailles, des dates et des états.
/// Rien n'est écrit : un diagnostic ne doit pas changer ce qu'il observe.
pub fn diagnose(mut options: ScanOptions<'_>, state: &LocalState, context: &Context) -> String {
    let host = options.host.clone();
    options.known = state.known_locations().unwrap_or_default();
    options.based = state.head_keys().unwrap_or_default();
    options.shared = detect::known::shared_inputs(state);
    options.data_dir = Some(state.dir().to_path_buf());
    options.read_only = true;
    let mut report = detect::scan(&options);
    detect::keep_cloud_class(&mut report.games, state, false);
    let text = render(&host, &report, state, context);
    hide_home(&text, host.home(), matches!(host, Host::Windows(_)))
}

/// Sous Windows, `C:\\Users\\Ana` et `c:/users/ana` sont le même dossier ; un dossier personnel à la racine d'un disque
/// n'est jamais masqué, il remplacerait chaque `C:`.
fn hide_home(text: &str, home: &Path, windows: bool) -> String {
    let home = home.to_string_lossy();
    let home = home.trim_end_matches(['/', '\\']);
    if home.is_empty() || windows && home.trim_end_matches(':').chars().count() <= 1 {
        return text.to_owned();
    }
    let fold = |c: char| {
        if !windows {
            c
        } else if c == '\\' {
            '/'
        } else {
            c.to_lowercase().next().unwrap_or(c)
        }
    };
    let pattern: Vec<char> = home.chars().map(fold).collect();
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let end = i + pattern.len();
        let matches = end <= chars.len()
            && chars[i..end].iter().map(|c| fold(*c)).eq(pattern.iter().copied())
            && chars
                .get(end)
                .is_none_or(|c| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.'));
        if matches {
            out.push('~');
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

pub fn render(host: &Host, report: &ScanReport, state: &LocalState, context: &Context) -> String {
    let mut out = String::new();
    let now = UnixMillis::now();
    let _ = writeln!(out, "Diagnostic SaveSync du {}", crate::restore::safety::stamp(now));
    let _ = writeln!(out, "Application : {}", context.app_version);
    let _ = writeln!(
        out,
        "Serveur : {}",
        context.server_version.as_deref().unwrap_or("injoignable ou non relié")
    );
    let _ = writeln!(out, "Système : {} {}", std::env::consts::OS, std::env::consts::ARCH);
    let _ = writeln!(out, "Dossier personnel : {}", host.home().display());
    let _ = writeln!(
        out,
        "Manifeste : {}",
        if report.manifest_used { "utilisé" } else { "absent" }
    );

    let _ = writeln!(out, "\n== Steam ==");
    if report.steam_installs.is_empty() {
        let _ = writeln!(out, "aucune installation trouvée");
    }
    for install in &report.steam_installs {
        let _ = writeln!(out, "Installation : {}", install.root.display());
        for library in &install.libraries {
            let _ = writeln!(out, "  bibliothèque : {}", library.display());
        }
        let _ = writeln!(out, "  comptes : {}", install.users.len());
        for line in detect::appinfo_status(&install.root, Some(state.dir())) {
            let _ = writeln!(out, "  {line}");
        }
    }

    let _ = writeln!(out, "\n== Avertissements du scan ==");
    for warning in &report.warnings {
        let _ = writeln!(out, "{}", warning.describe());
    }
    for note in &report.notes {
        let _ = writeln!(out, "{note}");
    }

    let presences = state.presences().unwrap_or_default();
    let known = state.known_locations().unwrap_or_default();
    let server: BTreeMap<&GameKey, &GameSummary> = context.server_games.iter().map(|s| (&s.key, s)).collect();
    let _ = writeln!(out, "\n== Jeux ==");
    for game in report
        .games
        .iter()
        .filter(|g| context.game.as_ref().is_none_or(|key| *key == g.key))
    {
        let hints = report.hints.get(&game.key).map(Vec::as_slice).unwrap_or_default();
        game_section(&mut out, game, hints, state, &server, &presences, &known);
    }

    for file in [launch::LOG_FILE, detect::SCAN_LOG_FILE] {
        let _ = writeln!(out, "\n== {file} (dernières lignes) ==");
        for line in last_lines(&state.dir().join(file), LOG_LINES) {
            let _ = writeln!(out, "{line}");
        }
    }
    out
}

fn game_section(
    out: &mut String,
    game: &DetectedGame,
    hints: &[String],
    state: &LocalState,
    server: &BTreeMap<&GameKey, &GameSummary>,
    presences: &BTreeMap<GameKey, detect::Presence>,
    known: &BTreeMap<GameKey, Vec<detect::KnownLocation>>,
) {
    let _ = writeln!(out, "\n« {} » ({})", game.name, game.key);
    let _ = writeln!(
        out,
        "  source : {:?}, trouvé par : {:?}, installé : {}, Steam Cloud : {}, recherche incomplète : {}",
        game.source,
        game.confidence,
        yes(game.installed),
        yes(game.steam_cloud),
        yes(game.incomplete)
    );
    if !game.cloud.reasons.is_empty() {
        let _ = writeln!(out, "  Steam Cloud, raisons : {}", game.cloud.reasons);
    }
    if let Some(prefix) = &game.proton_prefix {
        let _ = writeln!(out, "  prefix : {}", prefix.display());
    }
    for other in &game.foreign_prefixes {
        let _ = writeln!(out, "  autre prefix avec des sauvegardes : {}", other.display());
    }
    for rule in game.classes.rule_patterns() {
        let _ = writeln!(out, "  règle : {rule}");
    }
    for location in known.get(&game.key).into_iter().flatten() {
        let _ = writeln!(
            out,
            "  emplacement mémorisé : {} ({:?})",
            location.pattern, location.source
        );
    }
    for text in game.followed() {
        let _ = writeln!(out, "  emplacement partagé, suivi ici : {text}");
    }
    let shared = state.shared_of(&game.key).unwrap_or_default();
    if shared.only_chosen {
        let _ = writeln!(
            out,
            "  trop de fichiers trouvés : seuls les dossiers choisis sont suivis ici"
        );
    }
    for text in shared.withdrawn {
        let _ = writeln!(out, "  dossier retiré par l'utilisateur, plus suivi ici : {text}");
    }
    for place in &game.shared.to_confirm {
        let _ = writeln!(out, "  emplacement à confirmer : {}", place.pattern);
    }
    for hint in hints {
        let _ = writeln!(out, "  indice : {hint}");
    }
    if let Some(line) = detect::observed::describe(state, game) {
        let _ = writeln!(out, "  parties observées : {line}");
    }
    for file in &game.files {
        let class = match game.classes.class(&file.logical) {
            FileClass::Save => "sauvegarde",
            FileClass::DeviceLocal => "réglage de l'appareil",
            FileClass::Junk => "ignoré",
            FileClass::Elsewhere => "suivi par un autre appareil seulement",
        };
        let _ = writeln!(
            out,
            "  fichier : {} ({class}, {} octets, {:?})",
            file.logical, file.size, file.origin
        );
    }
    if let Some(presence) = presences.get(&game.key) {
        let _ = writeln!(
            out,
            "  vu pour la dernière fois : {}, scans sans sauvegarde : {}, alerte masquée : {}",
            presence
                .last_seen_ms
                .map(|ms| crate::restore::safety::stamp(UnixMillis(ms)))
                .unwrap_or_else(|| "jamais".into()),
            presence.empty_scans,
            yes(presence.hidden)
        );
    }
    match state.head(&game.key) {
        Ok(Some(base)) => {
            let _ = writeln!(
                out,
                "  base ici : version n°{} ({} fichiers)",
                base.seq,
                base.entries.len()
            );
        }
        Ok(None) => {
            let _ = writeln!(out, "  base ici : aucune");
        }
        Err(error) => {
            let _ = writeln!(out, "  base ici : illisible ({error})");
        }
    }
    let summary = server
        .get(&game.key)
        .copied()
        .or_else(|| game.aliases.iter().find_map(|alias| server.get(alias).copied()));
    match summary.and_then(|s| s.head.as_ref().map(|h| (s, h))) {
        Some((summary, head)) => {
            let _ = writeln!(
                out,
                "  version actuelle du serveur : n°{} de « {} », à vérifier : {}",
                head.seq,
                head.device_name.as_deref().unwrap_or("appareil inconnu"),
                yes(summary.needs_review)
            );
        }
        None => {
            let _ = writeln!(out, "  version actuelle du serveur : aucune ou inconnue");
        }
    }
    if let Ok(queued) = state.queued_for(&game.key)
        && !queued.is_empty()
    {
        let _ = writeln!(out, "  sauvegardes en attente d'envoi : {}", queued.len());
    }
}

fn yes(value: bool) -> &'static str {
    if value { "oui" } else { "non" }
}

fn last_lines(path: &Path, count: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for file in [path.with_extension("log.1"), path.to_path_buf()] {
        if let Ok(text) = fs::read(&file) {
            lines.extend(String::from_utf8_lossy(&text).lines().map(str::to_owned));
        }
    }
    let skip = lines.len().saturating_sub(count);
    lines.split_off(skip)
}

pub fn file_name(at: UnixMillis) -> String {
    let stamp = crate::restore::safety::stamp(at);
    let day_and_minute: String = stamp.chars().take(16).collect();
    format!("savesync-diagnostic-{day_and_minute}.txt")
}

pub fn documents_dir(host: &Host) -> PathBuf {
    let documents = match host {
        Host::Windows(dirs) => dirs.documents.clone(),
        Host::Linux(dirs) => dirs.home.join("Documents"),
    };
    if documents.is_dir() {
        documents
    } else {
        host.home().to_path_buf()
    }
}

pub fn export(dir: &Path, text: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let target = dir.join(file_name(UnixMillis::now()));
    let partial = target.with_extension("txt.part");
    {
        let mut file = File::create(&partial)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
    }
    fs::rename(&partial, &target)?;
    Ok(target)
}

#[cfg(test)]
mod tests;
