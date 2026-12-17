use super::{command::probe, *};
use crate::state::obs::{self, runtime::Runtime};
use serde::Deserialize;
use serde_json::{json, Map};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    path::PathBuf,
    process::Command,
    sync::{mpsc, OnceLock, Weak},
    thread,
    time::{Duration, Instant},
};

static SCHEMA: OnceLock<Value> = OnceLock::new();
const TTL: Duration = Duration::from_secs(30);

fn schema() -> &'static [Value] {
    SCHEMA.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../../internal/harness/omp/settings-ui.json"
        ))
        .expect("OMP settings schema")
    })["settings"]
        .as_array()
        .expect("OMP settings")
}

fn network(db: &mut Handle) -> Result<BTreeMap<String, Value>, Failure> {
    let mut values = BTreeMap::new();
    bound_rows(
        db,
        DB_PREPARE,
        b"SELECT key,value FROM omp_settings",
        &[],
        2,
        |row| {
            let key = db_string(row)?;
            let value = db_string(row)?;
            if let Ok(value) = serde_json::from_str(&value) {
                values.insert(key, value);
            }
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    Ok(values)
}

#[derive(Default)]
pub(in crate::gateway) struct Settings {
    values: Option<(Instant, String, Map<String, Value>)>,
    models: Option<(Instant, Value)>,
}

pub(in crate::gateway) fn settings(
    g: &mut Gateway,
    request: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    if matches!(request.method(), Method::Get | Method::Head) {
        let network = network(g.db)?;
        if g.project_omp
            .values
            .as_ref()
            .is_none_or(|(at, ..)| at.elapsed() >= TTL)
        {
            let (version, values) = native_settings();
            if values.is_err() {
                record_failure(g, "Could not read local OMP settings");
            }
            g.project_omp.values = Some((Instant::now(), version, values.unwrap_or_default()));
        }
        let (_, version, values) = g.project_omp.values.as_ref().unwrap();
        return super::json(
            json!({"network": network, "schema": schema(), "values": values, "version": version}),
        );
    }
    let key = call.param("key")?;
    if request.method() == &Method::Put {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            value: Option<Value>,
        }
        let input: Input = read(request)?;
        let selector = schema().iter().find(|setting| setting["key"] == key);
        let entry = schema().iter().any(|setting| {
            setting["type"] == "record"
                && setting["key"].as_str().is_some_and(|parent| {
                    key.strip_prefix(parent)
                        .and_then(|tail| tail.strip_prefix('.'))
                        .is_some_and(|tail| !tail.is_empty())
                })
        });
        if selector.is_none() && !entry {
            return Err((400, "unknown OMP setting"));
        }
        let value = input.value.unwrap_or(Value::Null);
        if let Some(setting) = selector {
            if let Err(message) = validate(&key, setting, &value) {
                return Ok(error(400, &message));
            }
        } else if value.is_null() {
            return Ok(error(400, &format!("unknown OMP setting {key:?}")));
        }
        exec(g.db, &[b"INSERT INTO omp_settings(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", &text_param(&key), &text_param(&value.to_string())])?;
    } else {
        let prefix = format!("{key}.");
        exec(
            g.db,
            &[
                b"DELETE FROM omp_settings WHERE key=? OR substr(key,1,?)=?",
                &text_param(&key),
                &integer(prefix.chars().count() as i64),
                &text_param(&prefix),
            ],
        )?;
    }
    let network = network(g.db)?;
    if write_overlay(g.archive.home, &network).is_err() {
        record_failure(g, "Could not write OMP overlay");
        return Err(UNAVAILABLE);
    }
    super::json(json!({"network": network}))
}

pub(in crate::gateway) fn models(
    g: &mut Gateway,
    _: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    if g.project_omp
        .models
        .as_ref()
        .is_none_or(|(at, _)| at.elapsed() >= TTL)
    {
        match native_models() {
            Ok(models) => g.project_omp.models = Some((Instant::now(), models)),
            Err(message) => {
                record_failure(g, "Could not read OMP models");
                return Ok(error(502, &message));
            }
        }
    }
    super::json(json!({"models": g.project_omp.models.as_ref().unwrap().1}))
}

fn executable() -> Option<PathBuf> {
    let configured = std::env::var("OMP_PATH").unwrap_or_default();
    let name = configured.trim();
    let name = if name.is_empty() { "omp" } else { name };
    if name.contains(['/', '\\']) || Path::new(name).is_absolute() {
        return Path::new(name).is_file().then(|| PathBuf::from(name));
    }
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path).filter(|p| p.is_absolute()) {
        let candidate = directory.join(name);
        #[cfg(windows)]
        let candidate = if candidate.extension().is_none() {
            ["com", "exe", "bat", "cmd"]
                .into_iter()
                .map(|ext| candidate.with_extension(ext))
                .find(|path| path.is_file())
                .unwrap_or(candidate)
        } else {
            candidate
        };
        if let Ok(metadata) = candidate.metadata() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    continue;
                }
            }
            if metadata.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn native_settings() -> (String, Result<Map<String, Value>, String>) {
    let Some(executable) = executable() else {
        return (String::new(), Ok(Map::new()));
    };
    let version = match probe(Command::new(&executable).arg("--version"), 10).and_then(|out| {
        let version = String::from_utf8_lossy(out.success()?);
        let version = version.trim();
        Ok(version.strip_prefix("omp/").unwrap_or(version).to_owned())
    }) {
        Ok(version) => version,
        Err(err) => return (String::new(), Err(err)),
    };
    let values = (|| {
        let output = probe(
            Command::new(executable)
                .current_dir(std::env::temp_dir())
                .args(["config", "list", "--json"]),
            20,
        )?;
        let listed: Map<String, Value> =
            serde_json::from_slice(output.success()?).map_err(|_| "invalid OMP settings output")?;
        Ok(schema()
            .iter()
            .filter_map(|setting| {
                let key = setting["key"].as_str()?;
                Some((key.to_owned(), listed.get(key)?.get("value")?.clone()))
            })
            .collect())
    })();
    (version, values)
}

fn native_models() -> Result<Value, String> {
    let Some(executable) = executable() else {
        return Ok(json!([]));
    };
    let output = probe(
        Command::new(executable).args(["models", "--json", "--kind", "all"]),
        30,
    )?;
    #[derive(Deserialize)]
    struct ModelList {
        models: Option<Vec<Value>>,
    }
    let listed: ModelList =
        serde_json::from_slice(output.success()?).map_err(|_| "invalid OMP models output")?;
    Ok(json!(listed.models.unwrap_or_default()))
}

fn validate(key: &str, setting: &Value, value: &Value) -> Result<(), String> {
    let kind = setting["type"].as_str().unwrap_or_default();
    let choices = setting["values"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let matches = match kind {
        "boolean" => value.is_boolean(),
        "number" => value.is_number(),
        "string" => value.is_string(),
        "enum" => value.is_string() && (choices.is_empty() || choices.contains(value)),
        "array" => value.is_array(),
        "record" => value.is_object(),
        _ => false,
    };
    if !matches {
        return Err(if kind == "enum" {
            format!(
                "Valid values: {}",
                choices
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            format!("{key} expects a {kind} value")
        });
    }
    let Some(executable) = executable() else {
        return Ok(());
    };
    let temp = tempfile::tempdir().map_err(|_| "could not create OMP validation directory")?;
    let literal = value.to_string();
    let mut command = Command::new(executable);
    command
        .current_dir(temp.path())
        .env("PI_CODING_AGENT_DIR", temp.path().join("agent"))
        .args([
            "config",
            "set",
            "--",
            key,
            value.as_str().unwrap_or(&literal),
        ]);
    let result = probe(&mut command, 20)?;
    if result.code.is_some_and(|code| code > 0) {
        let output = String::from_utf8_lossy(&result.stderr);
        let fallback = String::from_utf8_lossy(&result.stdout);
        let line = if output.trim().is_empty() {
            &fallback
        } else {
            &output
        }
        .trim()
        .lines()
        .next()
        .unwrap_or_default();
        return Err(line.strip_prefix("Error: ").unwrap_or(line).to_owned());
    }
    result.success().map(|_| ())
}

fn write_overlay(home: &Path, values: &BTreeMap<String, Value>) -> Result<(), String> {
    let dir = home.join("omp");
    let path = dir.join("settings.yml");
    if values.is_empty() {
        return match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.to_string()),
        };
    }
    let mut tree = Map::new();
    for (key, value) in values {
        let mut table = &mut tree;
        let mut parts = key.split('.').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                table.insert(part.to_owned(), value.clone());
                break;
            }
            table = table
                .entry(part)
                .or_insert_with(|| Value::Object(Map::new()))
                .as_object_mut()
                .ok_or("conflicting OMP settings")?;
        }
    }
    // JSON flow mappings are valid YAML and preserve setting types.
    let bytes = serde_json::to_vec_pretty(&tree).map_err(|err| err.to_string())?;
    if std::fs::read(&path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    let mut mkdir = std::fs::DirBuilder::new();
    mkdir.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        mkdir.mode(0o700);
    }
    mkdir.create(&dir).map_err(|err| err.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(|err| err.to_string())?;
    tmp.write_all(&bytes).map_err(|err| err.to_string())?;
    tmp.persist(path).map_err(|err| err.to_string())?;
    Ok(())
}

pub(in crate::gateway) struct Overlay {
    stop: Option<mpsc::Sender<()>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Overlay {
    pub(in crate::gateway) fn start(home: &Path, logs: &Arc<Runtime>) -> Result<Self, String> {
        let (stop, recv) = mpsc::channel();
        let home = home.to_owned();
        let logs = Arc::downgrade(logs);
        let worker = thread::Builder::new()
            .name("gateway.omp_settings".into())
            .spawn(move || {
                let result = libraries::load_pinned("db")
                    .and_then(|lib| crate::state::bootstrap::open(&home, &lib));
                let Ok(mut db) = result else {
                    overlay_failure(&logs);
                    return;
                };
                loop {
                    // Keep the database snapshot through publication so a stale overlay cannot win a concurrent local write.
                    let result = transaction(&mut db, true, |db| {
                        write_overlay(&home, &network(db)?).map_err(|_| UNAVAILABLE)
                    });
                    if result.is_err() {
                        overlay_failure(&logs);
                    }
                    if !matches!(recv.recv_timeout(TTL), Err(mpsc::RecvTimeoutError::Timeout)) {
                        break;
                    }
                }
            })
            .map_err(|err| err.to_string())?;
        Ok(Self {
            stop: Some(stop),
            worker: Some(worker),
        })
    }
}

fn overlay_failure(logs: &Weak<Runtime>) {
    if let Some(logs) = logs.upgrade() {
        let mut event = obs::Event::new(
            &logs.node,
            "gateway",
            "background",
            "gateway.omp_settings",
            "",
        );
        event.fail("Could not refresh OMP overlay");
        logs.record(event);
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
