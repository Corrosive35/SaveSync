//! Dossier de sauvegarde choisi à la main pour un jeu déjà détecté : le jeu garde sa clé et sa surveillance.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use savesync_core::save_location::{PatternError, SavePattern};
use savesync_core::{GameKey, LogicalPath, RootToken};
use thiserror::Error;

use super::classes::Pattern;
use super::host::real_path;
use super::shared::{folder_pattern, probe, refusal, remember_choice};
use super::{Confidence, DetectedGame, GameSource, Host, KnownSource, SaveFile, SaveLocation, glob};
use crate::custom::{self, CustomError};
use crate::engine::watch::too_broad;
use crate::state::{LocalState, StateError};

pub const PREVIEW_NAMES: usize = 5;
/// Le temps d'un envoi ordinaire ; au-delà, l'utilisateur réessaie plutôt que d'attendre sans savoir.
pub const REFUSE_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum ChosenError {
    #[error(transparent)]
    State(#[from] StateError),
    #[error(transparent)]
    Folder(#[from] CustomError),
    #[error("ce jeu a été ajouté à la main : son dossier est déjà choisi")]
    AddedByHand,
    #[error("deux jeux de cet appareil portent ce nom : SaveSync ne sait pas lequel utilise ce dossier")]
    KeyCollision,
    #[error("ce dossier est déjà sauvegardé pour ce jeu")]
    AlreadyFollowed,
    #[error(
        "SaveSync ne saurait pas retrouver ce dossier sur vos autres appareils. Choisissez-en un dans vos dossiers \
         personnels ou dans celui du jeu, ou utilisez « Ajouter un jeu » pour le sauvegarder à part"
    )]
    Unshareable,
    #[error(
        "ce dossier peut contenir des mots de passe ou des réglages propres à cet appareil : il ne peut pas être \
         sauvegardé"
    )]
    Sensitive,
    #[error("une sauvegarde de ce jeu est en cours : réessayez dans un instant")]
    Busy,
    #[error("ce dossier contient trop de fichiers : choisissez, à l'intérieur, celui où le jeu range ses sauvegardes")]
    TooManyFiles,
}

/// Aperçu avant confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChosenFolder {
    pub folder: PathBuf,
    pub pattern: String,
    pub files: usize,
    pub size: u64,
    pub newest: Option<SystemTime>,
    /// Les plus récents d'abord, relatifs au dossier.
    pub names: Vec<String>,
}

pub fn check(
    state: &LocalState,
    host: &Host,
    games: &[DetectedGame],
    game: &DetectedGame,
    folder: &Path,
) -> Result<ChosenFolder, ChosenError> {
    if game.source == GameSource::Manual {
        return Err(ChosenError::AddedByHand);
    }
    if game.key_collision {
        return Err(ChosenError::KeyCollision);
    }
    let folder = custom::check_folder(host, state, folder)?;
    let logical = locate(game, host, &folder)?;
    let pattern = pattern_of(&logical)?;
    let parsed = Pattern::parse(pattern.as_str()).ok_or(ChosenError::Unshareable)?;
    if pattern.is_sensitive() {
        return Err(ChosenError::Sensitive);
    }
    if refusal(&pattern, &parsed, &game.environments(host), host).is_some() {
        return Err(CustomError::TooBroad.into());
    }
    // Trop de fichiers : rien n'est sauvegardé, même ce qui est déjà trouvé peut être choisi.
    if !game.truncated {
        let mut own = game.shared.chosen.iter().filter_map(|text| Pattern::parse(text));
        let shared = state.shared_of(&game.key)?;
        let mut withdrawn = shared.withdrawn.iter().filter_map(|text| Pattern::parse(text));
        let mut declined = shared.declined.iter().filter_map(|text| Pattern::parse(text));
        let again = withdrawn
            .any(|p| parsed.covers(&p) || p.folder(false).is_some_and(|folder| folder.covers(&parsed)))
            || declined.any(|p| parsed.covers(&p));
        let ruled = game.classes.save_rules().iter().any(|rule| rule.covers(&parsed));
        if own.any(|p| p.covers(&parsed)) || (ruled || !again) && follows(game, host, &folder) {
            return Err(ChosenError::AlreadyFollowed);
        }
    }
    ensure_free(state, host, games, Some(&game.key), &folder)?;

    let mut found = probe(game, &parsed, host).ok_or(ChosenError::TooManyFiles)?;
    found.sort_by_key(|f| std::cmp::Reverse(f.modified.unwrap_or(SystemTime::UNIX_EPOCH)));
    let depth = logical.components().count();
    let names = found
        .iter()
        .take(PREVIEW_NAMES)
        .map(|f| f.logical.components().skip(depth).collect::<Vec<_>>().join("/"))
        .collect();
    Ok(ChosenFolder {
        folder,
        pattern: pattern.as_str().to_owned(),
        files: found.len(),
        size: found.iter().map(|f| f.size).sum(),
        newest: found.first().and_then(|f| f.modified),
        names,
    })
}

/// Deux jeux sur un même dossier se disputeraient deux historiques.
pub(crate) fn ensure_free(
    state: &LocalState,
    host: &Host,
    games: &[DetectedGame],
    except: Option<&GameKey>,
    folder: &Path,
) -> Result<(), CustomError> {
    custom::ensure_unused(&custom::list(state)?, folder, except)?;
    ensure_unowned(games, |g| {
        Some(&g.key) != except && (follows(g, host, folder) || has_files_in(g, host, folder))
    })
}

/// Pour un jeu ajouté à la main : un dossier seulement déduit pour un autre jeu lui revient.
pub(crate) fn ensure_unsettled(host: &Host, games: &[DetectedGame], folder: &Path) -> Result<(), CustomError> {
    ensure_unowned(games, |g| settled_in(g, host, folder))
}

/// Un jeu détecté dont rien n'est sauvegardé (nom en double, trop de fichiers) ne retient pas ses dossiers.
pub(super) fn ensure_unowned(games: &[DetectedGame], owns: impl Fn(&DetectedGame) -> bool) -> Result<(), CustomError> {
    let owner = games
        .iter()
        .filter(|g| g.source != GameSource::Manual && !g.key_collision && !g.truncated)
        .find(|g| owns(g));
    match owner {
        Some(owner) => Err(CustomError::AlreadyUsed(owner.name.clone())),
        None => Ok(()),
    }
}

/// `replacing` : la déduction que ce dossier remplace, refusée à son motif exact sauf s'il la contient.
pub fn choose(
    state: &LocalState,
    host: &Host,
    games: &[DetectedGame],
    game: &DetectedGame,
    folder: &Path,
    replacing: Option<&str>,
) -> Result<ChosenFolder, ChosenError> {
    let chosen = check(state, host, games, game, folder)?;
    let parsed = Pattern::parse(&chosen.pattern);
    if game.truncated {
        state.update_shared(&game.key, |shared| shared.only_chosen = true)?;
        narrow(state, &game.key, parsed.as_ref())?;
    }
    remember_choice(state, &game.key, &chosen.pattern)?;
    let covered =
        |text: &str| Pattern::parse(text).is_some_and(|old| parsed.as_ref().is_some_and(|new| new.covers(&old)));
    let replaced = replacing
        .filter(|text| !covered(text) && game.shared.to_confirm.iter().any(|p| p.pattern == *text))
        .map(str::to_owned);
    state.update_shared(&game.key, |shared| {
        shared.withdrawn.retain(|text| !covered(text));
        shared.declined.retain(|text| !covered(text));
        if let Some(pattern) = replaced {
            shared.followed.remove(&pattern);
            shared.declined.insert(pattern);
        }
    })?;
    Ok(chosen)
}

/// Un dossier choisi plus tôt qui contient aussi celui-ci garderait le jeu au-dessus de la limite.
fn narrow(state: &LocalState, game: &GameKey, chosen: Option<&Pattern>) -> Result<(), StateError> {
    let known = state.known_locations()?.remove(game).unwrap_or_default();
    let (replaced, known): (Vec<_>, Vec<_>) = known.into_iter().partition(|k| {
        k.source == KnownSource::User
            && Pattern::parse(&k.pattern).is_some_and(|old| chosen.is_some_and(|new| old.covers(new) && old != *new))
    });
    if replaced.is_empty() {
        return Ok(());
    }
    state.update_shared(game, |shared| {
        for old in replaced {
            shared.followed.remove(&old.pattern);
            shared.withdrawn.insert(old.pattern);
        }
    })?;
    state.set_known_locations(game, &known)
}

/// Sur cet appareil seulement : les fichiers restent, et les versions gardent leur contenu.
pub fn withdraw(state: &LocalState, game: &GameKey, pattern: &str) -> Result<bool, StateError> {
    let mut known = state.known_locations()?.remove(game).unwrap_or_default();
    let count = known.len();
    known.retain(|k| !(k.source == KnownSource::User && k.pattern == pattern));
    if known.len() == count {
        return Ok(false);
    }
    // Noté avant : sans cette marque, les fichiers du dossier passeraient pour supprimés.
    state.update_shared(game, |shared| {
        shared.followed.remove(pattern);
        shared.withdrawn.insert(pattern.to_owned());
        shared.only_chosen &= known.iter().any(|k| k.source == KnownSource::User);
    })?;
    state.set_known_locations(game, &known)?;
    Ok(true)
}

/// Refuser un emplacement déduit sur cet appareil, à son motif exact : plus suivi, plus envoyé, plus proposé. Les
/// fichiers restent sur le disque, dans les versions déjà faites et dans la file ; leur absence ne passe pas pour une
/// suppression. Faux s'il n'est plus à confirmer. Le choisir plus tard à la main lève le refus.
pub async fn refuse(state: &LocalState, game: &DetectedGame, pattern: &str) -> Result<bool, ChosenError> {
    refuse_within(state, game, pattern, REFUSE_WAIT).await
}

async fn refuse_within(
    state: &LocalState,
    game: &DetectedGame,
    pattern: &str,
    wait: Duration,
) -> Result<bool, ChosenError> {
    if !game.shared.to_confirm.iter().any(|p| p.pattern == pattern) {
        return Ok(false);
    }
    // Une sauvegarde en cours part de la liste d'avant : le refus attend qu'elle finisse.
    let Some(_lock) = state.lock_game_within(&game.key, wait).await? else {
        return Err(ChosenError::Busy);
    };
    state.update_shared(&game.key, |shared| {
        shared.followed.remove(pattern);
        shared.declined.insert(pattern.to_owned());
    })?;
    Ok(true)
}

/// Le chemin logique du dossier ; le prefix d'un autre jeu ou le dossier de Steam ne valent que sur cet appareil.
pub(super) fn locate(game: &DetectedGame, host: &Host, folder: &Path) -> Result<LogicalPath, ChosenError> {
    for env in game.environments(host) {
        let env = env.canonical();
        if env.root_dirs().any(|root| root.starts_with(folder)) {
            return Err(CustomError::TooBroad.into());
        }
        let Ok(logical) = env.to_logical(folder) else {
            continue;
        };
        let elsewhere = *logical.root() == RootToken::Root
            || logical.components().any(|c| {
                ["drive_c", "compatdata"]
                    .iter()
                    .any(|name| c.eq_ignore_ascii_case(name))
            });
        if !elsewhere {
            return Ok(logical);
        }
    }
    Err(ChosenError::Unshareable)
}

fn pattern_of(folder: &LogicalPath) -> Result<SavePattern, ChosenError> {
    let mut parts: Vec<String> = folder
        .components()
        .map(|name| name.chars().map(glob::plain_char).collect())
        .collect();
    // Un nom qui a un joker ne désigne plus tout le dossier à lui seul.
    if parts.last().is_some_and(|last| glob::has_wildcards(last)) {
        parts.push("**".into());
    }
    SavePattern::parse(&format!("{}/{}", folder.root(), parts.join("/"))).map_err(|error| match error {
        PatternError::TooBroad => CustomError::TooBroad.into(),
        _ => ChosenError::Unshareable,
    })
}

fn canonical(location: &SaveLocation) -> SaveLocation {
    SaveLocation {
        root: real_path(&location.root).unwrap_or_else(|_| location.root.clone()),
        ..location.clone()
    }
}

/// Les règles posées sur un dossier commun à beaucoup de programmes n'en réservent pas le contenu à un jeu.
fn own_locations<'g>(game: &'g DetectedGame, host: &'g Host) -> impl Iterator<Item = SaveLocation> + 'g {
    let envs = game.environments(host);
    game.save_locations
        .iter()
        .filter(move |location| !location.on_shared_root(&envs) && !too_broad(&fixed_dir(location), host))
        .map(canonical)
}

fn fixed_dir(location: &SaveLocation) -> PathBuf {
    let mut dir = location.root.clone();
    dir.extend(location.pattern.iter().map_while(|part| glob::literal_name(part)));
    dir
}

pub(super) fn follows(game: &DetectedGame, host: &Host, folder: &Path) -> bool {
    own_locations(game, host).any(|location| location.contains(folder))
}

pub(super) fn has_files_in(game: &DetectedGame, host: &Host, folder: &Path) -> bool {
    files_in(game.files.iter(), folder) || own_locations(game, host).any(|location| located_in(&location, folder))
}

/// Comme `follows` ou `has_files_in`, sans ce qui n'est que déduit : ni fichiers, ni noms gardés d'une version connue.
fn settled_in(game: &DetectedGame, host: &Host, folder: &Path) -> bool {
    let envs: Vec<_> = game.environments(host).iter().map(|env| env.canonical()).collect();
    // Une racine du jeu, ou un dossier qui en contient une, ne couvre pas ses fichiers : la déduction les garderait.
    let left = folder_pattern(&envs, folder);
    let stays = |path: &LogicalPath| game.classes.settled(path) || !left.as_ref().is_some_and(|p| p.matches(path));
    let files = game.files.iter();
    files_in(
        files.filter(|f| f.origin == Confidence::Manifest || stays(&f.logical)),
        folder,
    ) || own_locations(game, host)
        .filter(|location| {
            let dir = fixed_dir(location);
            let logical = || envs.iter().find_map(|env| env.to_logical(&dir).ok());
            !dir.is_file() || logical().is_none_or(|path| stays(&path))
        })
        .any(|location| location.contains(folder) || located_in(&location, folder))
}

fn files_in<'g>(files: impl Iterator<Item = &'g SaveFile>, folder: &Path) -> bool {
    let parents: BTreeSet<&Path> = files.filter_map(|f| f.path.parent()).collect();
    parents
        .into_iter()
        .any(|dir| real_path(dir).is_ok_and(|dir| dir.starts_with(folder)))
}

fn located_in(location: &SaveLocation, folder: &Path) -> bool {
    let dir = fixed_dir(location);
    dir.starts_with(folder) && dir.exists()
}

#[cfg(test)]
mod tests;
