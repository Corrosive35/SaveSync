use savesync_core::SnapshotId;
use savesync_core::snapshot::Entry;

use crate::detect::FileClasses;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSide {
    Empty,
    SameAsBase,
    Changed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerSide {
    NoVersion,
    SameAsBase,
    /// La tête n'est plus la base : le serveur fait foi, quel que soit l'ordre de ses numéros.
    Moved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Nothing,
    Send,
    Retrieve,
    Adopt,
    BothChanged,
    /// Les fichiers d'ici sont une version que le serveur garde : elle devient la base, puis récupération.
    Recover,
    /// Fichiers d'ici sans version connue ici : gardés dans les versions, puis récupération.
    SetAside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Disabled,
    SteamCloud,
    Review,
    Running,
    Queued,
    Busy,
    TooManyFiles,
    /// Rien ne dit s'il est ouvert : une version mise en place pendant la partie serait recouverte.
    Unwatched,
    /// Steam télécharge encore le jeu : un fichier livré par Steam passerait pour une save.
    Installing,
    /// La recherche n'a pas tout lu : des saves sont peut-être là, non vues.
    IncompleteScan,
    /// Suivi ici, et plus aucune save sur le disque : rien n'est remis sans que l'utilisateur le demande.
    Missing,
    /// La version du serveur n'a que des réglages ou des journaux : la prendre retirerait les saves d'ici.
    NoSavesInVersion,
    /// Liaison récente : la question « laquelle continuer ? » n'a pas encore eu de réponse.
    FirstLinkPending,
    /// Partie d'ici héritée d'une version précédente : l'utilisateur choisit laquelle continuer.
    ChoicePending,
    /// Une save vient d'être écrite par autre chose que SaveSync : le jeu, ou un outil, s'en sert peut-être encore.
    RecentWrite,
    /// Un fichier de sauvegarde est ouvert sans partage par un autre programme.
    Locked,
}

impl Hold {
    /// Rien ne la lèvera sans l'utilisateur : la partie d'ici ne peut pas attendre une mise de côté.
    pub fn never_lifts(self) -> bool {
        matches!(self, Self::TooManyFiles | Self::NoSavesInVersion | Self::Review)
    }

    pub fn is_temporary(self) -> bool {
        matches!(
            self,
            Self::Disabled
                | Self::Running
                | Self::Queued
                | Self::Busy
                | Self::Installing
                | Self::IncompleteScan
                | Self::FirstLinkPending
                | Self::RecentWrite
                | Self::Locked
        )
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Guards {
    pub auto_disabled: bool,
    pub steam_cloud: bool,
    pub review: bool,
    pub running: bool,
    pub queued: bool,
    pub unwatched: bool,
    pub incomplete_scan: bool,
    pub missing: bool,
    pub recent_write: bool,
}

/// Seuls les fichiers `Save` comptent : un journal ou un réglage de l'appareil ne fait pas une partie.
pub fn local_side(local: &[Entry], base: Option<&[Entry]>, classes: &FileClasses) -> LocalSide {
    if !classes.has_saves(local) {
        LocalSide::Empty
    } else if base.is_some_and(|base| classes.same_saves(base, local)) {
        LocalSide::SameAsBase
    } else {
        LocalSide::Changed
    }
}

/// Par identifiant seulement : une fusion de jeux renumérote les `seq`, et les dates ne sont jamais fiables.
pub fn server_side(head: Option<SnapshotId>, base: Option<SnapshotId>) -> ServerSide {
    match (head, base) {
        (None, _) => ServerSide::NoVersion,
        (Some(head), Some(base)) if head == base => ServerSide::SameAsBase,
        (Some(_), _) => ServerSide::Moved,
    }
}

/// `local_is_head` n'est regardé que si les deux côtés ont changé : il demande de lire la liste des fichiers de la tête.
/// `reinstalled` : le jeu vient de réapparaître parmi les jeux installés, ses saves sont parties avec sa désinstallation.
/// Sans base, la suite de la table (version gardée, partie jouée ici, mise de côté) demande le serveur : `Syncer`.
pub fn decide(local: LocalSide, server: ServerSide, local_is_head: bool, reinstalled: bool) -> Decision {
    use LocalSide as L;
    use ServerSide as S;
    match (local, server) {
        (L::Empty, S::SameAsBase) if reinstalled => Decision::Retrieve,
        (L::Empty | L::SameAsBase, S::NoVersion | S::SameAsBase) => Decision::Nothing,
        (L::Changed, S::NoVersion | S::SameAsBase) => Decision::Send,
        (L::Empty | L::SameAsBase, S::Moved) => Decision::Retrieve,
        (L::Changed, S::Moved) if local_is_head => Decision::Adopt,
        (L::Changed, S::Moved) => Decision::BothChanged,
    }
}

pub fn hold(decision: Decision, guards: Guards) -> Option<Hold> {
    if !matches!(decision, Decision::Retrieve | Decision::Recover | Decision::SetAside) {
        return None;
    }
    if guards.steam_cloud {
        Some(Hold::SteamCloud)
    } else if guards.missing {
        Some(Hold::Missing)
    } else if guards.incomplete_scan {
        Some(Hold::IncompleteScan)
    } else if guards.review {
        Some(Hold::Review)
    } else if guards.auto_disabled {
        Some(Hold::Disabled)
    } else if guards.queued {
        Some(Hold::Queued)
    } else if guards.running {
        Some(Hold::Running)
    } else if guards.unwatched {
        Some(Hold::Unwatched)
    } else if guards.recent_write {
        Some(Hold::RecentWrite)
    } else {
        None
    }
}
