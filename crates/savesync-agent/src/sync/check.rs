use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::Instant;

use savesync_core::api::GameSummary;
use savesync_core::{GameKey, SnapshotId};

use super::{Decision, SyncMode, SyncOutcome, Syncer, note_installed};
use crate::client::{ClientError, GamesFetch};
use crate::detect::DetectedGame;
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
}

impl Checker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn server_list(&self) -> Option<&[GameSummary]> {
        self.list.as_deref()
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
        let etag = self.list.as_ref().and(self.etag.as_deref());
        match syncer.engine.client().games_if_changed(etag).await {
            Ok(GamesFetch::Unchanged) => {}
            Ok(GamesFetch::Changed { list, etag }) => {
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
        let mut candidates: Vec<&GameSummary> = Vec::new();
        for summary in &list {
            let current = (summary.head.as_ref().map(|h| h.id), summary.needs_review);
            let changed = self.seen.get(&summary.key) != Some(&current);
            if changed {
                self.failures.reset(&summary.key);
            }
            let again = self.retry.contains(&summary.key) || self.reinstalled.contains(&summary.key);
            if !(everything || changed || again) || !self.failures.is_due(&summary.key, now) {
                continue;
            }
            let Some(head) = &summary.head else {
                continue;
            };
            let base = state.head(&summary.key).ok().flatten();
            if self.reinstalled.contains(&summary.key) || base.is_none_or(|b| b.snapshot_id != head.id) {
                candidates.push(summary);
            }
        }
        if candidates.is_empty() && !installs_changed {
            self.remember(&list, fingerprint);
            return report;
        }
        let Some(games) = scan().await else {
            return report;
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
        let mut retry: BTreeSet<GameKey> = self
            .retry
            .iter()
            .filter(|key| !self.failures.is_due(key, now))
            .cloned()
            .collect();
        for summary in candidates {
            let Some(game) = local_game(&games, summary) else {
                continue;
            };
            if game.key_collision || game.files.is_empty() && !game.installed {
                continue;
            }
            syncer.engine.remember_aliases(game);
            let mode = SyncMode::Background {
                running: busy(game),
                reinstalled: self.reinstalled.contains(&summary.key),
            };
            let result = match syncer.evaluate(game, Some(summary), mode).await {
                Ok(evaluation) => {
                    if evaluation.decision == Decision::Retrieve && evaluation.hold.is_none() {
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
            } else {
                self.reinstalled.remove(&summary.key);
                self.failures.reset(&summary.key);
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
