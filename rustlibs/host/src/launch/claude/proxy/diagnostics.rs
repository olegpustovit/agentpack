use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};
#[cfg(unix)]
use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt};
use std::{
    env,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Instant, SystemTime},
};

pub(super) struct Diagnostics {
    file: Mutex<File>,
    started: Instant,
}

impl Diagnostics {
    pub(super) fn open(project: &Path) -> Result<Self, String> {
        let directory = match env::var("AGENTPACK_PROXY_LOG_DIR") {
            Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
            _ => {
                let home = crate::libraries::agentpack_home()
                    .ok_or("cannot find the Agentpack home")?;
                crate::cli::definition::state_dir(&home, project).join("proxy-logs")
            }
        };
        crate::launch::files::private_dir(&directory)?;
        let now = DateTime::<Utc>::from(SystemTime::now());
        let pid = std::process::id();
        let path = directory.join(format!("proxy-{}-{pid}.jsonl", now.format("%Y%m%dT%H%M%SZ")));
        #[cfg(unix)]
        let file = OpenOptions::new()
            .mode(0o600)
            .create_new(true)
            .write(true)
            .open(&path);
        #[cfg(windows)]
        let file = crate::platform::open_private(&path, true, true);
        let file = file.map_err(|error| format!("create Claude proxy log: {error}"))?;
        let latest = json!({"path":path,"started_at":stamp(now),"pid":pid});
        crate::launch::files::write_private(
            &directory.join("latest.json"),
            &serde_json::to_vec_pretty(&latest).unwrap(),
        )?;
        Ok(Self {
            file: Mutex::new(file),
            started: Instant::now(),
        })
    }

    pub(super) fn event(&self, kind: &str, mut fields: Value) {
        fields["kind"] = kind.into();
        fields["ts"] = stamp(SystemTime::now().into()).into();
        fields["elapsed_ms"] = json!(self.started.elapsed().as_millis() as u64);
        let mut data = serde_json::to_vec(&fields).unwrap();
        data.push(b'\n');
        if !self.file.lock().is_ok_and(|mut file| {
            file.write_all(&data).and_then(|()| file.sync_data()).is_ok()
        }) {
            super::record_failure();
        }
    }
}

fn stamp(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}
