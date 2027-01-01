use savesync_agent::client::{AddressError, ClientError};
use savesync_agent::restore::{Blocker, RestoreError};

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
    if any(|b| matches!(b, Blocker::NotInstalled | Blocker::PrefixNeeded)) {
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
pub const ARCHIVE_LABEL_FIXED: &str =
    "Cette étiquette marque les archives Steam Cloud : elle ne peut être ni donnée ni changée.";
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

pub const MISSING_HIDDEN: &str =
    "Alerte masquée. Elle reviendra si les sauvegardes réapparaissent puis disparaissent à nouveau.";
pub const INCOMPLETE_SCAN: &str = "La recherche des sauvegardes n'a pas pu tout lire sur cet appareil. SaveSync réessaiera \
     bientôt ; en attendant, rien n'est envoyé ni remplacé.";
pub const PLACE_TO_CONFIRM: &str = "Emplacement à confirmer, proposé par un autre de vos appareils.";
pub const PLACE_GONE: &str = "Cet emplacement n'est plus proposé pour ce jeu.";
pub const PLACE_REFUSED: &str = "Cet emplacement n'est plus sauvegardé depuis cet appareil. Rien n'a été supprimé.";
pub const PLACE_CONFIRMED: &str = "Emplacement confirmé : ses fichiers seront sauvegardés avec ce jeu.";
pub const PLACE_RETRIEVED: &str = "Emplacement confirmé : la dernière version y a été mise en place.";
pub const PLACE_BOTH_KEPT: &str = "Emplacement confirmé. Il contient déjà une autre partie de ce jeu : les deux sont gardées, vous pourrez choisir \
     laquelle continuer.";
pub const FOLDER_GONE: &str = "Ce dossier a déjà été retiré de ce jeu.";
pub const FOLDER_WITHDRAWN: &str =
    "Dossier retiré : il n'est plus sauvegardé depuis cet appareil. Rien n'a été supprimé.";
pub const FOLDER_STILL_SAVED: &str = "Votre ajout est retiré, mais SaveSync connaît déjà ce dossier pour ce jeu : il \
     continue d'y sauvegarder les fichiers qu'il reconnaît. Rien n'a été supprimé.";

pub fn folder_empty(game: &str) -> String {
    format!("Dossier choisi pour « {game} » : SaveSync prendra ses sauvegardes dès qu'il y en aura.")
}

pub fn folder_not_saved(game: &str) -> String {
    format!("Dossier choisi, mais « {game} » n'a pas pu être sauvegardé : ouvrez sa fiche pour savoir pourquoi.")
}

pub fn folder_saved(game: &str) -> String {
    format!("Dossier choisi : « {game} » est sauvegardé.")
}

pub fn folder_offline(game: &str) -> String {
    format!("Dossier choisi : « {game} » sera sauvegardé dès le retour du serveur.")
}

pub const RULES_CHANGED: &str = "Sauvegardes trouvées à leur ancien emplacement. Si une mise à jour du jeu les a \
     déplacées, exportez le diagnostic.";
pub const SD_CARD: &str = "la carte SD";
pub const INTERNAL_DRIVE: &str = "le disque interne";

pub fn named_drive(name: &str) -> String {
    format!("le disque « {name} »")
}

pub fn foreign_prefix(found: &str, installed: &str) -> String {
    format!(
        "Des sauvegardes de ce jeu se trouvent sur {found}, mais le jeu est installé sur {installed} et ne les utilise pas."
    )
}

pub const MISSING_SERVER_INTACT: &str = "Vos versions sont intactes sur le serveur.";

pub const REASON_NO_SAVES: &str = "Aucune sauvegarde trouvée";
pub const REASON_SUGGESTED: &str = "Dossier possible trouvé : à vérifier";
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

pub fn notify_prefilled(game: &str, device: Option<&str>) -> String {
    match device {
        Some(device) => format!("Votre partie de {device} est prête pour « {game} »."),
        None => format!("Votre partie la plus récente est prête pour « {game} »."),
    }
}

pub fn notify_restarted(game: &str) -> String {
    format!(
        "« {game} » semble avoir recommencé une partie sur cet appareil. Les deux parties sont gardées : choisissez \
         laquelle continuer."
    )
}

pub fn notify_aside(game: &str, device: Option<&str>) -> String {
    let retrieved = match device {
        Some(device) => format!("partie de {device} récupérée"),
        None => "partie la plus récente récupérée".into(),
    };
    format!(
        "{game} : {retrieved}. Les fichiers qui étaient ici sont gardés : vous pouvez les reprendre depuis sa fiche."
    )
}

pub const CHOICE_HERE: &str =
    "La partie de cet appareil est maintenant la partie à jour. Celle du serveur reste dans les versions.";
pub const CHOICE_SERVER: &str =
    "La partie du serveur a été mise en place. Les fichiers qui étaient ici sont gardés un an.";
pub const CHOICE_BOTH_KEPT: &str = "Rien n'a été remplacé : ce jeu a aussi été joué ici, et les deux parties sont \
     gardées. SaveSync vous demandera laquelle continuer.";
pub const CHOICE_SERVER_LATER: &str = "C'est noté : la partie du serveur sera mise en place dès que possible, jeu \
     fermé. Les fichiers de cet appareil seront gardés un an.";

pub const LAUNCH_STEAM_OPEN: &str = "Steam est encore ouvert : quittez-le (menu Steam, puis Quitter) et réessayez. \
                                     Vos options de lancement n'ont pas changé.";
pub const LAUNCH_STEAM_SLOW: &str = "Steam met du temps à se fermer. L'option de lancement sera ajoutée dès qu'il \
                                     sera fermé. S'il reste ouvert, quittez-le vous-même (menu Steam, puis Quitter).";
pub const LAUNCH_NO_STEAM: &str = "Steam n'a pas été trouvé sur cet appareil. S'il est installé dans un dossier \
                                   inhabituel, indiquez-le dans les réglages, sous « Avancé ».";
pub const LAUNCH_GAME_OPEN: &str = "Un jeu est ouvert : quittez-le, puis réessayez. Steam n'a pas été fermé.";
pub const LAUNCH_NOT_ADDED: &str = "L'option de lancement n'a pas pu être ajoutée à tous vos jeux. SaveSync réessaiera \
                                    quand vous quitterez Steam. Vos jeux démarrent normalement.";
pub const LAUNCH_BUSY: &str = "SaveSync modifie déjà vos options de lancement : réessayez dans un instant.";
pub const LAUNCH_PARTIAL: &str = "Certaines options de lancement n'ont pas pu être retirées. SaveSync réessaiera quand \
                                  Steam sera fermé. D'ici là, vos jeux démarrent normalement.";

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

pub fn notify_missing(game: &str) -> String {
    format!(
        "SaveSync ne trouve plus les sauvegardes de {game} sur cet appareil. Vos versions sont intactes sur le serveur."
    )
}

pub fn notify_suggested(game: &str) -> String {
    format!("SaveSync a peut-être trouvé les sauvegardes de « {game} » : ouvrez l'app pour vérifier.")
}

pub fn notify_stale(game: &str, device: Option<&str>) -> String {
    format!(
        "« {game} » a été joué sans la partie de {}. Les deux parties sont gardées : ouvrez SaveSync pour choisir.",
        device.unwrap_or("votre autre appareil")
    )
}

pub fn notify_launch_retrieving(game: &str, device: Option<&str>) -> String {
    format!(
        "Récupération de la partie de {} avant de lancer « {game} »…",
        device.unwrap_or("votre autre appareil")
    )
}

pub fn notify_launch_failed(game: &str, device: Option<&str>, reason: &str) -> String {
    format!(
        "« {game} » démarre sans la partie de {} : {reason}. Rien n'est perdu.",
        device.unwrap_or("votre autre appareil")
    )
}

pub fn pending_body(reason: &str) -> String {
    format!("{} Elle sera mise en place dès que possible.", sentence(reason))
}

pub fn notify_played_offline(game: &str, device: Option<&str>) -> String {
    format!(
        "« {game} » a été joué ici, serveur injoignable, et aussi sur {}. Les deux parties sont gardées : ouvrez \
         SaveSync pour choisir.",
        device.unwrap_or("un autre appareil")
    )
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
        Blocker::PrefixNeeded => "Elle sera mise en place au premier lancement du jeu.".into(),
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
        assert_eq!(kept(false, &[Blocker::PrefixNeeded], true), KEPT_ELSEWHERE);
    }
}
