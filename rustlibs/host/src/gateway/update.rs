use super::*;
use crate::state::obs;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::Path,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

const REPO: &str = "https://github.com/olegpustovit/agentpack";
const LATEST: &str = "https://api.github.com/repos/olegpustovit/agentpack/releases/latest";
const CHECK_ERROR: Failure = (502, "could not check the latest release");
const APP_UPDATE: Failure = (
    409,
    "Update Agentpack from the app menu (Check for Updates)",
);
const METADATA_ERROR: Failure = (502, "GitHub returned invalid release metadata");

#[derive(Default)]
pub(super) struct Updates {
    current: Arc<Mutex<Status>>,
    starting: Arc<AtomicBool>,
    checks: Arc<AtomicUsize>,
    releases: Arc<Mutex<Option<(Instant, Release)>>>,
}

#[derive(Serialize)]
struct Status {
    state: &'static str,
    error: String,
    #[serde(skip_serializing_if = "str::is_empty")]
    phase: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    version: String,
}
impl Default for Status {
    fn default() -> Self {
        Self {
            state: "idle",
            error: String::new(),
            phase: "",
            version: String::new(),
        }
    }
}

#[derive(Clone, Serialize)]
struct Release {
    version: String,
    url: String,
}

pub(super) fn https(timeout: Duration, redirects: u32) -> ureq::Agent {
    use ureq::tls::{Certificate, RootCerts, TlsConfig};
    let roots: RootCerts = rustls_native_certs::load_native_certs()
        .certs
        .into_iter()
        .map(|certificate| Certificate::from_der(certificate.as_ref()).to_owned())
        .collect::<Vec<_>>()
        .into();
    #[allow(deprecated)]
    let tls = TlsConfig::builder()
        .root_certs(roots)
        .unversioned_rustls_crypto_provider(rustls::crypto::ring::default_provider().into())
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .max_redirects(redirects)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

fn parse_release(body: &[u8]) -> Result<Release, Failure> {
    #[derive(Deserialize)]
    struct Metadata {
        tag_name: String,
        html_url: String,
    }
    let Metadata { tag_name, html_url } =
        serde_json::from_slice(body).map_err(|_| METADATA_ERROR)?;
    let version = tag_name.strip_prefix('v').ok_or(METADATA_ERROR)?;
    Version::parse(version).map_err(|_| METADATA_ERROR)?;
    if html_url != format!("{REPO}/releases/tag/{tag_name}") {
        return Err(METADATA_ERROR);
    }
    Ok(Release {
        version: version.into(),
        url: html_url,
    })
}

fn latest(cache: &Mutex<Option<(Instant, Release)>>) -> Result<Release, Failure> {
    let mut cached = cache.lock().unwrap();
    if let Some((_, release)) = cached
        .as_ref()
        .filter(|(at, _)| at.elapsed() < Duration::from_secs(900))
    {
        return Ok(release.clone());
    }
    let mut response = https(Duration::from_secs(5), 5)
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .map_err(|_| CHECK_ERROR)?;
    if response.status() != 200 {
        return Err(CHECK_ERROR);
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(64 << 10)
        .read_to_vec()
        .map_err(|_| METADATA_ERROR)?;
    let release = parse_release(&body)?;
    *cached = Some((Instant::now(), release.clone()));
    Ok(release)
}

pub(super) fn version(g: &mut Gateway, request: Request, call: &Call) {
    let cache = g.updates.releases.clone();
    let checks = g.updates.checks.clone();
    if checks.fetch_add(1, Ordering::AcqRel) >= 8 {
        checks.fetch_sub(1, Ordering::AcqRel);
        return call.finish(request, Err((503, "release lookup is busy")));
    }
    let observation = g.logs.hook.current.borrow().clone();
    std::thread::spawn(move || {
        let reply = match latest(&cache) {
            Ok(release) => json_response(format!("{}\n", serde_json::to_string(&release).unwrap())),
            Err((status, msg)) => {
                observation.lock().unwrap().fail(msg);
                error(status, msg)
            }
        };
        let reply = http::conditional(&request, reply);
        http::respond(request, reply);
        checks.fetch_sub(1, Ordering::AcqRel);
    });
}

fn app_bundle(executable: &Path) -> bool {
    executable.ancestors().skip(1).any(|directory| {
        directory.ends_with("Contents/MacOS")
            && directory
                .ancestors()
                .nth(2)
                .and_then(Path::extension)
                .is_some_and(|ext| ext == "app")
    })
}

pub(super) fn status(g: &mut Gateway, _: &mut Request, _: &Call) -> Result<Reply, Failure> {
    if std::env::current_exe().is_ok_and(|executable| app_bundle(&executable)) {
        return Ok(json_response("{\"state\":\"app\",\"error\":\"\"}\n".into()));
    }
    Ok(json_response(format!(
        "{}\n",
        serde_json::to_string(&*g.updates.current.lock().unwrap()).unwrap()
    )))
}

fn newest(
    current: Version,
    peers: Vec<String>,
    release: Result<Release, Failure>,
) -> Result<String, Failure> {
    let mut version = current.clone();
    for candidate in peers
        .iter()
        .map(String::as_str)
        .chain(release.as_ref().ok().map(|r| r.version.as_str()))
    {
        if let Ok(candidate) = Version::parse(candidate.strip_prefix('v').unwrap_or(candidate)) {
            if candidate.cmp_precedence(&version).is_gt() {
                version = candidate;
            }
        }
    }
    if !version.cmp_precedence(&current).is_gt() {
        release?;
        return Err((409, "already up to date"));
    }
    version.build = semver::BuildMetadata::EMPTY;
    Ok(version.to_string())
}

pub(super) fn start(g: &mut Gateway, request: Request, call: &Call) {
    if std::env::current_exe().is_ok_and(|executable| app_bundle(&executable)) {
        return call.finish(request, Err(APP_UPDATE));
    }
    let Some(lifecycle) = g.lifecycle else {
        return call.finish(request, Err((501, "gateway updates are unavailable")));
    };
    let Ok(current) = Version::parse(crate::VERSION.strip_prefix('v').unwrap_or(crate::VERSION))
    else {
        return call.finish(
            request,
            Err((
                409,
                "cannot update a gateway without a valid running version",
            )),
        );
    };
    let peers = match usage::rows(
        g.db,
        "SELECT app_version FROM mesh_nodes",
        &[],
        1,
        db_string,
    ) {
        Ok(peers) => peers,
        Err(_) => return call.finish(request, Err((500, "mesh state unavailable"))),
    };
    let active = g.updates.current.clone();
    let cache = g.updates.releases.clone();
    let stop = lifecycle.stop_signal();
    let logs = g.logs.hook.logs();
    let observation = g.logs.hook.current.borrow().clone();
    let parent = {
        let event = observation.lock().unwrap();
        format!("00-{}-{}-01", event.trace_id, event.span_id)
    };
    let starting = g.updates.starting.clone();
    if active.lock().unwrap().state == "running" || starting.swap(true, Ordering::AcqRel) {
        return call.finish(request, Err((409, "an update is already running")));
    }
    std::thread::spawn(move || {
        let target = newest(current, peers, latest(&cache));
        if stop.load(Ordering::Acquire) {
            starting.store(false, Ordering::Release);
            return http::respond(request, error(503, "gateway is shutting down"));
        }
        let version = match target {
            Ok(version) => version,
            Err((status, msg)) => {
                observation.lock().unwrap().fail(msg);
                starting.store(false, Ordering::Release);
                return http::respond(request, error(status, msg));
            }
        };
        *active.lock().unwrap() = Status {
            state: "running",
            phase: "requested",
            version: version.clone(),
            ..Status::default()
        };
        starting.store(false, Ordering::Release);
        http::respond(
            request,
            json_response(format!(
                "{}\n",
                serde_json::json!({"started":true,"version":version})
            )),
        );
        let mut event = obs::Event::new(
            &logs.node,
            "gateway",
            "background",
            "gateway.update",
            &parent,
        );
        let result = install(&version, |phase| active.lock().unwrap().phase = phase);
        let mut status = active.lock().unwrap();
        status.state = "idle";
        if let Err(message) = result {
            event.fail(&message);
            status.state = "failed";
            status.error = message;
        }
        logs.record(event);
    });
}

fn install(version: &str, phase: impl Fn(&'static str)) -> Result<(), String> {
    let executable = std::env::current_exe().map_err(|_| "locate Agentpack executable")?;
    let directory = executable.parent().ok_or("locate Agentpack installation")?;
    #[cfg(target_os = "macos")]
    if directory.ends_with("Contents/MacOS")
        && directory
            .ancestors()
            .nth(2)
            .and_then(Path::extension)
            .is_some_and(|ext| ext == "app")
    {
        return Err("open Agentpack for macOS and choose Agentpack > Check for Updates".into());
    }
    let suffix = if cfg!(windows) { "ps1" } else { "sh" };
    let url = format!("{REPO}/releases/download/v{version}/agentpack-installer.{suffix}");
    phase("downloading");
    let mut response = https(Duration::from_secs(30), 10)
        .get(url)
        .call()
        .map_err(|_| "could not download the release installer")?;
    if response.status() != 200 {
        return Err("could not download the release installer".into());
    }
    let script = response
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_vec()
        .map_err(|_| "could not download the release installer")?;
    #[cfg(windows)]
    let mut command = {
        let mut cmd = entrypoint::command("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", "-"]);
        cmd
    };
    #[cfg(unix)]
    let mut command = {
        let mut cmd = entrypoint::command("sh");
        cmd.args(["-s", "--", "-q"]);
        cmd
    };
    let mut child = command
        .env("AGENTPACK_VERSION", version)
        .env("AGENTPACK_INSTALL_DIR", directory)
        .env("AGENTPACK_RESTART_SERVICE", "0")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|_| format!("install Agentpack {version}: start installer"))?;
    let written = child.stdin.take().unwrap().write_all(&script);
    let status = child.wait();
    if written.is_err() || !status.is_ok_and(|status| status.success()) {
        return Err(format!("install Agentpack {version}: installer failed"));
    }
    let installed = directory.join(if cfg!(windows) { "ap.exe" } else { "ap" });
    if installed != executable {
        replace(&installed, &executable)?;
    }
    phase("restarting");
    entrypoint::schedule_restart()
}

fn replace(source: &Path, destination: &Path) -> Result<(), String> {
    let mut temp = tempfile::NamedTempFile::new_in(destination.parent().unwrap())
        .map_err(|e| e.to_string())?;
    let mut file = std::fs::File::open(source).map_err(|e| e.to_string())?;
    std::io::copy(&mut file, &mut temp).map_err(|e| e.to_string())?;
    temp.as_file()
        .set_permissions(file.metadata().map_err(|e| e.to_string())?.permissions())
        .map_err(|e| e.to_string())?;
    match temp.persist(destination) {
        Ok(_) => Ok(()),
        #[cfg(windows)]
        Err(err) if err.error.kind() == std::io::ErrorKind::PermissionDenied => {
            let backup = destination.with_extension("exe.update-old");
            std::fs::rename(destination, &backup)
                .map_err(|e| format!("back up running gateway executable: {e}"))?;
            if let Err(persist) = err.file.persist(destination) {
                std::fs::rename(&backup, destination)
                    .map_err(|e| format!("restore gateway executable: {e}"))?;
                return Err(format!("replace gateway executable: {}", persist.error));
            }
            let _ = std::fs::remove_file(backup);
            Ok(())
        }
        Err(err) => Err(format!("replace gateway executable: {}", err.error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_gateway_uses_app_updates() {
        assert!(app_bundle(Path::new(
            "/Applications/Agentpack.app/Contents/MacOS/ap"
        )));
        assert!(app_bundle(Path::new(
            "/Applications/Agentpack.app/Contents/MacOS/bin/ap"
        )));
        assert!(!app_bundle(Path::new(
            "/Applications/Agentpack/Contents/MacOS/ap"
        )));
        assert!(!app_bundle(Path::new(
            "/Applications/Agentpack.app/Contents/Resources/ap"
        )));
        assert!(!app_bundle(Path::new("/usr/local/bin/ap")));
    }

    #[test]
    fn release_target_uses_semver_and_strips_build_metadata() {
        let release = parse_release(br#"{"tag_name":"v1.2.3","html_url":"https://github.com/olegpustovit/agentpack/releases/tag/v1.2.3"}"#).unwrap();
        let current = Version::parse("1.2.3+local").unwrap();
        assert_eq!(
            newest(
                current.clone(),
                vec!["v1.3.0-rc.2+mesh".into(), "v1.3.0-rc.1".into()],
                Ok(release.clone())
            )
            .unwrap(),
            "1.3.0-rc.2"
        );
        assert_eq!(
            newest(current.clone(), vec![], Ok(release)),
            Err((409, "already up to date"))
        );
        assert_eq!(
            newest(current, vec!["1.3.0".into()], Err(CHECK_ERROR)).unwrap(),
            "1.3.0"
        );
        assert!(
            parse_release(br#"{"tag_name":"v1.2.3","html_url":"https://example.com/v1.2.3"}"#)
                .is_err()
        );
    }
}
