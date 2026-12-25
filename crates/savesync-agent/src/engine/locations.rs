use std::collections::BTreeSet;
use std::sync::PoisonError;
use std::time::Instant;

use savesync_core::SnapshotReason;
use savesync_core::api::{ErrorCode, ServerFeature, UpdateGameRequest};
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, LogicalPath, Sha256};

use super::Engine;
use super::resumable::FEATURE_RECHECK;
use crate::client::ClientError;
use crate::detect::shared::{keys_of, to_publish};
use crate::detect::{DetectedGame, FileClass, FileClasses, SCAN_LOG_FILE};
use crate::launch::Log;
use crate::state::{PreparedVersion, StateError};

impl Engine {
    /// Seule la réponse de `/info` compte : un serveur plus ancien accepte la demande et l'ignore.
    async fn shares_locations(&self) -> bool {
        let cached = || self.shares_locations.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((supported, at)) = *cached()
            && at.elapsed() < FEATURE_RECHECK
        {
            return supported;
        }
        let Ok(info) = self.client.info().await else {
            return false;
        };
        let supported = info.supports(ServerFeature::SaveLocations);
        *cached() = Some((supported, Instant::now()));
        supported
    }

    /// Avant la comparaison et l'envoi, pour que les autres appareils sachent où chercher. Un échec ne retient rien :
    /// la comparaison se fait de toute façon sur ce qui est suivi ici.
    pub async fn publish_locations(&self, game: &DetectedGame) {
        let state = &self.state;
        let Ok(shared) = state.shared_of(&game.key) else {
            return;
        };
        let known = state.known_locations().unwrap_or_default().remove(&game.key);
        let publication = to_publish(game, known.as_deref().unwrap_or_default(), &shared);
        if publication.add.is_empty() {
            return;
        }
        let print = publication.fingerprint(&shared.received);
        if shared.refused.as_ref() == Some(&print) || !self.shares_locations().await {
            return;
        }
        let texts: Vec<String> = publication.add.iter().map(|n| n.pattern.to_string()).collect();
        let request = UpdateGameRequest {
            add_save_locations: Some(publication.add),
            ..UpdateGameRequest::default()
        };
        let log = Log::named(state.dir(), SCAN_LOG_FILE);
        match self.client.update_game(&game.key, &request).await {
            Ok(summary) => {
                if publication.left_out > 0 {
                    log.write(&format!(
                        "« {} » : {} emplacement(s) suivi(s) seulement sur cet appareil",
                        game.name, publication.left_out
                    ));
                }
                let mut keys: Vec<&GameKey> = keys_of(&summary).collect();
                if !keys.contains(&&game.key) {
                    keys.push(&game.key);
                }
                for key in keys {
                    let _ = state.update_shared(key, |shared| {
                        shared.received.clone_from(&summary.save_locations);
                        shared.published.extend(texts.iter().cloned());
                        shared.refused = None;
                    });
                }
            }
            Err(error) if !refused(&error) => {}
            Err(error) => {
                log.write(&format!(
                    "« {} » : emplacements non partagés, gardés sur cet appareil : {error}",
                    game.name
                ));
                let _ = state.update_shared(&game.key, |shared| shared.refused = Some(print));
            }
        }
    }

    /// Emplacements ajoutés par un autre appareil depuis le scan : leurs fichiers ne sont pas des changements d'ici.
    pub(super) async fn learn_locations(&self, key: &GameKey, classes: &mut Option<FileClasses>, own: &[Entry]) {
        let Some(classes) = classes else {
            return;
        };
        let Ok(Some(summary)) = self.client.game(key).await else {
            return;
        };
        let here: Vec<&LogicalPath> = own.iter().map(|e| &e.path).collect();
        if classes.learn(&summary.save_locations, &here, |_| true) {
            let unfollowed = classes.unfollowed();
            let _ = self.state.update_shared(key, |shared| shared.unfollowed = unfollowed);
            self.classes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key.clone(), classes.clone());
        }
    }

    /// Fichiers d'un emplacement tout juste suivi, différents de la version connue, qu'aucun examen ne comparera : ils
    /// partent quand même, sans version connue, pour finir en conflit au lieu de remplacer la partie d'un autre appareil.
    pub(super) fn take_joining(
        &self,
        game: &DetectedGame,
        reason: SnapshotReason,
    ) -> Result<Option<DetectedGame>, StateError> {
        if game.shared.joining.is_empty() || !matches!(reason, SnapshotReason::Auto | SnapshotReason::Manual) {
            return Ok(None);
        }
        let shared = self.state.shared_of(&game.key)?;
        if reason == SnapshotReason::Auto && !game.steam_cloud && shared.recheck && self.state.auto_retrieve()? {
            return Ok(None);
        }
        let here: BTreeSet<&str> = game.shared.joining.iter().map(|f| f.logical.as_str()).collect();
        if here.iter().any(|path| shared.unfollowed.joining.contains(*path)) {
            self.state.note_played_here(&game.key)?;
            self.forget_head(game)?;
            self.state.update_shared(&game.key, |shared| {
                shared.unfollowed.joining.retain(|path| !here.contains(path.as_str()));
            })?;
        }
        Ok(Some(game.joined_here()))
    }

    /// La partie de cet appareil n'a pas été touchée par la nouvelle tête : la sienne peut suivre sans conflit.
    pub(super) fn only_elsewhere_moved(
        &self,
        key: &GameKey,
        classes: &FileClasses,
        head: &[Entry],
    ) -> Result<bool, StateError> {
        Ok(match self.state.head(key)? {
            Some(base) => classes.same_saves(&base.entries, head),
            None => classes.has_elsewhere(head) && !classes.has_saves(head),
        })
    }

    /// Un fichier repris d'une version précédente, que ni le serveur ni cet appareil n'ont plus, ne bloque pas l'envoi.
    pub(super) fn drop_lost(
        &self,
        version: &PreparedVersion,
        classes: Option<&FileClasses>,
        entries: &mut Vec<Entry>,
        missing: &mut Vec<Sha256>,
    ) {
        let Some(classes) = classes else {
            return;
        };
        let (lost, kept): (Vec<Sha256>, Vec<Sha256>) = std::mem::take(missing).into_iter().partition(|hash| {
            !version.has_source(hash)
                && entries
                    .iter()
                    .filter(|e| e.sha256 == *hash)
                    .all(|e| classes.class(&e.path) == FileClass::Elsewhere)
        });
        *missing = kept;
        if lost.is_empty() {
            return;
        }
        entries.retain(|e| !lost.contains(&e.sha256));
        Log::named(self.state.dir(), SCAN_LOG_FILE).write(&format!(
            "« {} » : {} contenu(s) d'un autre appareil perdu(s) par le serveur, version envoyée sans eux",
            version.game_name,
            lost.len()
        ));
    }
}

/// Un jeu pas encore sur le serveur ou une panne passagère se retente ; un refus, non.
fn refused(error: &ClientError) -> bool {
    !(error.is_temporary() || error.needs_user())
        && matches!(error, ClientError::Api { body, .. } if body.code != ErrorCode::NotFound)
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::Arc;
    use std::time::Duration;

    use savesync_core::SnapshotReason;
    use savesync_core::api::{ErrorBody, PairingRequestList};
    use savesync_server::Config;

    use super::*;
    use crate::client::{DeviceIdentity, PairingOutcome, ServerAddress, ServerClient, probe};
    use crate::engine::tests::{fake_game, write_old};
    use crate::state::LocalState;

    #[test]
    fn a_refusal_is_not_a_failure_to_retry() {
        let api = |status, code| ClientError::Api {
            status,
            body: ErrorBody::new(code, "refus"),
        };
        assert!(refused(&api(409, ErrorCode::TooManyLocations)));
        assert!(refused(&api(422, ErrorCode::InvalidPath)));
        assert!(!refused(&api(404, ErrorCode::NotFound)), "jeu pas encore envoyé");
        assert!(!refused(&api(500, ErrorCode::Internal)));
        assert!(!refused(&ClientError::Unreachable("coupé".into())));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_server_without_the_feature_receives_nothing() {
        const ADMIN: &str = "test-admin-key-0123456789";
        let tmp = tempfile::tempdir().unwrap();
        let server = savesync_server::start(Config::for_tests(tmp.path().join("serveur")))
            .await
            .unwrap();
        let address = ServerAddress::from_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), server.local_addr.port());
        let client = ServerClient::from_probe(&probe(&address).await.unwrap()).unwrap();
        let pending = client.start_pairing(&DeviceIdentity::current()).await.unwrap();
        let requests = format!("{}/api/v1/pairing-requests", client.base_url());
        let _: PairingRequestList = client
            .http()
            .get(&requests)
            .bearer_auth(ADMIN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let approve = format!("{requests}/{}/approve", pending.request_id);
        client.http().post(approve).bearer_auth(ADMIN).send().await.unwrap();
        let outcome = client
            .wait_for_approval_every(&pending, Duration::from_millis(50))
            .await
            .unwrap();
        let PairingOutcome::Approved { token, .. } = outcome else {
            panic!("appairage non approuvé");
        };
        let state = Arc::new(LocalState::open(&tmp.path().join("etat")).unwrap());
        let engine = Engine::new(Arc::clone(&state), client.with_token(token));
        let save = tmp.path().join("1.sav");
        write_old(&save, b"partie");
        let game = fake_game("steam:504230", &[("<xdgData>/Celeste/Saves/1.sav", &save)]);

        *engine.shares_locations.lock().unwrap() = Some((false, Instant::now()));
        engine.backup(&game, SnapshotReason::Auto).await.unwrap();
        engine.publish_locations(&game).await;
        let summary = engine.client.game(&game.key).await.unwrap().unwrap();
        assert!(summary.save_locations.is_empty());
        let shared = state.shared_of(&game.key).unwrap();
        assert!(shared.published.is_empty() && shared.refused.is_none());

        *engine.shares_locations.lock().unwrap() = None;
        engine.publish_locations(&game).await;
        let summary = engine.client.game(&game.key).await.unwrap().unwrap();
        assert_eq!(
            summary.save_locations[0].pattern.as_str(),
            "<xdgData>/Celeste/Saves/*.sav",
            "publié dès que le serveur l'annonce"
        );
        server.shutdown().await.unwrap();
    }
}
