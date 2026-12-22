use super::{GridSize, TerminalError, FRAME_BYTES};
use serde::Deserialize;
use std::{
    io,
    net::{IpAddr, TcpStream, ToSocketAddrs},
    time::Duration,
};
use tungstenite::{
    client::IntoClientRequest,
    http::{header, Request, Uri},
    protocol::WebSocketConfig,
    stream::MaybeTlsStream,
    Message, WebSocket,
};

pub(super) type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

pub struct TerminalTarget {
    origin: String,
    scheme: &'static str,
    authority: String,
    session: String,
    node: Option<String>,
    bearer: header::HeaderValue,
}

impl TerminalTarget {
    pub fn new(
        origin: &str,
        session: &str,
        node: Option<&str>,
        token: &str,
    ) -> Result<Self, TerminalError> {
        let origin: Uri = origin.parse().map_err(|_| TerminalError::InvalidTarget)?;
        let authority = origin.authority().ok_or(TerminalError::InvalidTarget)?;
        let valid_id = |id: &str| {
            !id.is_empty()
                && id.len() <= 256
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        };
        if !matches!(
            origin.path_and_query().map(|path| path.as_str()),
            None | Some("/")
        ) || authority.as_str().contains('@')
            || !valid_id(session)
            || node.is_some_and(|id| !crate::conversation::valid_id(id))
            || token.is_empty()
        {
            return Err(TerminalError::InvalidTarget);
        }
        let host = authority.host().trim_matches(['[', ']']);
        let cleartext = host.parse::<IpAddr>().is_ok_and(|ip| {
            ip.is_loopback()
                || matches!(ip, IpAddr::V4(ip) if matches!(ip.octets(), [100, 64..=127, _, _]))
        });
        let scheme = match origin.scheme_str() {
            Some("https") => "wss",
            Some("http") if cleartext => "ws",
            _ => return Err(TerminalError::InvalidTarget),
        };
        let mut bearer: header::HeaderValue = format!("Bearer {token}")
            .parse()
            .map_err(|_| TerminalError::InvalidTarget)?;
        bearer.set_sensitive(true);
        Ok(Self {
            origin: format!("{}://{authority}", origin.scheme_str().unwrap()),
            scheme,
            authority: authority.to_string(),
            session: session.into(),
            node: node.map(str::to_owned),
            bearer,
        })
    }

    fn request(&self, since: u64) -> Result<Request<()>, TerminalError> {
        let mut url = format!(
            "{}://{}/api/sessions/{}/terminal?since={since}",
            self.scheme, self.authority, self.session
        );
        if let Some(node) = &self.node {
            url.push_str("&node=");
            url.push_str(node);
        }
        let mut request = url
            .into_client_request()
            .map_err(|_| TerminalError::InvalidTarget)?;
        request
            .headers_mut()
            .insert(header::AUTHORIZATION, self.bearer.clone());
        request.headers_mut().insert(
            header::ORIGIN,
            self.origin
                .parse()
                .map_err(|_| TerminalError::InvalidTarget)?,
        );
        Ok(request)
    }

    pub(super) fn connect(&self, since: u64) -> Result<Socket, TerminalError> {
        let request = self.request(since)?;
        let host = request
            .uri()
            .host()
            .ok_or(TerminalError::InvalidTarget)?
            .trim_matches(['[', ']']);
        let port = request
            .uri()
            .port_u16()
            .unwrap_or(if self.scheme == "wss" { 443 } else { 80 });
        let timeout = Duration::from_secs(3);
        let stream = (host, port)
            .to_socket_addrs()
            .map_err(|_| TerminalError::Connect)?
            .find_map(|address| TcpStream::connect_timeout(&address, timeout).ok())
            .ok_or(TerminalError::Connect)?;
        stream
            .set_read_timeout(Some(timeout))
            .map_err(|_| TerminalError::Connect)?;
        stream
            .set_write_timeout(Some(timeout))
            .map_err(|_| TerminalError::Connect)?;
        stream
            .set_nodelay(true)
            .map_err(|_| TerminalError::Connect)?;
        let config = WebSocketConfig::default()
            .read_buffer_size(FRAME_BYTES)
            .max_frame_size(Some(FRAME_BYTES))
            .max_message_size(Some(FRAME_BYTES))
            .write_buffer_size(0)
            .max_write_buffer_size(FRAME_BYTES * 2);
        let (mut socket, _) =
            tungstenite::client_tls_with_config(request, stream, Some(config), None).map_err(
                |error| match error {
                    tungstenite::HandshakeError::Failure(tungstenite::Error::Http(response)) => {
                        match response.status().as_u16() {
                            401 => TerminalError::SignedOut,
                            404 => TerminalError::NeedsUpdate,
                            _ => TerminalError::Connect,
                        }
                    }
                    _ => TerminalError::Connect,
                },
            )?;
        let stream = match socket.get_mut() {
            MaybeTlsStream::Plain(stream) => stream,
            MaybeTlsStream::Rustls(stream) => &mut stream.sock,
            _ => return Err(TerminalError::Connect),
        };
        // A connected worker owns both TLS directions. Bound the wait before it checks keyboard input.
        stream
            .set_read_timeout(Some(Duration::from_millis(16)))
            .map_err(|_| TerminalError::Connect)?;
        Ok(socket)
    }
}

#[derive(Deserialize)]
pub(super) struct Notice {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub attachment: u64,
    #[serde(default)]
    pub offset: u64,
    pub state: Option<State>,
    pub error: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct State {
    #[serde(default)]
    pub shared_input: bool,
    pub running: bool,
    pub responder: Option<u64>,
    pub rows: u16,
    pub columns: u16,
}

pub(super) fn resize(grid: GridSize) -> Message {
    Message::text(
        serde_json::json!({"action":"resize","rows":grid.rows,"columns":grid.cols}).to_string(),
    )
}

pub(super) fn idle(error: &tungstenite::Error) -> bool {
    matches!(error, tungstenite::Error::Io(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted))
}

#[test]
fn terminal_request_keeps_credentials_out_of_the_url() {
    let target = TerminalTarget::new(
        "https://fixture.invalid",
        "session-fixture",
        Some("fixture-node"),
        "synthetic",
    )
    .unwrap();
    let request = target.request(42).unwrap();
    assert_eq!(
        request.uri(),
        "wss://fixture.invalid/api/sessions/session-fixture/terminal?since=42&node=fixture-node"
    );
    assert!(request.headers()[header::AUTHORIZATION].is_sensitive());
    assert_eq!(request.headers()[header::ORIGIN], "https://fixture.invalid");
    assert!(TerminalTarget::new(
        "http://fixture.invalid",
        "session-fixture",
        None,
        "synthetic"
    )
    .is_err());
    assert!(TerminalTarget::new(
        "http://127.0.0.1:8080",
        "session-fixture",
        None,
        "synthetic"
    )
    .is_ok());
    assert!(
        TerminalTarget::new("https://fixture.invalid", "../hidden", None, "synthetic").is_err()
    );
}

#[test]
fn terminal_request_accepts_a_standalone_gateway_node() {
    let target = TerminalTarget::new(
        "http://127.0.0.1:8080",
        "session-fixture",
        Some("site:0123456789abcdef0123456789abcdef"),
        "synthetic",
    )
    .unwrap();
    assert_eq!(
        target.request(0).unwrap().uri().query(),
        Some("since=0&node=site:0123456789abcdef0123456789abcdef")
    );
    assert!(TerminalTarget::new(
        "http://127.0.0.1:8080",
        "session-fixture",
        Some("site:0123&node=peer"),
        "synthetic",
    )
    .is_err());
}

#[test]
fn terminal_cleartext_is_limited_to_loopback_and_tailnet_addresses() {
    for origin in [
        "http://[::1]",
        "http://100.64.0.0",
        "http://100.127.255.255",
    ] {
        assert!(TerminalTarget::new(origin, "session-fixture", None, "synthetic").is_ok());
    }
    for origin in [
        "http://localhost",
        "http://100.63.255.255",
        "http://100.128.0.0",
    ] {
        assert!(TerminalTarget::new(origin, "session-fixture", None, "synthetic").is_err());
    }
}
