use ipnet::{IpNet, Ipv4Net};
use std::io::Read;
use std::net::IpAddr;
use std::time::{Duration, Instant};
use ureq::tls::{Certificate, RootCerts, TlsConfig};
use ureq::{Agent, Proxy};
use url::{Host, Url};

#[cfg(feature = "autocode")]
mod github_cli;

const TIMEOUT: Duration = Duration::from_secs(45);

pub(super) enum Release {
    Https {
        url: String,
        client: ReleaseClient,
    },
    #[cfg(feature = "autocode")]
    Jcode {
        tag: String,
    },
}

impl Release {
    pub(super) fn new(name: &str, tag: String) -> Result<Self, String> {
        #[cfg(feature = "autocode")]
        if name == super::JCODE {
            return Ok(Self::Jcode { tag });
        }
        let repo = if cfg!(feature = "autocode") && matches!(name, "db" | "secrets" | "codemode") {
            "autocode"
        } else {
            "agentpack"
        };
        // The slash-separated release tag is a single URL path segment.
        let tag = tag.replace('/', "%2F");
        Ok(Self::Https {
            url: format!("https://github.com/olegpustovit/{repo}/releases/download/{tag}/"),
            client: ReleaseClient::new()?,
        })
    }

    pub(super) fn fetch(&self, name: &str, limit: usize) -> Result<Vec<u8>, String> {
        match self {
            Self::Https { url, client } => {
                client.fetch_with_timeout(url, name, limit as u64, TIMEOUT)
            }
            #[cfg(feature = "autocode")]
            Self::Jcode { tag } => {
                github_cli::fetch(std::process::Command::new("gh"), tag, name, limit, TIMEOUT)
            }
        }
    }
}

pub(super) struct ReleaseClient {
    direct: Agent,
    proxied: Option<Result<Agent, ureq::Error>>,
    bypass: String,
}

impl ReleaseClient {
    fn new() -> Result<Self, String> {
        let native = rustls_native_certs::load_native_certs();
        if native.certs.is_empty() {
            return Err("no system TLS root certificates available".into());
        }
        let roots: RootCerts = native
            .certs
            .iter()
            .map(|cert| Certificate::from_der(cert.as_ref()).to_owned())
            .collect::<Vec<_>>()
            .into();
        // Keep the existing ring backend for the supported cross-build targets.
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let tls = TlsConfig::builder()
            .root_certs(roots)
            .unversioned_rustls_crypto_provider(provider.into())
            .build();
        let agent = |proxy| {
            Agent::config_builder()
                .proxy(proxy)
                .tls_config(tls.clone())
                .max_redirects(0)
                .http_status_as_error(false)
                .build()
                .new_agent()
        };
        let proxied = env("HTTPS_PROXY", "https_proxy").map(|proxy| {
            let proxy = if proxy.contains("://") {
                proxy
            } else {
                format!("http://{proxy}")
            };
            Proxy::new(&proxy).map(|p| agent(Some(p)))
        });
        Ok(Self {
            direct: agent(None),
            proxied,
            bypass: env("NO_PROXY", "no_proxy").unwrap_or_default(),
        })
    }

    fn fetch_with_timeout(
        &self,
        release: &str,
        name: &str,
        limit: u64,
        budget: Duration,
    ) -> Result<Vec<u8>, String> {
        let mut url = Url::parse(&format!("{release}{name}")).map_err(|error| error.to_string())?;
        let deadline = Instant::now() + budget;
        for _ in 0..10 {
            if url.scheme() != "https" {
                return Err(format!("native release asset {name} requires HTTPS"));
            }
            // Every hop is a new request. Proxy credentials belong only to CONNECT;
            // never turn redirect URL userinfo into Authorization or send a Referer.
            if !url.username().is_empty() || url.password().is_some() {
                return Err(format!(
                    "native release asset {name} URL contains credentials"
                ));
            }
            let client = match &self.proxied {
                Some(proxy) if !bypasses_proxy(&url, &self.bypass) => {
                    proxy.as_ref().map_err(|_| "invalid HTTPS proxy")?
                }
                _ => &self.direct,
            };
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .filter(|time| !time.is_zero())
                .ok_or("native release download timed out")?;
            let response = client
                .get(url.as_str())
                .config()
                .timeout_global(Some(remaining))
                .build()
                .call()
                // Errors may carry a proxy URL or a signed redirect URL.
                .map_err(|error| match error {
                    ureq::Error::Timeout(_) => {
                        format!("download native release asset {name}: timed out")
                    }
                    _ => format!("download native release asset {name}: connection failed"),
                })?;
            match response.status().as_u16() {
                200 => {
                    let mut bytes = Vec::new();
                    // Like net/http, ureq decodes a gzip response before the cap and hash.
                    response
                        .into_body()
                        .into_reader()
                        .take(limit + 1)
                        .read_to_end(&mut bytes)
                        .map_err(|error| format!("read native release asset: {error}"))?;
                    if bytes.len() as u64 > limit {
                        return Err(format!("native release asset exceeds {limit} bytes"));
                    }
                    return Ok(bytes);
                }
                301 | 302 | 303 | 307 | 308 => {
                    let location = response
                        .headers()
                        .get("location")
                        .and_then(|value| value.to_str().ok())
                        .ok_or("missing native release redirect location")?;
                    url = url
                        .join(location)
                        .map_err(|_| "invalid native release redirect location")?;
                }
                status => {
                    return Err(format!(
                        "download native release asset {name}: HTTP {status}"
                    ))
                }
            }
        }
        Err(format!(
            "native release asset {name} exceeded the redirect limit"
        ))
    }
}

fn env(upper: &str, lower: &str) -> Option<String> {
    [upper, lower]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
}

// Match Go's NO_PROXY rules. url supplies host/IDNA handling and ipnet parses CIDRs.
fn bypasses_proxy(url: &Url, list: &str) -> bool {
    let (host, ip) = match url.host() {
        Some(Host::Domain("localhost")) | None => return true,
        Some(Host::Domain(domain)) => (domain, None),
        Some(Host::Ipv4(ip)) => ("", Some(IpAddr::V4(ip))),
        Some(Host::Ipv6(ip)) => ("", Some(IpAddr::V6(ip).to_canonical())),
    };
    if ip.is_some_and(|address| address.is_loopback()) {
        return true;
    }
    let port = url.port_or_known_default().map(|port| port.to_string());
    list.split(',')
        .map(str::trim)
        .filter(|rule| !rule.is_empty())
        .any(|rule| {
            if rule == "*" {
                return true;
            }
            if let Ok(net) = rule.parse::<IpNet>() {
                // Go treats IPv4-mapped networks with an IPv4-width mask as IPv4.
                let net = match net {
                    IpNet::V6(v6) if v6.prefix_len() >= 96 => match v6.network().to_ipv4_mapped() {
                        Some(v4) => IpNet::V4(Ipv4Net::new(v4, v6.prefix_len() - 96).unwrap()),
                        None => net,
                    },
                    _ => net,
                };
                return ip.is_some_and(|address| net.contains(&address));
            }
            let (rule_host, rule_port) = split_host_port(rule);
            if rule_host.is_empty() || (!rule_port.is_empty() && Some(rule_port) != port.as_deref())
            {
                return false;
            }
            if let Some(ip) = ip {
                return rule_host
                    .parse::<IpAddr>()
                    .is_ok_and(|rule| rule.to_canonical() == ip);
            }
            let rule_host = rule_host
                .strip_prefix("*.")
                .map(|_| &rule_host[1..])
                .unwrap_or(rule_host);
            let (suffix, apex) = rule_host
                .strip_prefix('.')
                .map_or((rule_host, true), |name| (name, false));
            let suffix = match Host::parse(suffix) {
                Ok(Host::Domain(domain)) => domain,
                _ => suffix.to_ascii_lowercase(),
            };
            (apex && host == suffix)
                || host
                    .strip_suffix(&suffix)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        })
}

fn split_host_port(rule: &str) -> (&str, &str) {
    if let Some(bracketed) = rule.strip_prefix('[') {
        if let Some((host, port)) = bracketed.split_once("]:") {
            return (host, port);
        }
    } else if let Some((host, port)) = rule.split_once(':') {
        if !port.contains(':') {
            return (host, port);
        }
    }
    (rule, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_native_releases_keep_their_https_urls() {
        for (name, component, product) in [
            ("pm", "pm", false),
            ("db", "db", true),
            ("secrets", "secrets", true),
            ("codemode", "codemode", true),
            ("harness_codex", "harness/codex", false),
        ] {
            let url = match Release::new(name, format!("lib/{component}/v1.2.3")).unwrap() {
                Release::Https { url, .. } => url,
                #[cfg(feature = "autocode")]
                Release::Jcode { .. } => panic!("expected HTTPS for {name}"),
            };
            let repo = if product && cfg!(feature = "autocode") {
                "autocode"
            } else {
                "agentpack"
            };
            let component = component.replace('/', "%2F");
            assert_eq!(url, format!("https://github.com/olegpustovit/{repo}/releases/download/lib%2F{component}%2Fv1.2.3/"));
        }
    }

    #[test]
    fn stalled_tls_connection_uses_the_asset_budget() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        let client = ReleaseClient::new().unwrap();
        let result = client.fetch_with_timeout(
            &format!("https://{address}/"),
            "asset",
            1,
            Duration::from_millis(75),
        );
        assert!(result.unwrap_err().contains("timed out"));
        server.join().unwrap();
    }

    #[test]
    fn proxy_bypass_matching() {
        for (host, list, expected) in [
            ("github.com", " GITHUB.com:443 ", true),
            ("github.com", "github.com:80", false),
            ("github.com", ".github.com", false),
            ("github.com", "*.github.com", false),
            ("api.github.com", "*.github.com", true),
            ("evilgithub.com", "github.com", false),
            ("github.com", "example.net, *", true),
            ("localhost", "", true),
            ("localhost.", "", false),
            ("127.1.2.3", "", true),
            ("[::ffff:127.0.0.1]", "", true),
            ("192.0.2.1:8443", "192.0.2.1:8443", true),
            ("192.0.2.1", "192.0.2.0/24", true),
            ("192.0.2.1", "::ffff:192.0.2.0/120", true),
            ("192.0.3.1", "192.0.2.0/24", false),
            ("[2001:db8::1]:8443", "[2001:db8::1]:8443", true),
            ("[2001:db8::1]", "2001:db8::/32", true),
            ("münchen.example", "MÜNCHEN.example", true),
        ] {
            let url = Url::parse(&format!("https://{host}/")).unwrap();
            assert_eq!(bypasses_proxy(&url, list), expected, "{host}, {list}");
        }
    }
}
