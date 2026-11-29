use savesync_agent::engine::{BackupOutcome, SentVersion, SkipReason};
use savesync_core::{SnapshotReason, UnixMillis};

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
    }
}

pub const NOT_FOUND_HELP: &str = "Aucun serveur trouvé. Vérifiez que :
  • le serveur est allumé ;
  • cet appareil est sur le même réseau que lui ;
  • aucun VPN ni réseau invité ne les sépare.
Vous pouvez aussi indiquer son adresse : savesync link 192.168.1.20 (ou son nom, par exemple tower).";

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
}
