use serde_json::json;
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

// Keep the fallback small so a UI release can ship independently of the host.
const PLACEHOLDER: &[u8] = b"Agentpack UI was not built. Run make ui-stage, then rebuild.\n";
type Reply = Response<Cursor<Vec<u8>>>;

pub fn serve(address: Option<&str>) -> Result<(), String> {
    let address: SocketAddr = address
        .unwrap_or("127.0.0.1:0")
        .parse()
        .map_err(|_| "expected a loopback IP address and port, e.g. 127.0.0.1:0")?;
    if !address.ip().is_loopback() {
        return Err("standalone UI only listens on loopback".into());
    }
    let roots = crate::install_roots().map_err(|error| error.to_string())?;
    let build = select_build(
        std::env::var_os("AGENTPACK_UI").as_deref().map(Path::new),
        &roots,
    );
    let server = Server::http(address).map_err(|error| error.to_string())?;
    let origin = server.server_addr().to_string();
    println!("http://{origin}");
    for request in server.incoming_requests() {
        let response = respond(&request, &build, &origin);
        let _ = request.respond(response);
    }
    Ok(())
}

struct Build {
    root: Option<PathBuf>,
    id: String,
}

fn select_build(override_dir: Option<&Path>, roots: &[PathBuf]) -> Build {
    let build = if let Some(dir) = override_dir.filter(|dir| !dir.as_os_str().is_empty()) {
        open_build(dir)
    } else {
        roots.iter().find_map(|root| find_build(root))
    };
    build.unwrap_or(Build {
        root: None,
        id: String::new(),
    })
}

fn find_build(root: &Path) -> Option<Build> {
    let directory = root.join("ui");
    match File::open(root.join("ui.current")) {
        Ok(pointer) => {
            let mut digest = String::new();
            pointer.take(66).read_to_string(&mut digest).ok()?;
            let digest = digest.strip_suffix('\n').unwrap_or(&digest);
            if digest.len() != 64
                || !digest
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            {
                return None;
            }
            open_build(&directory.join(digest))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut candidates = fs::read_dir(directory).ok()?.filter_map(|entry| {
                let entry = entry.ok()?;
                if !entry.file_type().ok()?.is_dir() {
                    return None;
                }
                open_build(&entry.path())
            });
            let candidate = candidates.next()?;
            candidates.next().is_none().then_some(candidate)
        }
        Err(_) => None,
    }
}

fn open_build(root: &Path) -> Option<Build> {
    let root = root.canonicalize().ok()?;
    let index = read_asset(&root, "index.html")?;
    let id = String::from_utf8_lossy(&index)
        .split_once("src=\"/assets/index-")
        .and_then(|(_, tail)| tail.split_once(".js\""))
        .map_or_else(String::new, |(id, _)| id.into());
    Some(Build {
        root: Some(root),
        id,
    })
}

fn read_asset(root: &Path, name: &str) -> Option<Vec<u8>> {
    let path = root.join(name).canonicalize().ok()?;
    if !path.starts_with(root) || !path.is_file() {
        return None;
    }
    fs::read(path).ok()
}

impl Build {
    fn asset(&self, name: &str) -> Option<Vec<u8>> {
        match &self.root {
            Some(root) => read_asset(root, name),
            None if name == "placeholder.html" => Some(PLACEHOLDER.to_vec()),
            None => None,
        }
    }

    fn index(&self) -> &'static str {
        if self.root.is_some() {
            "index.html"
        } else {
            "placeholder.html"
        }
    }
}

fn request_path(target: &str) -> Option<String> {
    let raw = target.split('?').next()?.as_bytes();
    if raw.first() != Some(&b'/') {
        return None;
    }
    let mut decoded = Vec::new();
    let mut raw = raw.iter().copied();
    while let Some(byte) = raw.next() {
        let byte = if byte == b'%' {
            let high = char::from(raw.next()?).to_digit(16)?;
            let low = char::from(raw.next()?).to_digit(16)?;
            (16 * high + low) as u8
        } else {
            byte
        };
        // Keep URL separators independent from Windows separators and device paths.
        if matches!(byte, b'\0' | b'\\' | b':') {
            return None;
        }
        decoded.push(byte);
    }
    let mut parts = Vec::new();
    for part in std::str::from_utf8(&decoded).ok()?.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn respond(request: &Request, build: &Build, origin: &str) -> Reply {
    let method = request.method();
    if *method != Method::Get && *method != Method::Head {
        return with_header(error(405, "method not allowed\n"), "Allow", "GET, HEAD");
    }
    let Some(name) = request_path(request.url()) else {
        return error(400, "bad request\n");
    };
    if name == "api/config" {
        let mut config = json!({"ui_build_id":build.id,"conversation_events":true,"conversation_config_log":true});
        if header(request, "Host").eq_ignore_ascii_case(origin)
            && [
                "Forwarded",
                "X-Forwarded-For",
                "X-Forwarded-Host",
                "X-Forwarded-Proto",
            ]
            .iter()
            .all(|field| header(request, field).is_empty())
        {
            config["debug_chat_timings"] = true.into();
        }
        return with_header(
            Response::from_string(format!("{config}\n")),
            "Content-Type",
            "application/json",
        );
    }
    if name == "api"
        || name.starts_with("api/")
        || name.ends_with(".map")
        || name.ends_with(".map.gz")
    {
        return not_found();
    }
    let mut name = if name.is_empty() {
        build.index()
    } else {
        &name
    };
    let data = if let Some(data) = build.asset(name) {
        data
    } else {
        let first = name.split('/').next().unwrap_or_default();
        let spa = matches!(
            first,
            "sessions" | "library" | "machines" | "limits" | "settings" | "login"
        );
        let has_extension = name
            .rsplit('/')
            .next()
            .is_some_and(|last| last.contains('.'));
        if name.starts_with("assets/") || (!spa && has_extension) {
            return not_found();
        }
        name = build.index();
        let Some(index) = build.asset(name) else {
            return not_found();
        };
        index
    };
    let gzip = if header(request, "Accept-Encoding").contains("gzip") {
        build.asset(&format!("{name}.gz"))
    } else {
        None
    };
    let compressed = gzip.is_some();
    let response = Response::from_data(gzip.unwrap_or(data)).with_chunked_threshold(usize::MAX);
    let response = with_header(response, "Content-Type", content_type(name));
    let response = with_header(response, "Vary", "Accept-Encoding");
    let cache = if name.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let response = with_header(response, "Cache-Control", cache);
    if compressed {
        with_header(response, "Content-Encoding", "gzip")
    } else {
        response
    }
}

fn header<'a>(request: &'a Request, name: &str) -> &'a str {
    request
        .headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map_or("", |h| h.value.as_str())
}

fn with_header(reply: Reply, name: &str, value: &str) -> Reply {
    reply.with_header(Header::from_bytes(name, value).expect("valid response header"))
}

fn not_found() -> Reply {
    error(404, "404 page not found\n")
}

fn error(status: u16, message: &str) -> Reply {
    let response = Response::from_string(message).with_status_code(StatusCode(status));
    with_header(response, "X-Content-Type-Options", "nosniff")
}

fn content_type(name: &str) -> &'static str {
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("webmanifest") => "application/manifest+json",
        Some("json") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        Some("txt") => "text/plain; charset=utf-8",
        Some("gz") => "application/gzip",
        _ => "application/octet-stream",
    }
}
