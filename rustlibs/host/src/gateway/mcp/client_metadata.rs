// Client ID Metadata Documents: an https client_id names a JSON document its client publishes.
// The fetch connects only to public addresses, so the authorize page (served before sign-in)
// cannot make the gateway reach this machine, the LAN or the tailnet.
use super::*;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

const LIMIT: u64 = 16 << 10;

#[derive(Debug)]
struct PublicOnly(DefaultResolver);

impl Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut out = self.0.empty();
        for &address in self.0.resolve(uri, config, timeout)?.iter() {
            if public(address.ip()) {
                out.push(address);
            }
        }
        if out.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(out)
    }
}

// Go's publicAddressOnly: global unicast, not private, and not a route into private networks.
fn public(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    let ip = ip.to_canonical();
    let private_routes: [ipnet::IpNet; 3] = [
        "100.64.0.0/10".parse().unwrap(),
        "64:ff9b::/96".parse().unwrap(),
        "2002::/16".parse().unwrap(),
    ];
    let global = match ip {
        IpAddr::V4(v4) => {
            !(v4.is_unspecified()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_private())
        }
        IpAddr::V6(v6) => {
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
                || v6.is_unique_local())
        }
    };
    global && !private_routes.iter().any(|net| net.contains(&ip))
}

fn valid_id(id: &str) -> bool {
    let Ok(u) = url::Url::parse(id) else {
        return false;
    };
    id.len() <= 2048
        && u.scheme() == "https"
        && u.host_str().is_some_and(|h| !h.is_empty())
        && u.username().is_empty()
        && u.password().is_none()
        && u.fragment().is_none()
        && !matches!(u.path(), "" | "/")
        && !id
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .split('/')
            .skip(3)
            .any(|part| part == "." || part == "..")
}

// metadataClient fetches and caches a document that names its own URL and carries no secret.
pub(super) fn fetch(g: &mut Gateway, id: &str) -> Option<Client> {
    if !valid_id(id) {
        return None;
    }
    let now = Instant::now();
    if let Some((client, expires)) = g.mcp.metadata.get(id) {
        if now < *expires {
            return Some(client.clone());
        }
    }
    let host = url::Url::parse(id).ok()?.host_str()?.to_owned();
    // The authorize page fetches before sign-in, so the gateway must not become anyone's request cannon.
    if !g.mcp.fetches.take(now, &host, 10, 60).is_zero() {
        return None;
    }
    let client = download(id)?;
    if g.mcp.metadata.len() >= 256 {
        g.mcp.metadata.clear();
    }
    g.mcp.metadata.insert(
        id.to_owned(),
        (client.clone(), now + Duration::from_secs(3600)),
    );
    Some(client)
}

fn download(id: &str) -> Option<Client> {
    use ureq::tls::{Certificate, RootCerts, TlsConfig};
    let roots: RootCerts = rustls_native_certs::load_native_certs()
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
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(5)))
        .max_redirects(0)
        .max_response_header_size(16 << 10)
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::with_parts(
        config,
        DefaultConnector::default(),
        PublicOnly(DefaultResolver::default()),
    );
    let mut response = agent
        .get(id)
        .header("Accept", "application/json")
        .call()
        .ok()?;
    if response.status() != 200 {
        return None;
    }
    let data = response
        .body_mut()
        .with_config()
        .limit(LIMIT)
        .read_to_vec()
        .ok()?;
    #[derive(Deserialize)]
    struct Document {
        #[serde(flatten)]
        client: Client,
        #[serde(default)]
        client_id: String,
        #[serde(default)]
        client_secret: String,
    }
    let mut document: Document = serde_json::from_slice(&data).ok()?;
    (document.client_id == id
        && document.client_secret.is_empty()
        && normalize(&mut document.client).is_none())
    .then_some(document.client)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_addresses_and_clean_ids() {
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.1",
            "100.100.1.1",
            "169.254.1.1",
            "::1",
            "fd00::1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "0.0.0.0",
        ] {
            assert!(!public(private.parse().unwrap()), "{private}");
        }
        for global in ["8.8.8.8", "2606:4700::1111", "::ffff:8.8.8.8"] {
            assert!(public(global.parse().unwrap()), "{global}");
        }
        assert!(valid_id("https://example.com/client.json"));
        for invalid in [
            "https://example.com",
            "https://example.com/",
            "http://example.com/c",
            "https://u@example.com/c",
            "https://example.com/c#f",
            "https://example.com/a/../c",
        ] {
            assert!(!valid_id(invalid), "{invalid}");
        }
    }
}
