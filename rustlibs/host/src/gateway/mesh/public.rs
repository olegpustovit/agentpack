use super::*;
use subtle::ConstantTimeEq;
use url::Url;

const PATH: &str = "/.well-known/oauth-protected-resource/mcp";
#[derive(Default)]
pub(in crate::gateway) struct Public {
    pub origin: String,
    pinned: bool,
    forwarded: Vec<String>,
    pending: Option<Probe>,
}
#[derive(Clone)]
struct Probe {
    origin: String,
    nonce: String,
    answer: String,
}
fn parse(raw: &str) -> Result<String, Failure> {
    let bad = (400, "public URL must be an HTTPS origin");
    let text = raw.trim();
    let host = text
        .get(8..)
        .ok_or(bad)?
        .strip_suffix('/')
        .unwrap_or(&text[8..]);
    if !text[..8].eq_ignore_ascii_case("https://")
        || host.len() > 253
        || host.contains(['/', '\\', '@', '?', '#'])
        || host.chars().any(char::is_whitespace)
    {
        return Err(bad);
    }
    let url = Url::parse(text).map_err(|_| bad)?;
    if url
        .host_str()
        .is_none_or(|h| h.trim_end_matches('.') == "localhost")
        || match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
            Some(url::Host::Ipv6(ip)) => {
                let ip = IpAddr::V6(ip).to_canonical();
                ip.is_loopback() || ip.is_unspecified()
            }
            _ => false,
        }
    {
        return Err((400, "public URL must not be a loopback address"));
    }
    Ok(format!("https://{}", host.to_ascii_lowercase()))
}
fn last<'a>(request: &'a Request, name: &'static str) -> &'a str {
    request
        .headers()
        .iter()
        .rev()
        .find(|h| h.field.equiv(name))
        .and_then(|h| h.value.as_str().rsplit(',').next())
        .unwrap_or_default()
        .trim()
}
fn funnel(config: &Value, port: &str) -> Option<String> {
    for (name, web) in config["Web"].as_object().into_iter().flatten() {
        if config["AllowFunnel"][name] != true {
            continue;
        }
        for handler in web["Handlers"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
        {
            if let Some(target) = handler["Proxy"].as_str() {
                let authority = target
                    .split_once("://")
                    .map_or(target, |(_, v)| v)
                    .split('/')
                    .next()
                    .unwrap_or_default();
                if authority.rsplit(':').next() == Some(port) {
                    return parse(&format!(
                        "https://{}",
                        name.strip_suffix(":443").unwrap_or(name)
                    ))
                    .ok();
                }
            }
        }
    }
    config["Foreground"]
        .as_object()?
        .values()
        .find_map(|next| funnel(next, port))
}
impl Public {
    pub fn load(db: &mut Handle) -> Result<Self, String> {
        let env = std::env::var("AGENTPACK_PUBLIC_URL").unwrap_or_default();
        let pinned = !env.is_empty();
        let value = if pinned {
            env
        } else {
            setting(db, "public").map_err(|e| e.1)?
        };
        let origin = if value.is_empty() {
            value
        } else {
            parse(&value).map_err(|e| e.1)?
        };
        Ok(Self {
            origin,
            pinned,
            ..Self::default()
        })
    }
    pub(super) fn status(&self, host: &str) -> Value {
        let mut status = json!({"enabled":!self.origin.is_empty()});
        if !self.origin.is_empty() {
            status["origin"] = json!(self.origin);
            if self.pinned {
                status["pinned"] = true.into()
            }
        } else if self.forwarded.len() > 1 {
            status["catch_all"] = true.into()
        } else if let Some(candidate) = self
            .forwarded
            .first()
            .cloned()
            .or_else(|| funnel(&local::get("serve-config").ok()?, host.rsplit(':').next()?))
        {
            status["candidate"] = candidate.into()
        }
        status
    }
    pub fn resolve(
        &mut self,
        request: &mut Request,
        local: &str,
        path: &str,
        db: &mut Handle,
    ) -> Option<Reply> {
        let loopback = request
            .remote_addr()
            .is_some_and(|s| s.ip().to_canonical().is_loopback());
        if loopback && !self.origin.is_empty() {
            request.client = last(request, "X-Forwarded-For")
                .parse::<IpAddr>()
                .ok()
                .map(|ip| ip.to_canonical())
        }
        let forwarded = if loopback {
            last(request, "X-Forwarded-Host")
        } else {
            ""
        };
        let proxied = loopback && last(request, "X-Forwarded-Proto").eq_ignore_ascii_case("https");
        let Ok(Some(host)) = unique_header(request, "Host") else {
            return Some(error(403, "unrecognized gateway host"));
        };
        let host = if forwarded.is_empty() {
            host
        } else {
            forwarded
        };
        let origin = format!("https://{}", host.to_ascii_lowercase());
        if let Some(probe) = &self.pending {
            if path == PATH
                && request.method() == &Method::Get
                && bool::from(
                    last(request, "X-Agentpack-Probe")
                        .as_bytes()
                        .ct_eq(probe.nonce.as_bytes()),
                )
            {
                let verified = if origin == probe.origin { &origin } else { "" };
                return Some(add(
                    json_reply(
                        json!({"resource":format!("{verified}/mcp"),"authorization_servers":[verified]}),
                    ),
                    "X-Agentpack-Probe",
                    &probe.answer,
                ));
            }
        }
        if loopback && host == local && forwarded.is_empty() && !proxied {
            return None;
        }
        if origin == self.origin {
            request.secure = true;
            if *request.method() == Method::Get && matches!(path, "/healthz" | "/api/status") {
                return None;
            }
            match browser_auth::claimed(db) {
                Ok(true) => return None,
                Err((s, m)) => return Some(error(s, m)),
                _ => (),
            }
        } else if proxied && self.origin.is_empty() {
            if last(request, "Tailscale-Funnel-Request").is_empty()
                && self.forwarded.len() < 8
                && !self.forwarded.contains(&origin)
                && parse(&origin).is_ok()
            {
                self.forwarded.push(origin)
            }
        } else {
            return Some(error(403, "unrecognized gateway host"));
        }
        let title = if request.secure {
            "Gateway setup required"
        } else {
            "Public access is off"
        };
        let action = if request.secure {
            "claim this gateway on its own machine"
        } else {
            "turn on Public access in Settings › Sharing"
        };
        let page=format!("<!doctype html><meta charset=utf-8><title>{title}</title><h1>{title}</h1><p>Ask the gateway owner to {action}.</p><a href=\"\">Retry</a>");
        Some(add(
            add(
                Response::from_data(page.into_bytes()).with_status_code(403),
                "Content-Type",
                "text/html; charset=utf-8",
            ),
            "Cache-Control",
            "no-store",
        ))
    }
}
fn token() -> Result<String, Failure> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| UNAVAILABLE)?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}
fn verify(probe: &Probe, lines: &mut Vec<Value>) -> bool {
    use ureq::tls::{Certificate, RootCerts, TlsConfig};
    let native = rustls_native_certs::load_native_certs();
    let roots: RootCerts = native
        .certs
        .iter()
        .map(|c| Certificate::from_der(c.as_ref()).to_owned())
        .collect::<Vec<_>>()
        .into();
    #[allow(deprecated)]
    let tls = TlsConfig::builder()
        .root_certs(roots)
        .unversioned_rustls_crypto_provider(rustls::crypto::ring::default_provider().into())
        .build();
    let client = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(10)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .new_agent();
    let host = Url::parse(&probe.origin)
        .unwrap()
        .host_str()
        .unwrap()
        .to_owned();
    let result = client
        .get(format!("{}{PATH}", probe.origin))
        .header("X-Agentpack-Probe", &probe.nonce)
        .call();
    let mut response = match result {
        Ok(r)
            if r.status() == 200
                && r.headers()
                    .get("X-Agentpack-Probe")
                    .is_some_and(|v| bool::from(v.as_bytes().ct_eq(probe.answer.as_bytes()))) =>
        {
            r
        }
        other => {
            let detail = match other {
                Ok(_) => format!("{host} answers, but not from this gateway"),
                Err(ureq::Error::Rustls(_)) => format!("{host} has no valid HTTPS certificate"),
                Err(_) => format!("couldn't reach {host}"),
            };
            lines.push(json!({"check":"reachable","ok":false,"detail":detail}));
            return false;
        }
    };
    lines.extend([
        json!({"check":"reachable","ok":true,"detail":format!("through a proxy at {host}, certificate valid")}),
        json!({"check":"sign_in","ok":true,"detail":"owner account set; new visitors can't claim this gateway"}),
        json!({"check":"cookies","ok":true,"detail":"HTTPS only, not readable by scripts"})]);
    let ok = response
        .body_mut()
        .with_config()
        .limit(64 << 10)
        .read_to_vec()
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .is_some_and(|v| v["resource"] == format!("{}/mcp", probe.origin));
    let detail = if ok {
        "OAuth metadata and client registration answer at /mcp"
    } else {
        "the proxy doesn't pass the original host name (X-Forwarded-Host or Host)"
    };
    lines.push(json!({"check":"mcp","detail":detail,"ok":ok}));
    ok
}
fn report(request: Request, lines: Vec<Value>) {
    let data = lines
        .into_iter()
        .map(|v| format!("{v}\n"))
        .collect::<String>();
    http::respond(
        request,
        add(
            Response::from_data(data.into_bytes()),
            "Content-Type",
            "application/x-ndjson",
        ),
    );
}
fn finish(
    g: &mut Gateway,
    request: Request,
    mut lines: Vec<Value>,
    origin: Option<String>,
    check_only: bool,
) {
    if let Some(origin) = origin {
        if check_only {
            lines.push(json!({"verified_origin":origin}));
            return report(request, lines);
        }
        if save(g.db, "public", &origin).is_err() {
            lines.push(json!({"error":"couldn't save the setting"}));
            return report(request, lines);
        }
        if origin.is_empty() {
            g.mesh.public.forwarded.clear()
        }
        g.mesh.public.origin = origin;
    }
    lines.push(json!({"public":g.mesh.public.status(g.host)}));
    report(request, lines)
}
pub(in crate::gateway) fn set_public(g: &mut Gateway, mut request: Request, call: &Call) {
    #[derive(Deserialize, Default)]
    #[serde(deny_unknown_fields, default)]
    struct Input {
        enabled: bool,
        origin: String,
        check_only: bool,
    }
    let mut prepare = || -> Result<_, Failure> {
        let body: Input = read_input(&mut request)?;
        if g.mesh.public.pinned {
            return Err((409, "public access is set by AGENTPACK_PUBLIC_URL"));
        }
        if !browser_auth::claimed(g.db)? {
            return Err((409, "claim this gateway before turning on public access"));
        }
        if !account(g.db, call)?.owner {
            return Err(OWNER);
        }
        if !body.enabled && !body.check_only {
            return Ok(None);
        }
        Ok(Some((
            Probe {
                origin: parse(&body.origin)?,
                nonce: token()?,
                answer: token()?,
            },
            body.check_only,
        )))
    };
    let (probe, check_only) = match prepare() {
        Err(e) => return call.finish(request, Err(e)),
        Ok(None) => return finish(g, request, vec![], Some(String::new()), false),
        Ok(Some(p)) => p,
    };
    if g.mesh.public.pending.is_some() {
        return finish(
            g,
            request,
            vec![
                json!({"check":"reachable","ok":false,"detail":"another check is already running"}),
            ],
            None,
            false,
        );
    }
    g.mesh.public.pending = Some(probe.clone());
    let event = g.logs.hook.current.borrow().clone();
    let sender = g.mesh.sender.clone();
    // The receiver must remain free to answer our own HTTPS request.
    std::thread::spawn(move || {
        let mut lines = vec![];
        let ok = verify(&probe, &mut lines);
        if !ok {
            event.lock().unwrap().fail("verify public access")
        }
        sender.post(Box::new(move |g, _| {
            g.mesh.public.pending = None;
            finish(g, request, lines, ok.then_some(probe.origin), check_only)
        }));
    });
}
