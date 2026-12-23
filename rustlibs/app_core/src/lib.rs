pub mod auth;
pub mod chat_config;
pub mod chat_controls;
pub mod client;
mod context;
pub mod conversation;
mod disk;
pub mod drafts;
pub mod events;
pub mod gateway;
pub mod images;
pub mod intents;
pub mod highlight;
pub mod markdown;
pub mod notify;
pub mod preferences;
pub mod prompt;
pub mod push;
pub mod readers;
pub mod recall;
pub mod review;
pub mod snapshot;
pub mod store;
pub mod terminal;
pub mod text;
pub mod time;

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
