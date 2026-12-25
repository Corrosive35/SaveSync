use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Instant;

use savesync_core::api::GameSummary;
use savesync_core::{GameKey, SnapshotId, UnixMillis};

use super::{Decision, SyncMode, SyncOutcome, Syncer, note_installed};
use crate::client::{ClientError, GamesFetch};
use crate::detect::DetectedGame;
use crate::detect::shared::keys_of;
use crate::restore::{RestoreError, local_game};
use crate::retry::RetryBook;

#[derive(Debug, Default)]
pub struct CheckReport {
    pub list: Option<Vec<GameSummary>>,
    pub error: Option<ClientError>,
    pub scanned: bool,
    pub outcomes: Vec<(GameKey, String, Result<SyncOutcome, RestoreError>)>,
}

impl CheckReport {
    pub fn reachable(&self) -> bool {
        self.error.as_ref().is_none_or(|e| !e.is_unreachable())
    }
}

/// La plupart des vérifications s'arrêtent sur un 304, sans scan.
#[derive(Debug, Default)]
pub struct Checker {
    etag: Option<String>,
    list: Option<Vec<GameSummary>>,
    seen: BTreeMap<GameKey, (Option<SnapshotId>, bool)>,
    fingerprint: Option<u64>,
    retry: BTreeSet<GameKey>,
    reinstalled: BTreeSet<GameKey>,
    failures: RetryBook<GameKey>,
    requested: BTreeSet<GameKey>,
    appeared: BTreeSet<GameKey>,
    scanned: Option<(UnixMillis, u64, Vec<DetectedGame>)>,
    /// Emplacements partagés changés depuis le dernier examen du jeu.
    relocated: BTreeSet<GameKey>,
}

impl Checker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn server_list(&self) -> Option<&[GameSummary]> {
        self.list.as_deref()
    }

    /// Fin de partie ou sauvegarde retenue d'un jeu à examiner : vérifié à la prochaine vérification, même sur un 304.
    pub fn examine_soon(&mut self, key: GameKey) {
        self.requested.insert(key);
    }

    /// Jeux apparus lors d'un autre scan (rattrapage, fin de partie) : la liste notée ne les montrera plus apparaître.
    pub fn saw_appeared(&mut self, keys: impl IntoIterator<Item = GameKey>) {
        self.appeared.extend(keys);
    }

    /// Scan tout juste fait hors de la boucle : la vérification suivante s'en sert, sans relire le disque pendant que
    /// le joueur lance peut-être le jeu qu'il vient d'ajouter.
    pub fn reuse_scan(&mut self, at: UnixMillis, fingerprint: u64, games: Vec<DetectedGame>) {
        self.scanned = Some((at, fingerprint, games));
    }

    pub async fn check<S, F>(
        &mut self,
        syncer: &Syncer<'_>,
        fingerprint: Option<u64>,
        scan: S,
        busy: impl Fn(&DetectedGame) -> bool,
        mut on_retrieve: impl FnMut(&DetectedGame),
    ) -> CheckReport
    where
        S: FnOnce() -> F,
        F: Future<Output = Option<Vec<DetectedGame>>>,
    {
        let mut report = CheckReport::default();
        let scanned = self.scanned.take();
        let etag = self.list.as_ref().and(self.etag.as_deref());
        match syncer.engine.client().games_if_changed(etag).await {
            Ok(GamesFetch::Unchanged) => {}
            Ok(GamesFetch::Changed { list, etag }) => {
                if let Some(latest) = list
                    .games
                    .iter()
                    .filter_map(|g| g.head.as_ref())
                    .map(|h| h.created_at_ms)
                    .max()
                {
                    let _ = syncer.state().note_server_time(latest);
                }
                if let Ok(relocated) = syncer.state().receive_locations(&list.games) {
                    self.relocated.extend(relocated);
                }
                self.etag = etag;
                self.list = Some(list.games.clone());
                report.list = Some(list.games);
            }
            Err(error) => {
                report.error = Some(error);
                return report;
            }
        }
        let Some(list) = self.list.clone() else {
            return report;
        };
        let state = syncer.state();
        // Rien n'est mémorisé : ce qui bouge entre-temps sera réévalué à la remise en route, sans scan d'ici là.
        if matches!(state.auto_retrieve(), Ok(false)) {
            return report;
        }
        let installs_changed = fingerprint.is_some() && self.fingerprint != fingerprint;
        let everything = fingerprint.is_none() || installs_changed;
        if installs_changed {
            self.failures.reset_all();
        }
        let now = Instant::now();
        for key in std::mem::take(&mut self.appeared) {
            let summary = list.iter().find(|s| s.key == key || s.aliases.contains(&key));
            if let Some(summary) = summary.filter(|s| s.head.is_some()) {
                self.reinstalled.insert(summary.key.clone());
            }
        }
        let requested = std::mem::take(&mut self.requested);
        for (key, shared) in state.shared_locations().unwrap_or_default() {
            if (shared.recheck || installs_changed && !shared.unfollowed.joining.is_empty())
                && let Some(summary) = list.iter().find(|s| keys_of(s).any(|k| *k == key))
            {
                self.relocated.insert(summary.key.clone());
            }
        }
        let mut candidates: Vec<&GameSummary> = Vec::new();
        for summary in &list {
            let current = (summary.head.as_ref().map(|h| h.id), summary.needs_review);
            let relocated = self.relocated.contains(&summary.key);
            let changed = relocated || self.seen.get(&summary.key) != Some(&current);
            if changed {
                self.failures.reset(&summary.key);
            }
            let asked = requested.contains(&summary.key) || summary.aliases.iter().any(|a| requested.contains(a));
            let again = self.retry.contains(&summary.key) || self.reinstalled.contains(&summary.key) || asked;
            if !(everything || changed || again) || !self.failures.is_due(&summary.key, now) {
                continue;
            }
            let Some(head) = &summary.head else {
                continue;
            };
            let base = state.head(&summary.key).ok().flatten();
            if relocated || self.reinstalled.contains(&summary.key) || base.is_none_or(|b| b.snapshot_id != head.id) {
                candidates.push(summary);
            }
        }
        if candidates.is_empty() && !installs_changed {
            self.remember(&list, fingerprint);
            return report;
        }
        let reusable = scanned.filter(|(_, print, _)| fingerprint == Some(*print) && self.relocated.is_empty());
        let games = match reusable {
            Some((_, _, games)) => games,
            None => {
                let Some(games) = scan().await else {
                    return report;
                };
                games
            }
        };
        report.scanned = true;
        if let Ok(appeared) = note_installed(state, &games) {
            for key in appeared {
                let summary = list.iter().find(|s| s.key == key || s.aliases.contains(&key));
                if let Some(summary) = summary.filter(|s| s.head.is_some()) {
                    self.reinstalled.insert(summary.key.clone());
                    if !candidates.iter().any(|c| c.key == summary.key) {
                        candidates.push(summary);
                    }
                }
            }
        }
        for summary in &list {
            if let Some(game) = local_game(&games, summary) {
                syncer.engine.publish_locations(game).await;
            }
        }
        let mut retry: BTreeSet<GameKey> = self
            .retry
            .iter()
            .filter(|key| !self.failures.is_due(key, now))
            .cloned()
            .collect();
        for summary in candidates {
            let Some(game) = local_game(&games, summary) else {
                self.relocated.remove(&summary.key);
                continue;
            };
            if game.key_collision || game.files.is_empty() && !game.installed {
                continue;
            }
            syncer.engine.remember_aliases(game);
            syncer.engine.remember_classes(game);
            // Levé avant : une nouvelle version connue peut le demander à nouveau.
            let _ = state.update_shared(&game.key, |shared| shared.recheck = false);
            let mode = SyncMode::Background {
                running: busy(game),
                reinstalled: self.reinstalled.contains(&summary.key),
            };
            let result = match syncer.evaluate(game, Some(summary), mode).await {
                Ok(evaluation) => {
                    if matches!(
                        evaluation.decision,
                        Decision::Retrieve | Decision::Recover | Decision::SetAside
                    ) && evaluation.hold.is_none()
                    {
                        on_retrieve(game);
                    }
                    syncer.act(game, Some(summary), evaluation, mode).await
                }
                Err(error) => Err(error),
            };
            let again = match &result {
                Ok(outcome) => outcome.retry(),
                Err(_) => {
                    self.failures.failed(&summary.key, now);
                    true
                }
            };
            if again {
                retry.insert(summary.key.clone());
                if self.relocated.contains(&summary.key) {
                    let _ = state.update_shared(&game.key, |shared| shared.recheck = true);
                }
            } else {
                self.reinstalled.remove(&summary.key);
                self.failures.reset(&summary.key);
                self.relocated.remove(&summary.key);
            }
            report.outcomes.push((summary.key.clone(), game.name.clone(), result));
        }
        self.retry = retry;
        self.remember(&list, fingerprint);
        report
    }

    fn remember(&mut self, list: &[GameSummary], fingerprint: Option<u64>) {
        self.seen = list
            .iter()
            .map(|s| (s.key.clone(), (s.head.as_ref().map(|h| h.id), s.needs_review)))
            .collect();
        self.fingerprint = fingerprint;
    }
}
