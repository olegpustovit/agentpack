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

/// The terminal panel's height and the terminal's text size, where chosen.
pub type TerminalSizes = [Option<f32>; 2];

pub fn load_terminal_sizes(config: &Path) -> TerminalSizes {
    let text = fs::read_to_string(config.join("terminal")).unwrap_or_default();
    let mut sizes = text.split_whitespace().map(|size| size.parse().ok().filter(|size: &f32| size.is_finite() && *size > 0.0));
    [sizes.next().flatten(), sizes.next().flatten()]
}

pub fn save_terminal_sizes(config: &Path, sizes: TerminalSizes) -> io::Result<()> {
    let [height, zoom] = sizes.map(Option::unwrap_or_default);
    crate::disk::replace(&config.join("terminal"), format!("{height} {zoom}\n").as_bytes())
}

/// The groups folded in the Build list.
pub fn load_folded(config: &Path) -> Vec<std::rc::Rc<str>> {
    let keys: Vec<Box<str>> = fs::read(config.join("folded")).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    keys.into_iter().map(Into::into).collect()
}

pub fn save_folded(config: &Path, keys: &[std::rc::Rc<str>]) -> io::Result<()> {
    let keys: Vec<&str> = keys.iter().map(AsRef::as_ref).collect();
    crate::disk::replace(&config.join("folded"), &serde_json::to_vec(&keys)?)
}

#[cfg(test)]
#[test]
fn folded_groups_round_trip_and_ignore_a_damaged_file() {
    let config = std::env::temp_dir().join(format!("ap-folded-{}", std::process::id()));
    assert!(load_folded(&config).is_empty());
    let keys = ["/work/a \"b\"\n".into(), "agents".into()];
    save_folded(&config, &keys).unwrap();
    assert_eq!(load_folded(&config), keys);
    fs::write(config.join("folded"), "[1").unwrap();
    assert!(load_folded(&config).is_empty());
    fs::remove_dir_all(config).unwrap();
}

#[cfg(test)]
#[test]
fn terminal_sizes_round_trip_and_ignore_what_is_no_size() {
    let config = std::env::temp_dir().join(format!("ap-terminal-{}", std::process::id()));
    assert_eq!(load_terminal_sizes(&config), [None, None]);
    for sizes in [[Some(312.5), None], [None, Some(15.0)], [None, None]] {
        save_terminal_sizes(&config, sizes).unwrap();
        assert_eq!(load_terminal_sizes(&config), sizes);
    }
    fs::write(config.join("terminal"), "NaN -3").unwrap();
    assert_eq!(load_terminal_sizes(&config), [None, None]);
    fs::remove_dir_all(config).unwrap();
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
