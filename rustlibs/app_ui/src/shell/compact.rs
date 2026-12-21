//! Compact-width navigation (< 700 pt).
pub const REGULAR_MIN_WIDTH_PT: f32 = 700.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BottomTab {
    Agents,
    Build,
    System,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompactPane {
    List,
    Chat(Box<str>),
    Subagent { session: Box<str>, id: Box<str> },
}

impl CompactPane {
    pub fn back(&self) -> Option<Self> {
        match self {
            CompactPane::List => None,
            CompactPane::Chat(_) => Some(CompactPane::List),
            CompactPane::Subagent { session, .. } => Some(CompactPane::Chat(session.clone())),
        }
    }

    pub fn shows_back(&self) -> bool {
        !matches!(self, CompactPane::List)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_navigation_back() {
        let chat = CompactPane::Chat(Box::from("s1"));
        assert!(chat.shows_back());
        assert_eq!(chat.back().unwrap(), CompactPane::List);
    }
}
