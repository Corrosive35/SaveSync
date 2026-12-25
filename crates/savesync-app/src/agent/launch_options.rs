use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use savesync_agent::detect::DetectedGame;
use savesync_agent::detect::steam::{Packaging, packaging_of};
use savesync_agent::launch::Log;
use savesync_agent::launch_options::{
    self, Applied, Cache, Candidate, Context, Decision, GameStates, LaunchState, Removal, RemoveError, candidates,
};
use savesync_agent::state::OptionState;
use savesync_core::GameKey;
use serde::{Deserialize, Serialize};

use super::Agent;
use crate::text;

const CHECK_EVERY: Duration = Duration::from_secs(60);
const SHUTDOWN_WAIT: Duration = Duration::from_secs(60);
const SLOW_SHUTDOWN_WAIT: Duration = Duration::from_secs(600);
const REMOVAL_RETRY: Duration = Duration::from_secs(3600);
const LOG_FILE: &str = "launch-options.log";

#[derive(Clone, Copy)]
pub(super) struct SteamOpen(pub(super) fn() -> bool);

impl Default for SteamOpen {
    fn default() -> Self {
        Self(launch_options::steam_running)
    }
}

struct Proposal {
    account: u32,
    options: String,
    /// `None` : l'option est retirée.
    original: Option<String>,
}

#[derive(Default)]
pub(super) struct Launch {
    launcher: Option<PathBuf>,
    waiting: usize,
    unreadable: bool,
    /// Ce que le plugin a le droit de déclarer posé.
    proposed: BTreeMap<u32, Proposal>,
    pub(super) steam_open: SteamOpen,
    cache: Arc<Cache>,
    closing_steam: bool,
    removal_failed: Option<Instant>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchOptionsView {
    pub enabled: bool,
    /// Possible ici, et l'utilisateur n'a encore rien choisi.
    pub offer: bool,
    /// Réglage coupé, options encore dans Steam jusqu'à sa fermeture.
    pub removing: bool,
    /// Steam ne permet pas de poser l'option (Flatpak ou Snap).
    pub sandboxed: bool,
    /// Le retrait a échoué : il sera retenté.
    pub removal_failed: bool,
    /// Un fichier de Steam ne peut pas être modifié sans l'abîmer.
    pub unreadable: bool,
    pub waiting: usize,
    pub active: usize,
    pub launcher_missing: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentOption {
    pub appid: u32,
    pub options: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedOption {
    pub appid: u32,
    pub original: String,
    pub options: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckPlan {
    pub enabled: bool,
    pub removing: bool,
    pub appids: Vec<u32>,
}

/// Le chemin de l'app que le lanceur appelle ; l'AppImage est montée ailleurs à chaque lancement.
fn target() -> Option<PathBuf> {
    crate::commands::executable()
}

fn windows_source() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.with_file_name(format!("{}.exe", launch_options::LAUNCHER_NAME)))
}

impl Agent {
    fn launch_log(&self) -> Log {
        Log::named(self.data_dir(), LOG_FILE)
    }

    pub(super) fn launcher(&self) -> Option<PathBuf> {
        self.lock().launch.launcher.clone()
    }

    fn steam_open(&self) -> fn() -> bool {
        self.lock().launch.steam_open.0
    }

    pub(super) fn install_launcher(&self) {
        let installed = target().and_then(|target| {
            launch_options::install_launcher(&self.host, &target, windows_source().as_deref())
                .map_err(|error| {
                    self.launch_log().write(&format!("lanceur non installé : {error}"));
                })
                .ok()
        });
        self.lock().launch.launcher = installed;
    }

    fn context<'a>(&'a self, launcher: PathBuf, steam_open: &'a dyn Fn() -> bool, log: &'a Log) -> Context<'a> {
        Context {
            state: &self.state,
            home: self.host.home(),
            launcher,
            steam_open,
            log,
        }
    }

    /// `run` reçoit de quoi agir sur Steam, hors du fil de l'interface.
    async fn with_steam<T: Send + 'static>(
        self: &Arc<Self>,
        run: impl FnOnce(&Self, &Context<'_>) -> T + Send + 'static,
    ) -> Option<T> {
        let agent = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            let log = agent.launch_log();
            let steam_open = agent.steam_open();
            let launcher = agent.launcher().unwrap_or_default();
            run(&agent, &agent.context(launcher, &steam_open, &log))
        })
        .await
        .ok()
    }

    pub(super) async fn apply_launch_options(self: &Arc<Self>) -> Option<Applied> {
        if self.state.options_paused().unwrap_or(true) {
            return None;
        }
        if !self.launcher().is_some_and(|l| l.is_file()) {
            let agent = Arc::clone(self);
            let _ = tokio::task::spawn_blocking(move || agent.install_launcher()).await;
        }
        self.launcher()?;
        let games = self.games(false).await;
        let cache = Arc::clone(&self.lock().launch.cache);
        let applied = self
            .with_steam(move |_, context| launch_options::apply_cached(context, &candidates(&games), &cache).ok())
            .await??;
        {
            let mut inner = self.lock();
            inner.launch.waiting = applied.waiting;
            inner.launch.unreadable = applied.unreadable > 0;
        }
        if applied.written > 0 || applied.refused > 0 {
            self.events.games_changed();
        }
        Some(applied)
    }

    /// Réglage coupé : les options partent dès que Steam est fermé.
    pub(super) async fn finish_removal(self: &Arc<Self>) {
        let failed = self.lock().launch.removal_failed;
        if !self.state.options_removal().unwrap_or(false) || failed.is_some_and(|at| at.elapsed() < REMOVAL_RETRY) {
            return;
        }
        self.games(false).await;
        let changed = self
            .with_steam(|agent, context| {
                let roots = agent.steam_roots();
                if agent.state.auto_options()? {
                    return Ok(false);
                }
                if launch_options::in_place(&agent.state, &roots)? {
                    if roots.is_empty() {
                        return Ok(false);
                    }
                    match launch_options::remove_ours(context, &roots)? {
                        Ok(_) => {}
                        Err(RemoveError::Partial { .. }) => {
                            agent.lock().launch.removal_failed = Some(Instant::now());
                            return Ok(true);
                        }
                        Err(_) => return Ok(false),
                    }
                }
                agent.state.set_options_removal(false)?;
                Ok::<_, savesync_agent::state::StateError>(true)
            })
            .await;
        if let Some(Ok(true)) = changed {
            self.events.games_changed();
        }
    }

    async fn launch_options_pass(self: &Arc<Self>) {
        if !self.state.auto_options().unwrap_or(false) {
            self.finish_removal().await;
        } else if self.is_linked() && self.first_run_done() {
            self.apply_launch_options().await;
        }
    }

    /// Essai à chaque fermeture de Steam observée et au démarrage.
    pub(super) async fn launch_options_loop(self: Arc<Self>) {
        let agent = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || agent.start_launch_options()).await;
        loop {
            self.launch_options_pass().await;
            tokio::time::sleep(CHECK_EVERY).await;
        }
    }

    pub(super) fn start_launch_options(&self) {
        let _ = self.state.set_options_paused(false);
        let enabled = self.state.auto_options().unwrap_or(false);
        // Des options encore en place appellent peut-être un lanceur d'une version précédente.
        if enabled || launch_options::launcher_path(&self.host).exists() {
            self.install_launcher();
        }
        let left = || {
            let rows = self.state.launch_options().unwrap_or_default();
            rows.iter().any(|row| row.state == OptionState::Set)
        };
        if !enabled && left() {
            let _ = self.state.set_options_removal(true);
        }
    }

    pub fn launch_options_view(&self) -> LaunchOptionsView {
        let (games, waiting, unreadable, removal_failed, launcher_missing, roots) = {
            let inner = self.lock();
            (
                inner.games.clone(),
                inner.launch.waiting,
                inner.launch.unreadable,
                inner.launch.removal_failed.is_some(),
                inner.launch.launcher.is_none(),
                inner.steam_roots.clone(),
            )
        };
        let choice = self.state.auto_options_choice().unwrap_or(Some(false));
        let enabled = choice == Some(true);
        let home = self.host.home();
        let native = roots.iter().any(|root| packaging_of(root, home).0 == Packaging::Native);
        let mut view = LaunchOptionsView {
            enabled,
            offer: choice.is_none() && native,
            removing: !enabled && self.state.options_removal().unwrap_or(false),
            sandboxed: !roots.is_empty() && !native,
            removal_failed: !enabled && removal_failed,
            unreadable: enabled && unreadable,
            waiting: if enabled { waiting } else { 0 },
            active: 0,
            launcher_missing: enabled && launcher_missing,
        };
        if enabled && let Ok(states) = GameStates::load(&self.state, home) {
            view.active = games
                .iter()
                .flat_map(|g| g.iter())
                .filter(|game| states.of(game) == LaunchState::Active)
                .count();
        }
        view
    }

    pub fn launch_state(&self, game: &DetectedGame) -> LaunchState {
        let state = GameStates::load(&self.state, self.host.home()).map_or(LaunchState::None, |states| states.of(game));
        if state == LaunchState::Waiting && self.lock().launch.unreadable {
            return LaunchState::Unreadable;
        }
        state
    }

    pub async fn set_auto_options(self: &Arc<Self>, enabled: bool) -> Result<(), String> {
        let failed = |e| format!("Réglage impossible : {e}");
        self.state.set_auto_options(enabled).map_err(failed)?;
        self.state.set_options_removal(!enabled).map_err(failed)?;
        // Une désinstallation abandonnée en route laisse la pause : ce choix la lève.
        self.state.set_options_paused(false).map_err(failed)?;
        self.lock().launch.removal_failed = None;
        if enabled {
            self.apply_launch_options().await;
        } else {
            self.finish_removal().await;
        }
        Ok(())
    }

    /// Coupe aussi le réglage : sinon l'option reviendrait à la prochaine fermeture de Steam.
    pub async fn remove_launch_options(self: &Arc<Self>) -> Result<usize, String> {
        self.games(false).await;
        let removed = self
            .with_steam(|agent, context| {
                launch_options::remove_everywhere(context, &agent.host, &agent.steam_roots(), Removal::SwitchedOff)
            })
            .await
            .ok_or(text::LAUNCH_BUSY)?
            .map_err(|e| e.to_string())?;
        self.events.games_changed();
        removed.map_err(|error| {
            match error {
                RemoveError::SteamOpen => text::LAUNCH_STEAM_OPEN,
                RemoveError::Busy => text::LAUNCH_BUSY,
                RemoveError::Partial { .. } => text::LAUNCH_PARTIAL,
            }
            .to_owned()
        })
    }

    pub async fn reinstate_launch_option(self: &Arc<Self>, key: &GameKey) -> Result<(), String> {
        let games = self.games(false).await;
        let appid = games
            .iter()
            .find(|g| &g.key == key)
            .and_then(|g| g.steam_appid)
            .ok_or_else(|| text::UNKNOWN_GAME.to_owned())?;
        launch_options::reinstate(&self.state, appid).map_err(|e| e.to_string())?;
        self.apply_launch_options().await;
        Ok(())
    }

    async fn steam_closed_within(&self, wait: Duration) -> bool {
        let steam_open = self.steam_open();
        let started = Instant::now();
        while tokio::task::spawn_blocking(steam_open).await.unwrap_or(true) {
            if started.elapsed() > wait {
                return false;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        true
    }

    /// Ferme Steam s'il est ouvert, pose l'option, puis relance ce qui a été fermé.
    pub async fn activate_launch_options_now(self: &Arc<Self>) -> Result<Applied, String> {
        if !self.state.auto_options().unwrap_or(false) {
            return Ok(Applied::default());
        }
        let agent = Arc::clone(self);
        if tokio::task::spawn_blocking(move || agent.game_running())
            .await
            .unwrap_or(true)
        {
            return Err(text::LAUNCH_GAME_OPEN.into());
        }
        let home = self.host.home();
        let root = self
            .steam_roots()
            .into_iter()
            .find(|root| packaging_of(root, home).0 == Packaging::Native)
            .ok_or_else(|| text::LAUNCH_NO_STEAM.to_owned())?;
        let was_open = !self.steam_closed_within(Duration::ZERO).await;
        if was_open {
            if std::mem::replace(&mut self.lock().launch.closing_steam, true) {
                return Err(text::LAUNCH_STEAM_SLOW.into());
            }
            let closing = launch_options::shutdown_steam(&root).map_err(|e| e.to_string());
            if closing.is_err() || !self.steam_closed_within(SHUTDOWN_WAIT).await {
                let agent = Arc::clone(self);
                self.rt.spawn(async move {
                    if closing.is_ok() && agent.steam_closed_within(SLOW_SHUTDOWN_WAIT).await {
                        agent.apply_launch_options().await;
                        let _ = launch_options::start_steam(&root);
                    }
                    agent.lock().launch.closing_steam = false;
                });
                return Err(text::LAUNCH_STEAM_SLOW.into());
            }
        }
        let applied = self.apply_launch_options().await;
        if was_open {
            let _ = launch_options::start_steam(&root);
            self.lock().launch.closing_steam = false;
        }
        match applied {
            Some(applied) if applied.failed == 0 && applied.waiting == 0 => Ok(applied),
            _ => Err(text::LAUNCH_NOT_ADDED.into()),
        }
    }

    /// Mode Jeu : Steam est ouvert, le plugin pose ou retire l'option par le client Steam.
    pub async fn deck_plan(&self) -> DeckPlan {
        let games = self.games(false).await;
        let enabled = self.state.auto_options().unwrap_or(false);
        let removing = !enabled && self.state.options_removal().unwrap_or(false);
        let mut appids: Vec<u32> = deck_candidates(&games, self.host.home())
            .iter()
            .map(|c| c.appid)
            .collect();
        if removing {
            let account = self.deck_account();
            let rows = self.state.launch_options().unwrap_or_default();
            appids.extend(rows.iter().filter(|r| Some(r.account) == account).map(|r| r.appid));
            appids.sort_unstable();
            appids.dedup();
        }
        DeckPlan {
            enabled: enabled && self.launcher().is_some(),
            removing,
            appids,
        }
    }

    pub async fn deck_decide(&self, current: Vec<CurrentOption>) -> Result<Vec<PlannedOption>, String> {
        let plan = self.deck_plan().await;
        let Some(account) = self.deck_account().filter(|_| plan.enabled || plan.removing) else {
            return Ok(Vec::new());
        };
        let current: Vec<(u32, String)> = current
            .into_iter()
            .filter(|c| plan.appids.contains(&c.appid))
            .map(|c| (c.appid, c.options))
            .collect();
        let rows: BTreeMap<u32, _> = self
            .state
            .launch_options()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|r| r.account == account)
            .map(|r| (r.appid, r))
            .collect();
        let mut proposed = BTreeMap::new();
        if plan.removing {
            for (appid, value) in current {
                let row = rows.get(&appid);
                if launch_options::is_ours(&value) {
                    let proposal = Proposal {
                        account,
                        options: launch_options::restored(row, &value),
                        original: None,
                    };
                    proposed.insert(appid, proposal);
                } else if row.is_some_and(|r| r.state == OptionState::Set) {
                    self.state
                        .forget_launch_option(account, appid)
                        .map_err(|e| e.to_string())?;
                }
            }
        } else if let Some(launcher) = self.launcher() {
            for (appid, decision) in launch_options::decide(&rows, &current, &launcher) {
                match decision {
                    Decision::Write { original, value } => {
                        let proposal = Proposal {
                            account,
                            options: value,
                            original: Some(original),
                        };
                        proposed.insert(appid, proposal);
                    }
                    other => launch_options::record(&self.state, account, appid, &other).map_err(|e| e.to_string())?,
                }
            }
        }
        let planned = proposed
            .iter()
            .map(|(appid, proposal)| PlannedOption {
                appid: *appid,
                original: proposal.original.clone().unwrap_or_default(),
                options: proposal.options.clone(),
            })
            .collect();
        self.lock().launch.proposed = proposed;
        Ok(planned)
    }

    /// Seul ce qui a été proposé est retenu, avec l'option d'origine connue ici.
    pub fn deck_applied(&self, applied: Vec<PlannedOption>) -> Result<(), String> {
        for option in applied {
            let proposal = {
                let mut inner = self.lock();
                match inner.launch.proposed.get(&option.appid) {
                    Some(proposal) if proposal.options == option.options => inner.launch.proposed.remove(&option.appid),
                    _ => None,
                }
            };
            let Some(Proposal {
                account,
                options,
                original,
            }) = proposal
            else {
                continue;
            };
            match original {
                Some(original) => {
                    let decision = Decision::Write {
                        original,
                        value: options,
                    };
                    launch_options::record(&self.state, account, option.appid, &decision)
                }
                None => self.state.forget_launch_option(account, option.appid),
            }
            .map_err(|e| e.to_string())?;
        }
        self.events.games_changed();
        Ok(())
    }

    fn deck_account(&self) -> Option<u32> {
        self.steam_roots()
            .iter()
            .find_map(|root| launch_options::most_recent_account(root))
    }
}

fn deck_candidates(games: &[DetectedGame], home: &std::path::Path) -> Vec<Candidate> {
    candidates(games)
        .into_iter()
        .filter(|c| packaging_of(&c.root, home).0 == Packaging::Native)
        .collect()
}
