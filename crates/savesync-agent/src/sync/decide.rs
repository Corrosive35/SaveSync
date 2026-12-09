use savesync_core::SnapshotId;
use savesync_core::snapshot::Entry;

use crate::engine::prepare::same_content;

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
    /// Fichiers d'avant l'installation ou du premier lancement : gardés dans les versions, puis récupération.
    SetAside,
}

/// D'où viennent des fichiers locaux sans version connue ici ; ne compte que si la base manque.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LocalOrigin {
    #[default]
    Unknown,
    OnServer,
    NewHere,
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
}

impl Hold {
    pub fn is_temporary(self) -> bool {
        matches!(
            self,
            Self::Disabled | Self::Running | Self::Queued | Self::Busy | Self::Installing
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
}

pub fn local_side(local: &[Entry], base: Option<&[Entry]>) -> LocalSide {
    if local.is_empty() {
        LocalSide::Empty
    } else if base.is_some_and(|base| same_content(base, local)) {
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
/// `origin` : seulement quand la base manque, dans l'ordre (tête, version gardée, installation neuve).
pub fn decide(
    local: LocalSide,
    server: ServerSide,
    local_is_head: bool,
    reinstalled: bool,
    origin: LocalOrigin,
) -> Decision {
    use LocalSide as L;
    use ServerSide as S;
    match (local, server) {
        (L::Empty, S::SameAsBase) if reinstalled => Decision::Retrieve,
        (L::Empty | L::SameAsBase, S::NoVersion | S::SameAsBase) => Decision::Nothing,
        (L::Changed, S::NoVersion | S::SameAsBase) => Decision::Send,
        (L::Empty | L::SameAsBase, S::Moved) => Decision::Retrieve,
        (L::Changed, S::Moved) if local_is_head => Decision::Adopt,
        (L::Changed, S::Moved) => match origin {
            LocalOrigin::OnServer => Decision::Recover,
            LocalOrigin::NewHere => Decision::SetAside,
            LocalOrigin::Unknown => Decision::BothChanged,
        },
    }
}

pub fn hold(decision: Decision, guards: Guards) -> Option<Hold> {
    if !matches!(decision, Decision::Retrieve | Decision::Recover) {
        return None;
    }
    if guards.steam_cloud {
        Some(Hold::SteamCloud)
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
    } else {
        None
    }
}
