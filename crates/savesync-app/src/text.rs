use savesync_agent::client::{AddressError, ClientError};
use savesync_agent::restore::{Blocker, RestoreError};
use savesync_agent::state::AsideKind;

pub const APP: &str = "SaveSync";
pub const MENU_OPEN: &str = "Ouvrir SaveSync";
pub const MENU_BACKUP: &str = "Sauvegarder maintenant";
pub const MENU_QUIT: &str = "Quitter";

pub const STATUS_UNLINKED: &str = "Pas encore relié à un serveur";
pub const STATUS_SETUP: &str = "Configuration à terminer";
pub const STATUS_UP_TO_DATE: &str = "Tout est sauvegardé";
pub const STATUS_BUSY: &str = "Sauvegarde en cours…";
pub const STATUS_RETRIEVING: &str = "Récupération en cours…";
pub const STATUS_OFFLINE: &str = "Serveur injoignable";
pub const STATUS_NEEDS_LINK: &str = "Le serveur ne reconnaît plus cet appareil";

pub const NOT_LINKED: &str = "Cet appareil n'est relié à aucun serveur.";
pub const CONNECTING: &str = "Connexion au serveur en cours : réessayez dans un instant.";
pub const TOKEN_MISSING: &str = "L'accès de cet appareil au serveur est introuvable : reliez-le à nouveau.";
pub const NO_SERVER_CHOSEN: &str = "Choisissez d'abord un serveur.";
pub const UNKNOWN_GAME: &str = "Ce jeu n'est pas détecté sur cet appareil.";
pub const PLAN_EXPIRED: &str = "Cet aperçu n'est plus valable : affichez-le à nouveau.";
pub const NOTHING_TO_RESTORE: &str = "Affichez d'abord la liste des jeux à restaurer.";
pub const ALREADY_RUNNING: &str = "Une sauvegarde de tous les jeux est déjà en cours.";
pub const NO_FOLDER: &str = "Aucun dossier de sauvegarde connu pour ce jeu.";
pub const NOT_A_FOLDER: &str = "Ce dossier n'existe pas sur cet appareil.";

pub const VERSION_GONE: &str = "Cette version n'existe plus sur le serveur.";
pub const HEAD_MOVED: &str =
    "Une autre partie vient d'être sauvegardée pour ce jeu : affichez à nouveau la comparaison avant de choisir.";
pub const KEPT: &str = "Partie gardée : c'est maintenant la version actuelle.";
pub const KEPT_AND_PUT_BACK: &str = "Partie gardée et remise en place sur cet appareil.";
pub const KEPT_TO_CHECK: &str = "Partie gardée. Elle contient des fichiers inhabituels pour une sauvegarde : \
     vérifiez-la dans l'aperçu avant de la restaurer sur cet appareil.";
pub const KEPT_ELSEWHERE: &str = "Partie gardée : elle sera mise en place sur cet appareil quand le jeu y sera prêt.";
pub const KEPT_STEAM_CLOUD: &str = "Steam Cloud suit aussi ce jeu : si Steam signale un conflit au prochain \
     lancement, choisissez les fichiers de cet appareil.";

pub fn kept_not_here(reason: &str) -> String {
    format!(
        "Partie gardée sur le serveur, mais pas remise en place sur cet appareil : {reason}. Tant qu'elle n'y est \
         pas, une partie jouée sur cet appareil sera de nouveau à départager."
    )
}

/// Après « Garder celle-ci » : où en est la partie choisie sur cet appareil.
pub fn kept(put_back: bool, not_written: &[Blocker], steam_cloud: bool) -> String {
    let any = |wanted: fn(&Blocker) -> bool| not_written.iter().any(wanted);
    if any(|b| matches!(b, Blocker::UnusualFiles(_) | Blocker::UnknownLocations)) {
        return KEPT_TO_CHECK.into();
    }
    if any(|b| matches!(b, Blocker::NotInstalled | Blocker::PrefixMissing)) {
        return KEPT_ELSEWHERE.into();
    }
    if let Some(blocker) = not_written.first() {
        return kept_not_here(&blocker.to_string());
    }
    let done = if put_back { KEPT_AND_PUT_BACK } else { KEPT };
    if steam_cloud {
        format!("{done} {KEPT_STEAM_CLOUD}")
    } else {
        done.into()
    }
}

pub const LABEL_MAX: usize = 80;

/// La nouvelle version actuelle porte le nom de cet appareil : l'étiquette dit d'où vient la partie.
pub fn kept_label(device: Option<&str>) -> String {
    match device {
        Some(device) => format!("Partie de {} gardée", device.chars().take(50).collect::<String>()),
        None => "Autre partie gardée".into(),
    }
}
pub const LABEL_TOO_LONG: &str = "Étiquette trop longue : 80 caractères au plus.";
pub const LABEL_INVALID: &str = "Cette étiquette n'est pas acceptée par le serveur.";

pub const PICK_FOLDER: &str = "Dossier où le jeu range ses sauvegardes";
pub const CHOOSE_FOLDER_LATER: &str = "Ajouté à la main : choisissez son dossier depuis la liste de vos jeux";

pub fn added(game: &str) -> String {
    format!("« {game} » est ajouté : il sera sauvegardé comme vos autres jeux.")
}

pub fn added_and_saved(game: &str) -> String {
    format!("« {game} » est ajouté et sauvegardé.")
}

pub fn added_offline(game: &str) -> String {
    format!("« {game} » est ajouté : il sera sauvegardé dès le retour du serveur.")
}

pub fn associated(game: &str) -> String {
    format!("Dossier choisi pour « {game} ».")
}

pub fn associated_restored(game: &str) -> String {
    format!("Dossier choisi : la dernière version de « {game} » y est restaurée.")
}

pub fn associated_up_to_date(game: &str) -> String {
    format!("Dossier choisi : il contient déjà la dernière version de « {game} ».")
}

pub fn associated_both(game: &str) -> String {
    format!(
        "Dossier choisi. Il contient déjà une autre partie de « {game} » : les deux seront gardées, \
         vous pourrez choisir laquelle continuer."
    )
}

pub fn associated_later(game: &str) -> String {
    format!(
        "Dossier choisi. La dernière version de « {game} » n'a pas été mise en place automatiquement : \
         restaurez-la depuis sa fiche."
    )
}

pub fn removed(game: &str) -> String {
    format!("« {game} » est retiré de cet appareil. Ses fichiers restent ici et ses versions sur le serveur.")
}

pub const REASON_NO_SAVES: &str = "Aucune sauvegarde trouvée";
pub const REASON_COLLISION: &str = "Deux jeux portent ce nom";
pub const REASON_TOO_MANY: &str = "Trop de fichiers";

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count > 1 { many } else { one })
}

pub fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let mut out: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    };
    if !out.ends_with(['.', '!', '?', '…']) {
        out.push('.');
    }
    out
}

pub fn review(count: usize) -> String {
    format!("{} à vérifier", plural(count, "jeu", "jeux"))
}

pub fn waiting(games: usize) -> String {
    match games {
        0 => "Vos jeux seront sauvegardés dès son retour".into(),
        1 => "1 jeu sera sauvegardé dès son retour".into(),
        n => format!("{n} jeux seront sauvegardés dès son retour"),
    }
}

pub fn tooltip(headline: &str, detail: Option<&str>) -> String {
    match detail {
        Some(detail) => format!("{APP} · {headline}\n{detail}"),
        None => format!("{APP} · {headline}"),
    }
}

pub fn notify_offline(game: &str) -> String {
    format!("« {game} » n'a pas pu être sauvegardé : serveur injoignable, nouvel essai automatique.")
}

pub fn notify_failed(game: &str, error: &str) -> String {
    format!("« {game} » n'a pas pu être sauvegardé : {error}")
}

pub fn notify_first(game: &str, server: &str) -> String {
    format!("Première sauvegarde réussie : « {game} » est sur votre serveur {server}.")
}

pub fn notify_saved(game: &str) -> String {
    format!("« {game} » est sauvegardé.")
}

pub fn notify_retrieved(game: &str, device: Option<&str>) -> String {
    match device {
        Some(device) => format!("« {game} » : partie récupérée depuis {device}."),
        None => format!("« {game} » : partie la plus récente récupérée."),
    }
}

pub fn notify_aside(game: &str, kind: AsideKind, device: Option<&str>) -> String {
    match (kind, device) {
        (AsideKind::Leftovers, Some(device)) => format!(
            "« {game} » : partie récupérée depuis {device}. Les fichiers d'une ancienne installation sont gardés : \
             vous pouvez les reprendre depuis sa fiche."
        ),
        (AsideKind::Leftovers, None) => format!(
            "« {game} » : partie la plus récente récupérée. Les fichiers d'une ancienne installation sont gardés : \
             vous pouvez les reprendre depuis sa fiche."
        ),
        (AsideKind::FirstLaunch, Some(device)) => format!(
            "« {game} » : la partie de {device} vous attend au prochain lancement. Les fichiers de votre premier \
             lancement sont gardés : vous pouvez les reprendre depuis sa fiche."
        ),
        (AsideKind::FirstLaunch, None) => format!(
            "« {game} » : la partie la plus récente vous attend au prochain lancement. Les fichiers de votre premier \
             lancement sont gardés : vous pouvez les reprendre depuis sa fiche."
        ),
    }
}

pub const ASIDE_TAKEN: &str =
    "Fichiers repris et remis en place sur cet appareil. Vos autres appareils les récupéreront à leur tour.";
pub const ASIDE_CLOSE_GAME: &str = "Fermez le jeu pour reprendre ces fichiers.";
pub const ASIDE_NONE: &str = "Aucun fichier de ce jeu n'est gardé sur cet appareil.";
pub const ASIDE_FORGOTTEN: &str = "Copie effacée de cet appareil.";
pub const ASIDE_STILL_IN_VERSIONS: &str = "Ces fichiers restent dans les versions tant que le serveur les garde.";

pub fn aside_forgotten(version_present: bool) -> String {
    if version_present {
        format!("{ASIDE_FORGOTTEN} {ASIDE_STILL_IN_VERSIONS}")
    } else {
        ASIDE_FORGOTTEN.into()
    }
}

pub fn notify_retrieve_failed(game: &str, error: &str) -> String {
    format!("« {game} » n'a pas pu être récupéré : {error}")
}

pub fn notify_conflict(game: &str) -> String {
    format!("Deux parties différentes de « {game} » sont gardées : ouvrez SaveSync pour choisir laquelle garder.")
}

pub const NOTIFY_NEEDS_LINK: &str =
    "Le serveur ne reconnaît plus cet appareil : ouvrez SaveSync pour le relier à nouveau.";

pub fn address_error(error: &AddressError) -> String {
    sentence(&error.to_string())
}

pub fn contact_error(address: &str, error: &ClientError) -> String {
    match error {
        ClientError::IncompatibleApi(_) => format!(
            "Le serveur {address} utilise une version de SaveSync incompatible : mettez à jour l'app ou le serveur."
        ),
        ClientError::Unreachable(_) => format!(
            "Aucun serveur SaveSync ne répond à l'adresse {address}. Vérifiez l'adresse et que le serveur est allumé."
        ),
        other => format!("Le serveur {address} ne répond pas comme un serveur SaveSync ({other})."),
    }
}

pub const FORBIDDEN: &str =
    "Seul l'administrateur du serveur peut faire ce changement, depuis l'interface web du serveur.";
pub const UNPIN_FORBIDDEN: &str = "Seul l'administrateur du serveur peut retirer une épingle posée par un autre \
     appareil, depuis l'interface web du serveur.";

pub fn client_error(error: &ClientError) -> String {
    match error {
        ClientError::Unreachable(_) => "Serveur injoignable : réessayez dans un instant.".into(),
        other if other.is_forbidden() => FORBIDDEN.into(),
        other => sentence(&other.to_string()),
    }
}

pub fn restore_error(error: &RestoreError) -> String {
    match error {
        RestoreError::Client(client) => client_error(client),
        RestoreError::Blocked(blockers) => blockers.iter().map(blocker).collect::<Vec<_>>().join(" "),
        other => sentence(&other.to_string()),
    }
}

pub fn blocker(blocker: &Blocker) -> String {
    match blocker {
        Blocker::GameRunning => "Fermez le jeu avant de restaurer.".into(),
        Blocker::NotInstalled => "Ce jeu n'est pas installé sur cet appareil.".into(),
        Blocker::PrefixMissing => {
            "Lancez le jeu une première fois sur cet appareil, quittez-le, puis réessayez.".into()
        }
        Blocker::SteamCloud => "Steam Cloud remet déjà lui-même les sauvegardes de ce jeu en place.".into(),
        Blocker::KeyCollision => {
            "Deux jeux de cet appareil portent ce nom : impossible de savoir lequel restaurer.".into()
        }
        Blocker::UnusualFiles(_) => {
            "Cette version contient des fichiers inhabituels pour une sauvegarde : elle n'est mise en place qu'après \
             votre vérification."
                .into()
        }
        Blocker::UnknownLocations => {
            "Les dossiers de sauvegarde de ce jeu sont à confirmer : restaurez-le vous-même depuis ses versions.".into()
        }
        other => sentence(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wording() {
        assert_eq!(plural(1, "jeu", "jeux"), "1 jeu");
        assert_eq!(plural(2, "jeu", "jeux"), "2 jeux");
        assert_eq!(sentence("le jeu est ouvert"), "Le jeu est ouvert.");
        assert_eq!(sentence("écrit ?"), "Écrit ?");
        assert_eq!(review(1), "1 jeu à vérifier");
        assert_eq!(waiting(2), "2 jeux seront sauvegardés dès son retour");
        assert_eq!(tooltip("Tout est sauvegardé", None), "SaveSync · Tout est sauvegardé");
        assert_eq!(blocker(&Blocker::GameRunning), "Fermez le jeu avant de restaurer.");
        assert_eq!(kept_label(Some("PC Salon")), "Partie de PC Salon gardée");
        assert!(kept_label(Some(&"x".repeat(300))).chars().count() <= LABEL_MAX);
        assert_eq!(
            notify_offline("Hollow Knight"),
            "« Hollow Knight » n'a pas pu être sauvegardé : serveur injoignable, nouvel essai automatique."
        );
    }

    #[test]
    fn kept_says_whether_the_part_is_here() {
        assert_eq!(
            kept(false, &[], false),
            KEPT,
            "jeu ouvert, fichiers déjà identiques : rien à écrire"
        );
        assert_eq!(kept(true, &[], false), KEPT_AND_PUT_BACK);
        assert_eq!(kept(true, &[], true), format!("{KEPT_AND_PUT_BACK} {KEPT_STEAM_CLOUD}"));
        assert_eq!(kept(false, &[], true), format!("{KEPT} {KEPT_STEAM_CLOUD}"));

        let blocked = kept(false, &[Blocker::LocalChanged], true);
        assert!(
            blocked.starts_with(
                "Partie gardée sur le serveur, mais pas remise en place sur cet appareil : les sauvegardes de cet \
                 appareil ont changé"
            ),
            "{blocked}"
        );
        assert!(
            blocked
                .ends_with("Tant qu'elle n'y est pas, une partie jouée sur cet appareil sera de nouveau à départager.")
        );
        assert!(!blocked.contains(KEPT_STEAM_CLOUD), "la partie gardée n'est pas ici");
        let open_and_more = kept(false, &[Blocker::GameRunning, Blocker::LocalChanged], false);
        assert!(open_and_more.contains("le jeu est ouvert"), "{open_and_more}");

        assert_eq!(kept(false, &[Blocker::UnusualFiles(1)], true), KEPT_TO_CHECK);
        assert_eq!(
            kept(false, &[Blocker::GameRunning, Blocker::UnknownLocations], false),
            KEPT_TO_CHECK
        );
        assert_eq!(kept(false, &[Blocker::PrefixMissing], true), KEPT_ELSEWHERE);
    }
}
