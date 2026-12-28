use std::fs;
use std::path::Path;
use std::process::ExitCode;

const LIBRARIES: &[&str] = &["pm", "db", "ap_abi", "ap_mem"];

fn fields(input: &str, delimiter: char) -> impl Iterator<Item = &str> {
    let mut quote = None;
    let mut escaped = false;
    let mut brackets: usize = 0;
    input.split(move |ch| {
        if let Some(end) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' && end == '"' {
                escaped = true;
            } else if ch == end {
                quote = None;
            }
        } else if ch == delimiter && brackets == 0 {
            return true;
        } else {
            match ch {
                '\'' | '"' => quote = Some(ch),
                '[' if delimiter == ',' => brackets += 1,
                ']' if delimiter == ',' => brackets = brackets.saturating_sub(1),
                _ => {}
            }
        }
        false
    })
}

fn string(value: &str) -> Option<&str> {
    let quote @ ('\'' | '"') = value.chars().next()? else {
        return None;
    };
    let value = value.strip_prefix(quote)?.strip_suffix(quote)?;
    (!value.contains(quote) && !(quote == '"' && value.contains('\\'))).then_some(value)
}

fn key(value: &str) -> &str {
    let value = value.trim();
    string(value).unwrap_or(value)
}

fn dependency_table(name: &str) -> bool {
    matches!(
        key(name),
        "dependencies"
            | "build-dependencies"
            | "dev-dependencies"
            | "build_dependencies"
            | "dev_dependencies"
    )
}

const PM_DEPENDENCIES: &[(&str, &str)] = &[
    (
        "[dependencies]",
        r#"toml_edit = { version = "0.25", default-features = false, features = ["parse"] }"#,
    ),
    (
        "[target.'cfg(windows)'.dependencies]",
        r#"windows-sys = { version = "0.61.2", features = ["Wdk_Storage_FileSystem", "Win32_Security", "Win32_Storage_FileSystem", "Win32_System_IO", "Win32_System_Ioctl", "Win32_System_SystemServices"] }"#,
    ),
];

fn check_dependency(root: &Path, directory: &Path, table: &str, line: &str) -> Result<(), String> {
    if directory == root.join("pm") && PM_DEPENDENCIES.contains(&(table, line)) {
        return Ok(());
    }
    let (name, spec) = line
        .split_once('=')
        .ok_or("expected a dependency assignment")?;
    let name = key(name);
    if !matches!(name, "ap_abi" | "ap_mem" | "cc") {
        return Err(format!("dependency {name} is outside the allowlist"));
    }

    let mut has_path = false;
    let spec = spec.trim();
    if let Some(table) = spec
        .strip_prefix('{')
        .and_then(|spec| spec.strip_suffix('}'))
    {
        for field in fields(table, ',').filter(|field| !field.trim().is_empty()) {
            let (field, value) = field
                .split_once('=')
                .ok_or("expected an inline dependency field")?;
            match key(field) {
                "path" => {
                    let value =
                        string(value.trim()).ok_or("expected a plain quoted dependency path")?;
                    let path = directory.join(value);
                    let resolved = path
                        .canonicalize()
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    if !resolved.starts_with(root) {
                        return Err(format!("path for {name} escapes rustlibs: {value}"));
                    }
                    has_path = true;
                }
                "package" if string(value.trim()) != Some(name) => {
                    return Err(format!("dependency {name} renames another package"));
                }
                "workspace" | "git" | "registry" | "registry-index" => {
                    return Err(format!("unsupported source for {name}: {}", key(field)));
                }
                _ => {}
            }
        }
    } else if string(spec).is_none() {
        return Err(format!("unsupported dependency specification for {name}"));
    }
    if name != "cc" && !has_path {
        return Err(format!("dependency {name} requires a local path"));
    }
    Ok(())
}

fn check_manifest(root: &Path, directory: &Path, manifest: &str) -> Result<(), String> {
    // shortcut: dependencies use single-line assignments in explicit tables; extend for multiline or dotted declarations.
    let mut dependencies = None;
    let mut at_root = true;
    for (index, line) in manifest.lines().enumerate() {
        let error_at = |error| {
            format!(
                "{}:{}: {error}",
                directory.join("Cargo.toml").display(),
                index + 1
            )
        };
        let line = fields(line, '#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if let Some(table) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            at_root = false;
            let table = table.trim_matches(['[', ']']);
            let parts: Vec<_> = fields(table, '.').collect();
            let section = if key(parts[0]) == "target" {
                if parts.len() < 3 {
                    return Err(error_at("use an explicit target dependency table".into()));
                }
                &parts[2..]
            } else {
                &parts[..]
            };
            dependencies = dependency_table(section[0]).then_some(line);
            if dependencies.is_some() && (section.len() != 1 || line.starts_with("[[")) {
                return Err(error_at(
                    "use dependency assignments in the dependency table".into(),
                ));
            }
        } else if let Some(table) = dependencies {
            check_dependency(root, directory, table, line).map_err(error_at)?;
        } else if at_root {
            let first = fields(line.split_once('=').map_or(line, |(left, _)| left), '.')
                .next()
                .unwrap_or_default();
            if dependency_table(first) || key(first) == "target" {
                return Err(error_at("use an explicit dependency table".into()));
            }
        }
    }
    Ok(())
}

fn deps() -> Result<(), String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|error| format!("locating rustlibs: {error}"))?;
    let mut directories: Vec<_> = LIBRARIES.iter().map(|library| root.join(library)).collect();
    let entries = fs::read_dir(&root).map_err(|error| format!("{}: {error}", root.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("{}: {error}", root.display()))?;
        if entry.file_name().to_string_lossy().starts_with("harness_")
            && entry.path().join("Cargo.toml").is_file()
        {
            directories.push(entry.path());
        }
    }
    directories.sort();
    for directory in directories {
        let path = directory.join("Cargo.toml");
        let manifest =
            fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        check_manifest(&root, &directory, &manifest)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args != ["deps"] {
        eprintln!("usage: gate deps");
        return ExitCode::FAILURE;
    }
    match deps() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gate deps: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_pm_dependencies_to_their_manifest_tables() {
        let root = Path::new("rustlibs");
        let pm = root.join("pm");
        for (table, dependency) in PM_DEPENDENCIES {
            let approved = format!(
                "{table}
{dependency}"
            );
            assert!(check_manifest(root, &pm, &approved).is_ok());
            assert!(check_manifest(root, &root.join("db"), &approved).is_err());
            assert!(check_manifest(
                root,
                &pm,
                &format!(
                    "[dev-dependencies]
{dependency}"
                )
            )
            .is_err());
        }
    }

    #[test]
    fn checks_names_and_paths() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .unwrap();
        let dir = root.join("pm");
        let check = |manifest| check_manifest(&root, &dir, manifest);
        assert!(check("[dependencies] # comment\nap_mem = { features = ['one', 'two'], path = '../ap_mem' }\n[build-dependencies]\ncc = '1'").is_ok());
        assert!(check("[target.'cfg(unix)'.dev-dependencies]\nserde = '1'")
            .unwrap_err()
            .contains("outside the allowlist"));
        assert!(check("[dependencies]\nap_mem = { path = '../..' }")
            .unwrap_err()
            .contains("escapes rustlibs"));
        assert!(
            check("[dependencies]\nap_mem = { path = '../ap_mem', package = 'serde' }")
                .unwrap_err()
                .contains("renames another package")
        );
        assert!(check("[dependencies]\nap_mem = { workspace = true }").is_err());
        assert!(check("[dependencies.serde]\nversion = '1'").is_err());
    }
}
