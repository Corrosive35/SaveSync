use serde::Serialize;

use crate::text;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Unlinked,
    Setup,
    NeedsLink,
    Busy,
    Offline,
    Attention,
    UpToDate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayIcon {
    Ok,
    Busy,
    Attention,
    Offline,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub linked: bool,
    pub setup: bool,
    pub reachable: Option<bool>,
    pub needs_user: Option<String>,
    pub busy: Vec<String>,
    pub retrieving: Vec<String>,
    pub queued_games: usize,
    pub review: usize,
    pub problems: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusView {
    pub health: Health,
    pub headline: String,
    pub linked: bool,
    pub server_name: Option<String>,
    pub device_name: Option<String>,
    pub last_backup_ms: Option<i64>,
    pub queued_games: usize,
    pub review: usize,
    pub problems: usize,
    pub busy: Vec<String>,
    pub message: Option<String>,
}

pub fn health(facts: &Facts) -> Health {
    if !facts.linked {
        Health::Unlinked
    } else if facts.setup {
        Health::Setup
    } else if facts.needs_user.is_some() {
        Health::NeedsLink
    } else if !facts.busy.is_empty() || !facts.retrieving.is_empty() {
        Health::Busy
    } else if facts.reachable == Some(false) {
        Health::Offline
    } else if facts.review > 0 || facts.problems > 0 {
        Health::Attention
    } else {
        Health::UpToDate
    }
}

pub fn headline(health: Health, facts: &Facts) -> String {
    match health {
        Health::Unlinked => text::STATUS_UNLINKED.into(),
        Health::Setup => text::STATUS_SETUP.into(),
        Health::NeedsLink => text::STATUS_NEEDS_LINK.into(),
        Health::Busy if facts.busy.is_empty() => text::STATUS_RETRIEVING.into(),
        Health::Busy => text::STATUS_BUSY.into(),
        Health::Offline => text::STATUS_OFFLINE.into(),
        Health::Attention => text::review(facts.review + facts.problems),
        Health::UpToDate => text::STATUS_UP_TO_DATE.into(),
    }
}

pub fn view(
    facts: &Facts,
    server_name: Option<String>,
    device_name: Option<String>,
    last_backup_ms: Option<i64>,
) -> StatusView {
    let health = health(facts);
    StatusView {
        health,
        headline: headline(health, facts),
        linked: facts.linked,
        server_name,
        device_name,
        last_backup_ms,
        queued_games: facts.queued_games,
        review: facts.review,
        problems: facts.problems,
        busy: facts.busy.iter().chain(&facts.retrieving).cloned().collect(),
        message: facts.needs_user.clone(),
    }
}

impl StatusView {
    pub fn tray_icon(&self) -> TrayIcon {
        match self.health {
            Health::UpToDate => TrayIcon::Ok,
            Health::Busy => TrayIcon::Busy,
            Health::Offline => TrayIcon::Offline,
            Health::Unlinked | Health::Setup | Health::NeedsLink | Health::Attention => TrayIcon::Attention,
        }
    }

    pub fn tooltip(&self) -> String {
        let detail = match self.health {
            Health::Offline => Some(text::waiting(self.queued_games)),
            Health::Busy => (!self.busy.is_empty()).then(|| self.busy.join(", ")),
            Health::UpToDate | Health::Attention => self.server_name.as_ref().map(|name| format!("Serveur {name}")),
            Health::Unlinked | Health::Setup | Health::NeedsLink => None,
        };
        text::tooltip(&self.headline, detail.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked() -> Facts {
        Facts {
            linked: true,
            reachable: Some(true),
            ..Facts::default()
        }
    }

    #[test]
    fn health_priorities() {
        assert_eq!(health(&Facts::default()), Health::Unlinked);
        assert_eq!(health(&linked()), Health::UpToDate);
        assert_eq!(
            health(&Facts {
                reachable: None,
                ..linked()
            }),
            Health::UpToDate,
            "pas encore de réponse du serveur : rien d'alarmant"
        );
        let offline = Facts {
            reachable: Some(false),
            queued_games: 2,
            ..linked()
        };
        assert_eq!(health(&offline), Health::Offline);
        let busy = Facts {
            busy: vec!["Hades".into()],
            ..offline.clone()
        };
        assert_eq!(health(&busy), Health::Busy);
        let review = Facts { review: 1, ..linked() };
        assert_eq!(health(&review), Health::Attention);
        assert_eq!(
            health(&Facts {
                review: 1,
                ..offline.clone()
            }),
            Health::Offline
        );
        let revoked = Facts {
            needs_user: Some("refusé".into()),
            busy: vec!["Hades".into()],
            ..linked()
        };
        assert_eq!(health(&revoked), Health::NeedsLink);
        assert_eq!(health(&Facts { setup: true, ..revoked }), Health::Setup);
    }

    #[test]
    fn tray_follows_health() {
        let offline = view(
            &Facts {
                reachable: Some(false),
                queued_games: 2,
                ..linked()
            },
            Some("Tower".into()),
            None,
            None,
        );
        assert_eq!(offline.tray_icon(), TrayIcon::Offline);
        assert_eq!(offline.headline, "Serveur injoignable");
        assert_eq!(
            offline.tooltip(),
            "SaveSync · Serveur injoignable\n2 jeux seront sauvegardés dès son retour"
        );

        let ok = view(&linked(), Some("Tower".into()), None, Some(1));
        assert_eq!(ok.tray_icon(), TrayIcon::Ok);
        assert_eq!(ok.tooltip(), "SaveSync · Tout est sauvegardé\nServeur Tower");

        let attention = view(
            &Facts {
                review: 1,
                problems: 1,
                ..linked()
            },
            None,
            None,
            None,
        );
        assert_eq!(attention.tray_icon(), TrayIcon::Attention);
        assert_eq!(attention.headline, "2 jeux à vérifier");

        let busy = view(
            &Facts {
                busy: vec!["Hades".into(), "Celeste".into()],
                ..linked()
            },
            None,
            None,
            None,
        );
        assert_eq!(busy.tray_icon(), TrayIcon::Busy);
        assert_eq!(busy.tooltip(), "SaveSync · Sauvegarde en cours…\nHades, Celeste");

        let retrieving = view(
            &Facts {
                retrieving: vec!["Hades".into()],
                ..linked()
            },
            None,
            None,
            None,
        );
        assert_eq!(retrieving.tray_icon(), TrayIcon::Busy);
        assert_eq!(retrieving.tooltip(), "SaveSync · Récupération en cours…\nHades");

        let unlinked = view(&Facts::default(), None, None, None);
        assert_eq!(unlinked.tray_icon(), TrayIcon::Attention);
        assert_eq!(unlinked.tooltip(), "SaveSync · Pas encore relié à un serveur");
    }
}
