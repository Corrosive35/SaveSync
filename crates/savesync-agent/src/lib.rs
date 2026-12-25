#![forbid(unsafe_code)]

pub mod client;
pub mod covers;
pub mod custom;
pub mod detect;
pub mod diagnose;
pub mod engine;
pub mod launch;
pub mod launch_options;
pub mod registry;
pub mod restore;
pub mod retry;
pub mod state;
pub mod sync;

pub use savesync_core;

#[cfg(test)]
mod tests {
    #[test]
    fn the_shared_contract_is_linked() {
        assert_eq!(savesync_core::api::DEFAULT_PORT, 7420);
        assert_eq!(savesync_core::api::MDNS_SERVICE, "_savesync._tcp");
        let key = savesync_core::GameKey::non_steam_from_name("Celeste");
        assert_eq!(key.to_string(), "nonsteam:celeste");
    }
}
