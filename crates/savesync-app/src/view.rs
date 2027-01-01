use std::collections::{BTreeMap, BTreeSet};
use std::path::{MAIN_SEPARATOR_STR, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use savesync_agent::custom;
use savesync_agent::detect::observed::Suggestion;
use savesync_agent::detect::shared::shown;
use savesync_agent::detect::{Confidence, DetectedGame, FileClass, GameSource, Host, Presence};
use savesync_agent::registry;
use savesync_agent::restore::{Blocker, FileAction, NewDeviceOverview, OverviewStatus, RestorePlan, UnusualReason};
use savesync_agent::state::{Retrieval, SetAside};
use savesync_agent::sync::ReviewSides;
use savesync_core::api::{GameSummary, SnapshotSummary};
use savesync_core::game_key::GameKeyKind;
use savesync_core::{GameKey, RootToken, SnapshotId, SnapshotReason};
use serde::Serialize;

use crate::text;

pub const MAX_LISTED_FILES: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerChoice {
    pub index: usize,
    pub name: String,
    pub address: String,
    pub linked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundServer {
    pub name: String,
    pub address: String,
    pub device_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingView {
    pub code: String,
    pub device_name: String,
    pub server_name: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum PairingResult {
    Approved { server_name: String },
    Rejected,
    Expired,
    Failed { message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RowState {
    Busy,
    Error,
    Review,
    Queued,
    /// Une partie plus récente attend de pouvoir être mise en place.
    Pending,
    Ok,
    New,
    /// Avait des saves ici, n'en a plus : jamais retiré de la liste en silence.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameRow {
    pub key: String,
    pub name: String,
    pub state: RowState,
    pub last_backup_ms: Option<i64>,
    pub message: Option<String>,
    pub retrieved: Option<RetrievedView>,
    pub last_seen_ms: Option<i64>,
    pub pending_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetrievedView {
    pub device_name: Option<String>,
    pub at_ms: i64,
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UntrackedRow {
    pub key: String,
    pub name: String,
    pub reason: String,
    pub can_choose: bool,
    pub suggested: bool,
}

/// Jeu ajouté à la main sur un autre appareil : son dossier reste à choisir ici.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AssociateRow {
    pub key: String,
    pub name: String,
    pub device_name: Option<String>,
    pub last_backup_ms: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardView {
    pub games: Vec<GameRow>,
    pub untracked: Vec<UntrackedRow>,
    pub to_associate: Vec<AssociateRow>,
    pub scanned: bool,
}

#[derive(Debug, Clone, Default)]
pub struct GameFacts {
    pub busy: BTreeSet<GameKey>,
    pub errors: BTreeMap<GameKey, String>,
    pub queued: BTreeSet<GameKey>,
    pub local_heads: BTreeMap<GameKey, i64>,
    pub retrievals: BTreeMap<GameKey, Retrieval>,
    /// Présence des saves sur cet appareil, scan après scan.
    pub presence: BTreeMap<GameKey, Presence>,
    pub pending: BTreeMap<GameKey, (Option<String>, String)>,
    /// Un dossier trouvé pendant une partie est à vérifier.
    pub suggested: BTreeSet<GameKey>,
}

/// Seulement tant que la version récupérée est encore l'actuelle : sinon le message serait trompeur.
pub fn retrieved_view(game: &GameKey, server: Option<&GameSummary>, facts: &GameFacts) -> Option<RetrievedView> {
    let retrieval = facts.retrievals.get(game)?;
    let head = server?.head.as_ref()?;
    (head.id == retrieval.snapshot_id).then(|| RetrievedView {
        device_name: retrieval.device_name.clone(),
        at_ms: retrieval.at_ms.0,
        seq: retrieval.seq,
    })
}

/// Suivi ici (une base ou des saves déjà vues) : jamais rangé parmi les jeux non suivis tant qu'il est installé.
pub fn tracked_here(game: &DetectedGame, facts: &GameFacts) -> bool {
    game.installed
        && game.source != GameSource::Manual
        && !game.shared.released
        && (facts.local_heads.contains_key(&game.key)
            || facts.presence.get(&game.key).is_some_and(|p| p.last_seen_ms.is_some()))
}

/// Plus aucune save depuis deux scans, alerte non masquée.
pub fn missing(game: &DetectedGame, facts: &GameFacts) -> bool {
    facts
        .presence
        .get(&game.key)
        .is_some_and(|p| !p.hidden && p.missing(game, facts.local_heads.contains_key(&game.key)))
}

pub fn last_seen(game: &DetectedGame, facts: &GameFacts) -> Option<i64> {
    if !game.foreign_prefixes.is_empty() {
        return None;
    }
    facts.presence.get(&game.key).and_then(|p| p.last_seen_ms)
}

/// Les règles du moment ne trouvent plus rien : seules les saves retrouvées à leur ancien emplacement restent.
pub fn rules_changed(game: &DetectedGame) -> bool {
    if game.incomplete {
        return false;
    }
    let mut saves = game
        .files
        .iter()
        .filter(|f| game.classes.class(&f.logical) == FileClass::Save)
        .peekable();
    saves.peek().is_some() && saves.all(|f| f.origin == Confidence::Remembered)
}

/// Comme Steam nomme ses supports : la carte SD, sinon le nom du disque.
pub fn support_name(path: &Path) -> String {
    let parts: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let after = |at: usize| parts.get(at).cloned();
    // `/run/media/<utilisateur>/<nom>` et `/media/<utilisateur>/<nom>`, sauf la carte SD du Steam Deck.
    let name = if let Some(at) = parts.windows(2).position(|w| w[0] == "run" && w[1] == "media") {
        match after(at + 2) {
            Some(first) if first.starts_with("mmcblk") => Some(first),
            _ => after(at + 3),
        }
    } else if let Some(at) = parts.iter().position(|p| p == "media") {
        after(at + 2).or_else(|| after(at + 1))
    } else if let Some(at) = parts.iter().position(|p| p == "mnt") {
        after(at + 1)
    } else {
        None
    };
    match name {
        Some(name) if name.starts_with("mmcblk") => text::SD_CARD.to_owned(),
        Some(name) => text::named_drive(&name),
        None => text::INTERNAL_DRIVE.to_owned(),
    }
}

pub fn foreign_text(game: &DetectedGame) -> Option<String> {
    let found = game.foreign_prefixes.first()?;
    let installed = game
        .proton_prefix
        .as_deref()
        .map_or_else(|| text::INTERNAL_DRIVE.to_owned(), support_name);
    Some(text::foreign_prefix(&support_name(found), &installed))
}

pub fn missing_text(server: Option<&GameSummary>) -> Option<String> {
    server
        .and_then(|s| s.head.as_ref())
        .map(|_| text::MISSING_SERVER_INTACT.to_owned())
}

pub fn untracked_reason(game: &DetectedGame) -> Option<&'static str> {
    if game.key_collision {
        Some(text::REASON_COLLISION)
    } else if game.truncated {
        Some(text::REASON_TOO_MANY)
    } else if game.files.is_empty()
        && game.source != GameSource::Manual
        && game.shared.to_confirm.is_empty()
        && game.shared.chosen.is_empty()
    {
        Some(text::REASON_NO_SAVES)
    } else {
        None
    }
}

pub fn untracked_text(game: &DetectedGame, suggested: bool) -> Option<&'static str> {
    untracked_reason(game).map(|reason| if suggested { text::REASON_SUGGESTED } else { reason })
}

pub fn can_choose_folder(game: &DetectedGame) -> bool {
    game.source != GameSource::Manual && !game.key_collision
}

pub fn server_game<'a>(server: &'a [GameSummary], game: &GameKey) -> Option<&'a GameSummary> {
    server.iter().find(|s| &s.key == game || s.aliases.contains(game))
}

/// Aussi sous une autre clé du même jeu, tant que le serveur ne la connaît pas encore comme alias.
pub fn server_game_for<'a>(server: &'a [GameSummary], game: &DetectedGame) -> Option<&'a GameSummary> {
    server_game(server, &game.key).or_else(|| server.iter().find(|s| game.aliases.contains(&s.key)))
}

pub fn row_state(
    game: &DetectedGame,
    server: Option<&GameSummary>,
    facts: &GameFacts,
) -> (RowState, Option<i64>, Option<String>) {
    let last = server
        .and_then(|s| s.head.as_ref())
        .map(|h| h.created_at_ms.0)
        .or_else(|| facts.local_heads.get(&game.key).copied());
    if facts.busy.contains(&game.key) {
        return (RowState::Busy, last, None);
    }
    if let Some(error) = facts.errors.get(&game.key) {
        return (RowState::Error, last, Some(text::sentence(error)));
    }
    if server.is_some_and(|s| s.needs_review) {
        return (RowState::Review, last, None);
    }
    if facts.queued.contains(&game.key) {
        return (RowState::Queued, last, None);
    }
    if let Some((_, reason)) = facts.pending.get(&game.key) {
        return (RowState::Pending, last, Some(text::pending_body(reason)));
    }
    if missing(game, facts) {
        let message = foreign_text(game).or_else(|| missing_text(server));
        return (RowState::Missing, last, message);
    }
    let note = if game.shared.to_confirm.iter().any(|p| p.added_by.is_some()) {
        Some(text::PLACE_TO_CONFIRM.to_owned())
    } else if facts.suggested.contains(&game.key) {
        Some(text::REASON_SUGGESTED.to_owned())
    } else {
        rules_changed(game).then(|| text::RULES_CHANGED.to_owned())
    };
    match last {
        Some(_) => (RowState::Ok, last, note),
        None => (RowState::New, None, note),
    }
}

pub fn dashboard(games: &[DetectedGame], server: &[GameSummary], facts: &GameFacts) -> DashboardView {
    let mut view = DashboardView {
        scanned: true,
        ..DashboardView::default()
    };
    for game in games {
        let summary = server_game_for(server, game);
        let suggested = facts.suggested.contains(&game.key);
        if let Some(reason) = untracked_text(game, suggested)
            && !tracked_here(game, facts)
        {
            view.untracked.push(UntrackedRow {
                key: game.key.to_string(),
                name: game.name.clone(),
                reason: reason.into(),
                can_choose: can_choose_folder(game),
                suggested,
            });
            continue;
        }
        let (state, last_backup_ms, message) = row_state(game, summary, facts);
        view.games.push(GameRow {
            key: game.key.to_string(),
            name: game.name.clone(),
            state,
            last_backup_ms,
            message,
            retrieved: retrieved_view(&game.key, summary, facts),
            last_seen_ms: (state == RowState::Missing).then(|| last_seen(game, facts)).flatten(),
            pending_from: (state == RowState::Pending)
                .then(|| facts.pending.get(&game.key).and_then(|p| p.0.clone()))
                .flatten(),
        });
    }
    view.untracked.sort_by_key(|row| !row.suggested);
    view.to_associate = custom::waiting(server, games)
        .into_iter()
        .map(|s| AssociateRow {
            key: s.key.to_string(),
            name: s.name.clone(),
            device_name: s.head.as_ref().and_then(|h| h.device_name.clone()),
            last_backup_ms: s.head.as_ref().map(|h| h.created_at_ms.0),
        })
        .collect();
    view.to_associate.sort_by_key(|row| row.name.to_lowercase());
    view.games.sort_by(|a, b| {
        let calm = |r: &GameRow| !matches!(r.state, RowState::Error | RowState::Review | RowState::Missing);
        calm(a)
            .cmp(&calm(b))
            .then_with(|| b.last_backup_ms.cmp(&a.last_backup_ms))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    view
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionView {
    pub id: String,
    pub seq: u64,
    pub created_at_ms: i64,
    /// Heure de l'appareil quand la partie a été copiée : utile pour départager deux parties jouées hors ligne.
    pub captured_at_ms: i64,
    pub device_name: Option<String>,
    pub reason: &'static str,
    pub pinned: bool,
    pub label: Option<String>,
    /// Son étiquette marque l'archive : ni renommée ni donnée à une autre version.
    pub archive: bool,
    pub file_count: u64,
    pub total_size: u64,
    pub current: bool,
}

pub fn reason_code(reason: SnapshotReason) -> &'static str {
    match reason {
        SnapshotReason::Auto => "auto",
        SnapshotReason::Manual => "manual",
        SnapshotReason::Conflict => "conflict",
        SnapshotReason::PreRestore => "pre_restore",
        SnapshotReason::Unknown => "other",
    }
}

pub fn version_view(snapshot: &SnapshotSummary, head: Option<&SnapshotId>) -> VersionView {
    VersionView {
        id: snapshot.id.to_string(),
        seq: snapshot.seq,
        created_at_ms: snapshot.created_at_ms.0,
        captured_at_ms: snapshot.captured_at_ms.0,
        device_name: snapshot.device_name.clone(),
        reason: reason_code(snapshot.reason),
        pinned: snapshot.pinned,
        label: snapshot.label.clone(),
        archive: savesync_agent::engine::is_archive_version(snapshot),
        file_count: snapshot.file_count,
        total_size: snapshot.total_size,
        current: head == Some(&snapshot.id),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocationView {
    pub logical: String,
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceView {
    pub pattern: String,
    pub path: String,
    /// `None` : trouvé par déduction sur cet appareil, ou appareil retiré du serveur.
    pub device_name: Option<String>,
    pub found_here: bool,
}

pub fn places_to_confirm(game: &DetectedGame, host: &Host, versions: &[SnapshotSummary]) -> Vec<PlaceView> {
    game.shared
        .to_confirm
        .iter()
        .map(|place| PlaceView {
            pattern: place.pattern.clone(),
            path: place.shown(game, host),
            device_name: place.added_by.and_then(|id| {
                let version = versions.iter().find(|v| v.device == id)?;
                version.device_name.clone()
            }),
            found_here: place.found_here,
        })
        .collect()
}

/// Dossier choisi ou confirmé ici, qui peut être retiré.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChosenView {
    pub pattern: String,
    pub path: String,
    /// Sauvegardé même une fois retiré : SaveSync le connaît déjà pour ce jeu.
    pub kept: bool,
}

/// Écartés ici, mais connus depuis de SaveSync : le manifeste l'emporte sur un refus.
pub fn resumed_places(game: &DetectedGame, host: &Host) -> Vec<String> {
    game.shared
        .kept
        .iter()
        .filter(|pattern| !game.shared.chosen.contains(pattern))
        .map(|pattern| shown(pattern, game, host))
        .collect()
}

pub fn chosen_folders(game: &DetectedGame, host: &Host) -> Vec<ChosenView> {
    game.shared
        .chosen
        .iter()
        .map(|pattern| ChosenView {
            pattern: pattern.clone(),
            path: shown(pattern, game, host),
            kept: game.shared.kept.contains(pattern),
        })
        .collect()
}

/// Ce qui sera sauvegardé si ce dossier est choisi. Rien n'est encore enregistré.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderPreviewView {
    pub folder: String,
    pub files: usize,
    pub size: u64,
    pub names: Vec<String>,
    pub newest_ms: Option<i64>,
    /// Le serveur a déjà une version de ce jeu.
    pub on_server: bool,
    /// Le jeu avait trop de fichiers : ce dossier prend la place de ce qui était trouvé.
    pub replaces: bool,
}

pub fn unix_ms(at: SystemTime) -> Option<i64> {
    let since = at.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(since.as_millis()).ok()
}

/// Dossier modifié pendant que le jeu était ouvert.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionView {
    pub folder: String,
    pub short: String,
    pub files: usize,
    pub modified_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionsView {
    pub folders: Vec<SuggestionView>,
    /// La prochaine partie de ce jeu sera observée.
    pub watched: bool,
    /// La dernière partie l'a été, sans rien à proposer.
    pub found_nothing: bool,
    pub from_steam: bool,
    /// Le jeu range ses fichiers comme sous Windows, Proton compris.
    pub windows: bool,
}

pub fn suggestion_views(game: &DetectedGame, found: &[Suggestion]) -> Vec<SuggestionView> {
    let shorts: Vec<Option<String>> = found.iter().map(|s| short_folder(game, s)).collect();
    found
        .iter()
        .zip(&shorts)
        .map(|(suggestion, short)| {
            let folder = suggestion.folder.display().to_string();
            let unique = shorts.iter().filter(|other| *other == short).count() == 1;
            SuggestionView {
                short: short.clone().filter(|_| unique).unwrap_or_else(|| folder.clone()),
                folder,
                files: suggestion.files,
                modified_ms: unix_ms(suggestion.modified),
            }
        })
        .collect()
}

/// Sans le dossier personnel, ni celui de Proton, ni AppData. Le motif dit où commence le reste ; ses noms sont lus
/// dans le vrai chemin.
fn short_folder(game: &DetectedGame, suggestion: &Suggestion) -> Option<String> {
    let mut pattern = suggestion.pattern.split('/');
    let root = pattern.next()?.strip_prefix('<')?.strip_suffix('>')?;
    let label = match RootToken::from_name(root).ok()? {
        RootToken::Home
        | RootToken::WinAppData
        | RootToken::WinLocalAppData
        | RootToken::WinLocalAppDataLow
        | RootToken::XdgData
        | RootToken::XdgConfig => None,
        RootToken::WinDocuments => Some("Documents".to_owned()),
        RootToken::WinPublic => Some("Public".to_owned()),
        RootToken::WinProgramData => Some("ProgramData".to_owned()),
        RootToken::Base => Some(game.install_dir.as_deref()?.file_name()?.to_string_lossy().into_owned()),
        _ => return None,
    };
    let names: Vec<String> = suggestion
        .folder
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    let rest = &names[names.len().checked_sub(pattern.count())?..];
    let parts: Vec<String> = label.into_iter().chain(rest.iter().cloned()).collect();
    (!parts.is_empty()).then(|| parts.join(MAIN_SEPARATOR_STR))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRestoreView {
    pub created_at_ms: i64,
    pub version_seq: Option<u64>,
    pub finished: bool,
    pub retrieved_from: Option<String>,
    pub retrieved: bool,
    /// Copie faite par une mise de côté : « Reprendre » la remplace, pas l'annulation.
    pub aside: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AsideView {
    /// Appareil de la partie mise en place à la place des fichiers d'ici.
    pub from_device: Option<String>,
    pub files_modified_ms: Option<i64>,
    pub until_ms: i64,
    pub version_id: Option<String>,
    pub version_seq: u64,
    pub copy_present: bool,
    pub copy_size: Option<u64>,
    /// `None` : serveur injoignable.
    pub version_present: Option<bool>,
    pub game_running: bool,
}

/// Visible tant que la copie ou la version existe, jusqu'à l'échéance ; l'étiquette de la version n'est jamais lue.
pub fn aside_view(
    aside: &SetAside,
    from_device: Option<String>,
    copy_size: Option<u64>,
    version_present: Option<bool>,
    game_running: bool,
    now_ms: i64,
) -> Option<AsideView> {
    if now_ms >= aside.until_ms || copy_size.is_none() && version_present != Some(true) {
        return None;
    }
    Some(AsideView {
        from_device,
        files_modified_ms: aside.files_modified_ms,
        until_ms: aside.until_ms,
        version_id: aside.snapshot_id.map(|id| id.to_string()),
        version_seq: aside.seq,
        copy_present: copy_size.is_some(),
        copy_size,
        version_present,
        game_running,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameDetailView {
    pub key: String,
    pub name: String,
    pub state: RowState,
    pub message: Option<String>,
    pub last_seen_ms: Option<i64>,
    pub last_backup_ms: Option<i64>,
    pub version_count: Option<u64>,
    pub size: u64,
    pub versions: Vec<VersionView>,
    pub more_versions: bool,
    pub reachable: bool,
    pub steam_cloud: bool,
    pub needs_confirmation: bool,
    /// Emplacements proposés par un autre appareil ou trouvés par déduction : suivis après accord ici.
    pub to_confirm: Vec<PlaceView>,
    pub chosen: Vec<ChosenView>,
    pub resumed: Vec<String>,
    pub can_choose: bool,
    pub too_many_files: bool,
    pub untracked: Option<String>,
    pub suggested: bool,
    pub last_restore: Option<LastRestoreView>,
    pub retrieved: Option<RetrievedView>,
    pub aside: Option<AsideView>,
    /// Partie d'ici héritée d'une version précédente, que le serveur n'a pas : l'utilisateur choisit laquelle garder.
    pub choice: bool,
    /// Version d'un autre appareil qui ne sera pas mise en place d'office : à vérifier dans l'aperçu.
    pub manual_waiting: Option<VersionView>,
    /// Mise de côté parce que rien ne dit ici si le jeu est ouvert.
    pub manual_unwatched: bool,
    pub locations: Vec<LocationView>,
    pub more_locations: usize,
    pub folder: Option<String>,
    /// Prefix d'une autre bibliothèque qui a des saves de ce jeu : affiché dans « Avancé ».
    pub foreign_location: Option<String>,
    pub launcher: &'static str,
    pub added_by_hand: bool,
    pub other_keys: Vec<String>,
    /// Emplacements lus dans les informations Steam Cloud du jeu, faute d'entrée dans le manifeste.
    pub steam_cloud_locations: bool,
    pub launch: savesync_agent::launch_options::LaunchState,
    pub pending_from: Option<String>,
}

pub fn launcher_facts(game: &DetectedGame) -> (&'static str, bool, Vec<String>, bool) {
    (
        game.source.label(),
        game.source == GameSource::Manual,
        game.aliases.iter().map(ToString::to_string).collect(),
        game.confidence == Confidence::SteamCloud,
    )
}

pub fn locations(game: &DetectedGame) -> (Vec<LocationView>, usize) {
    let all: Vec<LocationView> = game
        .files
        .iter()
        .map(|f| LocationView {
            logical: f.logical.to_string(),
            path: registry::describe(&f.logical).unwrap_or_else(|| f.path.display().to_string()),
            size: f.size,
        })
        .collect();
    let more = all.len().saturating_sub(MAX_LISTED_FILES);
    (all.into_iter().take(MAX_LISTED_FILES).collect(), more)
}

/// Le dossier commun le plus profond : un jeu range souvent ses saves sous un seul dossier.
pub fn save_folder(game: &DetectedGame) -> Option<PathBuf> {
    let mut parents = game
        .files
        .iter()
        .filter(|f| registry::describe(&f.logical).is_none())
        .filter_map(|f| f.path.parent());
    let first = parents.next()?;
    let mut common: PathBuf = first.to_path_buf();
    for parent in parents {
        while !parent.starts_with(&common) {
            if !common.pop() {
                return Some(first.to_path_buf());
            }
        }
    }
    if common.as_os_str().is_empty() || common.parent().is_none() || is_too_broad(&common, game) {
        Some(first.to_path_buf())
    } else {
        Some(common)
    }
}

fn is_too_broad(dir: &Path, game: &DetectedGame) -> bool {
    game.install_dir
        .as_deref()
        .is_some_and(|install| install.starts_with(dir) && install != dir)
        || game.steam_root.starts_with(dir) && game.steam_root != dir
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChangeView {
    pub path: String,
    pub added: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewView {
    pub plan_id: u64,
    pub key: String,
    pub game_name: String,
    pub version: VersionView,
    pub ready: bool,
    pub has_changes: bool,
    pub added: usize,
    pub replaced: usize,
    pub unchanged: usize,
    pub files: Vec<FileChangeView>,
    pub more_files: usize,
    pub kept: usize,
    pub blockers: Vec<String>,
    pub unusual: Vec<UnusualView>,
    pub registry: Vec<String>,
    pub ignored: Vec<String>,
    pub steam_cloud_only: bool,
    pub saves_local_first: bool,
    pub current_kept: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnusualView {
    pub path: String,
    pub reason: &'static str,
}

pub fn preview_view(plan_id: u64, plan: &RestorePlan) -> PreviewView {
    let head = plan.server_head.as_ref().map(|h| &h.id);
    let changed: Vec<FileChangeView> = plan
        .files
        .iter()
        .filter(|f| f.action != FileAction::Same)
        .filter_map(|f| {
            Some(FileChangeView {
                path: registry::describe(&f.entry.path).unwrap_or(f.target.as_ref()?.display().to_string()),
                added: f.action == FileAction::Add,
            })
        })
        .collect();
    let keys: Vec<String> = plan
        .files
        .iter()
        .filter(|f| f.action != FileAction::Same && f.target.is_some())
        .filter_map(|f| registry::describe(&f.entry.path))
        .collect();
    let more_files = changed.len().saturating_sub(MAX_LISTED_FILES);
    PreviewView {
        plan_id,
        key: plan.game.to_string(),
        game_name: plan.game_name.clone(),
        version: version_view(&plan.version, head),
        ready: plan.is_ready(),
        has_changes: plan.has_changes(),
        added: plan.count(FileAction::Add),
        replaced: plan.count(FileAction::Replace),
        unchanged: plan.count(FileAction::Same),
        files: changed.into_iter().take(MAX_LISTED_FILES).collect(),
        more_files,
        kept: plan.kept.len(),
        blockers: plan.blockers.iter().map(text::blocker).collect(),
        unusual: plan
            .unusual
            .iter()
            .map(|u| UnusualView {
                path: registry::describe(&u.path).unwrap_or_else(|| u.target.display().to_string()),
                reason: match u.reason {
                    UnusualReason::Program => "program",
                    UnusualReason::OutsideSaves => "outside",
                },
            })
            .collect(),
        registry: keys,
        ignored: plan
            .ignored
            .iter()
            .map(|path| registry::describe(path).unwrap_or_else(|| path.to_string()))
            .collect(),
        steam_cloud_only: plan.blockers == [Blocker::SteamCloud],
        saves_local_first: plan.saves_local_first(),
        current_kept: !plan.is_latest() && plan.server_head.is_some(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewSideView {
    pub version: VersionView,
    pub here: bool,
    pub this_device: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewView {
    pub key: String,
    pub name: String,
    pub needs_review: bool,
    pub sides: Vec<ReviewSideView>,
}

pub fn review_view(
    key: &GameKey,
    name: &str,
    needs_review: bool,
    review: &ReviewSides,
    device: Option<savesync_core::ids::DeviceId>,
) -> ReviewView {
    let sides = std::iter::once(&review.head)
        .chain(review.other.as_ref())
        .map(|snapshot| ReviewSideView {
            version: version_view(snapshot, Some(&review.head.id)),
            here: review.here == Some(snapshot.id),
            this_device: device == Some(snapshot.device),
        })
        .collect();
    ReviewView {
        key: key.to_string(),
        name: name.to_owned(),
        needs_review,
        sides,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OverviewGame {
    pub key: String,
    pub name: String,
    pub status: &'static str,
    pub detail: Option<String>,
    pub version_ms: i64,
    pub restorable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FirstRunView {
    #[serde(rename_all = "camelCase")]
    Restore {
        server_name: String,
        total: usize,
        restorable: usize,
        not_installed: usize,
        /// Ajoutés à la main ailleurs : leur dossier se choisit depuis la liste des jeux.
        to_associate: usize,
        games: Vec<OverviewGame>,
    },
    #[serde(rename_all = "camelCase")]
    Backup { server_name: String, with_saves: usize },
    /// Question de la première liaison, posée une fois, avant tout le reste.
    #[serde(rename_all = "camelCase")]
    Question {
        server_name: String,
        games: Vec<FirstLinkGame>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FirstLinkGame {
    pub key: String,
    pub name: String,
    pub here_ms: Option<i64>,
    pub server_ms: i64,
    pub server_device: Option<String>,
}

pub fn overview_status(status: &OverviewStatus) -> (&'static str, Option<String>) {
    match status {
        OverviewStatus::Ready => ("ready", None),
        OverviewStatus::LocalDiffers => (
            "local_differs",
            Some("Les sauvegardes de cet appareil seront d'abord envoyées au serveur.".into()),
        ),
        OverviewStatus::UpToDate => ("up_to_date", None),
        OverviewStatus::Waiting(Blocker::NotInstalled) => ("not_installed", None),
        OverviewStatus::Waiting(blocker) => ("first_launch", Some(text::blocker(blocker))),
        OverviewStatus::SteamCloud => ("steam_cloud", None),
        OverviewStatus::Blocked(blockers) => (
            "blocked",
            Some(blockers.iter().map(text::blocker).collect::<Vec<_>>().join(" ")),
        ),
        OverviewStatus::Unavailable(error) => ("unavailable", Some(text::sentence(error))),
    }
}

pub fn overview_view(server_name: &str, overview: &NewDeviceOverview) -> FirstRunView {
    let waiting = |custom: bool| {
        overview
            .games
            .iter()
            .filter(|e| matches!(e.status, OverviewStatus::Waiting(Blocker::NotInstalled)))
            .filter(|e| (e.key.kind() == GameKeyKind::Custom) == custom)
            .count()
    };
    let games = overview
        .games
        .iter()
        .map(|entry| {
            let (status, mut detail) = overview_status(&entry.status);
            if status == "not_installed" && entry.key.kind() == GameKeyKind::Custom {
                detail = Some(text::CHOOSE_FOLDER_LATER.into());
            }
            OverviewGame {
                key: entry.key.to_string(),
                name: entry.name.clone(),
                status,
                detail,
                version_ms: entry.version.created_at_ms.0,
                restorable: entry.status.is_restorable(),
            }
        })
        .collect();
    FirstRunView::Restore {
        server_name: server_name.into(),
        total: overview.games.len(),
        restorable: overview.restorable(),
        not_installed: waiting(false),
        to_associate: waiting(true),
        games,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressView {
    pub kind: &'static str,
    pub done: usize,
    pub total: usize,
    pub current: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureView {
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSummary {
    pub done: usize,
    pub queued: usize,
    pub failed: Vec<FailureView>,
    pub offline: bool,
    /// Pas traités pour l'instant (jeu ouvert, ou rien ne dit s'il l'est) : la réponse leur sera appliquée ensuite.
    pub waiting: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDone {
    pub message: String,
    pub undo_key: Option<String>,
}

#[cfg(test)]
mod tests;
