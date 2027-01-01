use std::time::UNIX_EPOCH;

use savesync_agent::detect::observed::Suggestion;
use savesync_agent::engine::{BackupOutcome, SentVersion, SkipReason};
use savesync_agent::launch::{describe, hold_text};
use savesync_agent::restore::{Blocker, NewDeviceOverview, OverviewStatus};
use savesync_agent::sync::SyncOutcome;
use savesync_core::{GameKey, SnapshotReason, UnixMillis};

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["o", "Ko", "Mo", "Go"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} o")
    } else {
        format!("{value:.1} {}", UNITS[unit]).replace('.', ",")
    }
}

pub fn ago(time: UnixMillis) -> String {
    let seconds = (UnixMillis::now().0 - time.0).max(0) / 1000;
    match seconds {
        0..60 => "à l'instant".into(),
        60..3600 => format!("il y a {} min", seconds / 60),
        3600..86_400 => format!("il y a {} h", seconds / 3600),
        86_400..172_800 => "hier".into(),
        _ => format!("il y a {} jours", seconds / 86_400),
    }
}

pub fn agreed(count: usize, one: &str, many: &str, participle: &str) -> String {
    let ending = if count > 1 { "s" } else { "" };
    format!("{} {participle}{ending}", plural(count, one, many))
}

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count > 1 { many } else { one })
}

pub fn suggestions(game: &GameKey, found: &[Suggestion]) -> String {
    let mut lines = vec![
        "Dossiers modifiés pendant que ce jeu était ouvert. Pour en choisir un, tapez la commande qui le suit :"
            .to_owned(),
    ];
    for suggestion in found {
        let modified = suggestion
            .modified
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| i64::try_from(since.as_millis()).unwrap_or(i64::MAX));
        lines.push(format!(
            "  {} ({}, {})",
            plain(&suggestion.folder.display().to_string()),
            plural(suggestion.files, "fichier modifié", "fichiers modifiés"),
            ago(UnixMillis(modified))
        ));
        let folder = pasted(&suggestion.folder.display().to_string());
        lines.push(format!("    savesync folder {game} {folder}"));
    }
    lines.join("\n")
}

pub fn guessed(game: &GameKey, path: &str) -> String {
    format!(
        "Emplacement deviné par SaveSync, sauvegardé dès que possible :\n  {}\n    Si ce n'est pas le bon : savesync folder \
         {game} --remove {}",
        plain(path),
        pasted(path)
    )
}

pub fn no_folder(found_nothing: bool, from_steam: bool, windows: bool) -> String {
    if found_nothing {
        let places = if windows {
            "dans ProgramData et dans les dossiers publics (Users\\Public)"
        } else {
            "puis dans les dossiers cachés de votre dossier personnel"
        };
        return format!(
            "SaveSync n'a rien trouvé après votre dernière partie. Choisissez le dossier vous-même : regardez dans celui \
             du jeu, {places}."
        );
    }
    let steam = if from_steam { " depuis Steam" } else { "" };
    format!(
        "Vous ne savez pas où chercher ? Laissez ouverte l'app SaveSync, ou `savesync watch`. Lancez le jeu{steam}, \
         sauvegardez, fermez-le, puis relancez cette commande quelques minutes après : SaveSync pourra vous proposer les \
         dossiers modifiés."
    )
}

/// Un nom de dossier ne doit pas piloter le terminal qui l'affiche.
fn plain(text: &str) -> String {
    text.replace(char::is_control, "\u{fffd}")
}

fn pasted(text: &str) -> String {
    quoted(text).unwrap_or_else(|| "<dossier>".into())
}

/// Le nom vient d'un jeu : collé dans un terminal, il ne doit rien lancer. PowerShell exécute `$(…)` entre guillemets ;
/// fish lit `\'` comme une apostrophe entre apostrophes.
fn quoted(text: &str) -> Option<String> {
    if text.chars().any(char::is_control) {
        None
    } else if cfg!(windows) {
        (!text.contains(['"', '$', '`', '%', '“', '”', '„'])).then(|| format!("\"{text}\""))
    } else {
        (!text.contains('\\')).then(|| format!("'{}'", text.replace('\'', "'\\''")))
    }
}

pub fn reason(reason: SnapshotReason) -> &'static str {
    match reason {
        SnapshotReason::Auto => "automatique",
        SnapshotReason::Manual => "manuelle",
        SnapshotReason::Conflict => "autre partie",
        SnapshotReason::PreRestore => "avant restauration",
        SnapshotReason::Unknown => "autre",
    }
}

pub fn sent(name: &str, sent: &SentVersion) -> String {
    let files = if sent.blobs_sent == 0 {
        "aucun fichier à envoyer".to_owned()
    } else {
        format!(
            "{} envoyé{}, {}",
            plural(sent.blobs_sent, "fichier", "fichiers"),
            if sent.blobs_sent > 1 { "s" } else { "" },
            size(sent.bytes_sent)
        )
    };
    let mut line = format!("{name} : version n° {} enregistrée ({files})", sent.snapshot.seq);
    if sent.snapshot.reason == SnapshotReason::Conflict {
        line.push_str(
            ". Une autre partie existait sur le serveur : les deux sont gardées et le jeu est marqué « À vérifier »",
        );
    }
    line.push('.');
    line
}

pub fn outcome(name: &str, outcome: &BackupOutcome) -> String {
    match outcome {
        BackupOutcome::Sent(version) => sent(name, version),
        BackupOutcome::UpToDate => format!("{name} : déjà à jour."),
        BackupOutcome::Queued {
            server_unreachable: true,
            ..
        } => format!("{name} : en attente, le serveur est injoignable. Elle partira dès son retour."),
        BackupOutcome::Queued { reason, .. } => format!("{name} : en attente ({reason})."),
        BackupOutcome::Skipped(SkipReason::KeyCollision) => {
            format!("{name} : non sauvegardé. Deux jeux portent ce nom : il faut d'abord choisir lequel suivre.")
        }
        BackupOutcome::Skipped(SkipReason::NoSaves) => format!("{name} : aucune sauvegarde trouvée."),
        BackupOutcome::Skipped(SkipReason::TooManyFiles) => {
            format!("{name} : trop de fichiers, sauvegarde non faite.")
        }
        BackupOutcome::Skipped(SkipReason::Busy) => {
            format!("{name} : une restauration ou une sauvegarde de ce jeu est déjà en cours, nouvel essai plus tard.")
        }
        BackupOutcome::Skipped(SkipReason::Examining) => {
            format!("{name} : installé récemment, ses fichiers sont d'abord comparés à ceux du serveur.")
        }
        BackupOutcome::Skipped(SkipReason::IncompleteScan) => format!(
            "{name} : la recherche des sauvegardes n'a pas pu tout lire. Rien n'est envoyé, pour ne pas créer une \
             version incomplète."
        ),
    }
}

pub fn file_counts(added: usize, replaced: usize, same: usize) -> String {
    let parts: Vec<(usize, &str)> = [(added, "ajouté"), (replaced, "remplacé"), (same, "identique")]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .collect();
    if parts.is_empty() {
        return "aucun fichier".into();
    }
    parts
        .iter()
        .enumerate()
        .map(|(index, (count, word))| {
            let ending = if *count > 1 { "s" } else { "" };
            if index == 0 {
                format!("{} {word}{ending}", plural(*count, "fichier", "fichiers"))
            } else {
                format!("{count} {word}{ending}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let mut out: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

pub fn overview_headline(server: &str, overview: &NewDeviceOverview) -> String {
    let count = |wanted: &dyn Fn(&OverviewStatus) -> bool| overview.count(wanted);
    let mut parts = vec![format!(
        "{} maintenant",
        agreed_word(overview.restorable(), "restaurable")
    )];
    let not_installed = count(&|s| matches!(s, OverviewStatus::Waiting(Blocker::NotInstalled)));
    let first_launch = count(&|s| matches!(s, OverviewStatus::Waiting(b) if *b != Blocker::NotInstalled));
    let cloud = count(&|s| matches!(s, OverviewStatus::SteamCloud));
    let up_to_date = count(&|s| matches!(s, OverviewStatus::UpToDate));
    let blocked = count(&|s| matches!(s, OverviewStatus::Blocked(_) | OverviewStatus::Unavailable(_)));
    if not_installed > 0 {
        parts.push(format!("{} pas encore installé{}", not_installed, s(not_installed)));
    }
    if first_launch > 0 {
        parts.push(format!("{first_launch} en attente du premier lancement"));
    }
    if cloud > 0 {
        parts.push(format!("{cloud} suivi{} par Steam Cloud (exclu{})", s(cloud), s(cloud)));
    }
    if up_to_date > 0 {
        parts.push(format!("{up_to_date} déjà à jour"));
    }
    if blocked > 0 {
        parts.push(format!("{blocked} impossible{} pour l'instant", s(blocked)));
    }
    format!(
        "Le serveur « {server} » a les sauvegardes de {} : {}.",
        plural(overview.games.len(), "jeu", "jeux"),
        parts.join(", ")
    )
}

fn agreed_word(count: usize, word: &str) -> String {
    format!("{count} {word}{}", s(count))
}

fn s(count: usize) -> &'static str {
    if count > 1 { "s" } else { "" }
}

pub const NOT_FOUND_HELP: &str = "Aucun serveur trouvé. Vérifiez que :
  • le serveur est allumé ;
  • cet appareil est sur le même réseau que lui ;
  • aucun VPN ni réseau invité ne les sépare.
Vous pouvez aussi indiquer son adresse : savesync link 192.168.1.20 (ou son nom, par exemple tower).";

/// `None` quand il n'y a rien à dire : `sync --all` ne liste que ce qui a changé.
pub fn sync_outcome(name: &str, result: &SyncOutcome, verbose: bool) -> Option<String> {
    let line = match result {
        SyncOutcome::UpToDate | SyncOutcome::Adopted if verbose => format!("{name} : déjà à jour."),
        SyncOutcome::UpToDate | SyncOutcome::Adopted | SyncOutcome::NeedsSend => return None,
        SyncOutcome::Retrieved(done) if done.aside.is_some() => format!("{name} : {}.", describe(result)),
        SyncOutcome::Retrieved(done) => {
            let from = done
                .from_device
                .as_deref()
                .map(|d| format!(" depuis « {d} »"))
                .unwrap_or_default();
            let mut line = format!("{name} : version n° {} récupérée{from}", done.report.version.seq);
            if done.report.replaced + done.report.removed > 0 {
                line.push_str(". Les fichiers remplacés sont gardés : « savesync undo » les remet en place");
            }
            line.push('.');
            line
        }
        SyncOutcome::Held(hold) if verbose => format!("{name} : pas de récupération, {}.", hold_text(*hold)),
        SyncOutcome::Held(_) => return None,
        SyncOutcome::Blocked(blockers) => format!(
            "{name} : pas de récupération, {}.",
            blockers.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ; ")
        ),
        SyncOutcome::BothChanged => {
            format!("{name} : cet appareil et le serveur ont chacun une partie différente, les deux seront gardées.")
        }
        SyncOutcome::SetAside { .. } => format!("{name} : {}.", describe(result)),
        SyncOutcome::Sent(BackupOutcome::UpToDate) if !verbose => return None,
        SyncOutcome::Sent(backup) => outcome(name, backup),
    };
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_sizes() {
        assert_eq!(size(14), "14 o");
        assert_eq!(size(2048), "2,0 Ko");
        assert_eq!(size(5 * 1024 * 1024 + 300 * 1024), "5,3 Mo");
    }

    #[test]
    fn human_times() {
        let now = UnixMillis::now().0;
        assert_eq!(ago(UnixMillis(now)), "à l'instant");
        assert_eq!(ago(UnixMillis(now - 3 * 60_000)), "il y a 3 min");
        assert_eq!(ago(UnixMillis(now - 5 * 3_600_000)), "il y a 5 h");
        assert_eq!(ago(UnixMillis(now - 30 * 3_600_000)), "hier");
        assert_eq!(ago(UnixMillis(now - 4 * 86_400_000)), "il y a 4 jours");
        assert_eq!(plural(1, "jeu", "jeux"), "1 jeu");
        assert_eq!(plural(3, "jeu", "jeux"), "3 jeux");
        assert_eq!(agreed(1, "jeu", "jeux", "détecté"), "1 jeu détecté");
        assert_eq!(agreed(2, "jeu", "jeux", "détecté"), "2 jeux détectés");
    }

    #[test]
    fn suggested_folders_come_with_a_command_safe_to_paste() {
        let found = |folder: &str, files| Suggestion {
            folder: folder.into(),
            pattern: "<home>/Jeu".into(),
            files,
            modified: std::time::SystemTime::now() - std::time::Duration::from_secs(300),
        };
        let game = "steam:700009".parse().unwrap();
        let shown = suggestions(&game, &[found("/jeux/L'Autre $(id)", 3), found("/jeux/b", 1)]);
        let quote = if cfg!(windows) { '"' } else { '\'' };
        let lines: Vec<&str> = shown.lines().skip(1).collect();
        assert_eq!(lines[0], "  /jeux/L'Autre $(id) (3 fichiers modifiés, il y a 5 min)");
        assert_eq!(
            lines[1],
            if cfg!(windows) {
                "    savesync folder steam:700009 <dossier>"
            } else {
                r"    savesync folder steam:700009 '/jeux/L'\''Autre $(id)'"
            }
        );
        assert_eq!(lines[2], "  /jeux/b (1 fichier modifié, il y a 5 min)");
        assert_eq!(
            lines[3],
            format!("    savesync folder steam:700009 {quote}/jeux/b{quote}")
        );
        assert_eq!(quoted("a\nb"), None);
        let trapped = suggestions(&game, &[found("/jeux/a\u{1b}[2J", 1)]);
        assert!(!trapped.contains('\u{1b}') && trapped.ends_with(" <dossier>"));
        assert_eq!(quoted(r"/jeux/x\'; touch y; '").is_none(), !cfg!(windows));
        assert_eq!(quoted("/jeux/fin\\").is_none(), !cfg!(windows));
    }

    #[test]
    fn a_guessed_folder_comes_with_the_command_that_refuses_it() {
        let shown = guessed(&"steam:700009".parse().unwrap(), "/jeux/Studio/*.sav");
        let quote = if cfg!(windows) { '"' } else { '\'' };
        assert!(
            shown.ends_with(&format!(
                "savesync folder steam:700009 --remove {quote}/jeux/Studio/*.sav{quote}"
            )),
            "{shown}"
        );
    }

    #[test]
    fn a_vain_part_does_not_invite_to_play_again() {
        assert!(no_folder(false, true, true).contains("Lancez le jeu depuis Steam,"));
        let vain = no_folder(true, true, true);
        assert!(!vain.contains("Lancez") && vain.contains("ProgramData"));
        assert!(!no_folder(true, true, false).contains("ProgramData"));
    }

    #[test]
    fn restore_wording() {
        assert_eq!(file_counts(1, 2, 3), "1 fichier ajouté, 2 remplacés, 3 identiques");
        assert_eq!(file_counts(0, 1, 0), "1 fichier remplacé");
        assert_eq!(file_counts(0, 0, 2), "2 fichiers identiques");
        assert_eq!(file_counts(0, 0, 0), "aucun fichier");
        assert_eq!(sentence("le jeu est ouvert"), "Le jeu est ouvert.");
        assert_eq!(sentence("écrit ?"), "Écrit ?");
        assert_eq!(
            overview_headline("Tower", &NewDeviceOverview::default()),
            "Le serveur « Tower » a les sauvegardes de 0 jeu : 0 restaurable maintenant."
        );
    }
}
