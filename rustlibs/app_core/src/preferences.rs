use std::{fs, io, path::Path};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub fn load(config: &Path) -> Self {
        match fs::read(config.join("theme")).as_deref() {
            Ok(b"light\n") => Self::Light,
            Ok(b"dark\n") => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn save(self, config: &Path) -> io::Result<()> {
        let bytes: &[u8] = match self {
            Self::System => b"system\n",
            Self::Light => b"light\n",
            Self::Dark => b"dark\n",
        };
        crate::disk::replace(&config.join("theme"), bytes)
    }
}

#[cfg(test)]
#[test]
fn appearance_round_trips_and_defaults_to_system() {
    let config = std::env::temp_dir().join(format!("ap-theme-{}", std::process::id()));
    assert_eq!(ThemePreference::load(&config), ThemePreference::System);
    for choice in [
        ThemePreference::Dark,
        ThemePreference::Light,
        ThemePreference::System,
    ] {
        choice.save(&config).unwrap();
        assert_eq!(ThemePreference::load(&config), choice);
    }
    fs::write(config.join("theme"), "unknown").unwrap();
    assert_eq!(ThemePreference::load(&config), ThemePreference::System);
    fs::remove_dir_all(config).unwrap();
}
