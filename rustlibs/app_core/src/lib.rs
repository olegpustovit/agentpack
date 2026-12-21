pub struct Store {
    pub title: &'static str,
}

impl Default for Store {
    fn default() -> Self {
        Self { title: "Agentpack" }
    }
}

impl Store {
    pub fn toggle_title(&mut self) {
        self.title = if self.title == "Agentpack" {
            "Ready"
        } else {
            "Agentpack"
        };
    }
}

#[cfg(test)]
mod tests {
    use super::Store;

    #[test]
    fn title_returns_to_agentpack_after_two_toggles() {
        let mut store = Store::default();
        store.toggle_title();
        assert_eq!(store.title, "Ready");
        store.toggle_title();
        assert_eq!(store.title, "Agentpack");
    }
}
