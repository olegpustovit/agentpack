pub mod auth;
pub mod client;
pub mod conversation;
mod disk;
pub mod events;
pub mod gateway;
pub mod images;
pub mod intents;
pub mod markdown;
pub mod notify;
pub mod readers;
pub mod snapshot;
pub mod chat_config;
#[cfg(any(feature = "fixtures", test))]
mod context;
pub mod prompt;
pub mod review;
pub mod store;
pub mod terminal;

#[cfg(any(feature = "fixtures", test))]
pub mod fixtures;

#[cfg(test)]
mod tests {
    use super::store::Store;

    #[test]
    fn title_returns_to_agentpack_after_two_toggles() {
        let mut store = Store::default();
        store.toggle_title();
        assert_eq!(store.title, "Ready");
        store.toggle_title();
        assert_eq!(store.title, "Agentpack");
    }
}
