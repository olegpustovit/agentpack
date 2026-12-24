//! Deep-link routes for the Agentpack app.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionQuery {
    pub q: Option<Box<str>>,
    pub group: Option<Box<str>>,
    pub new: bool,
    pub view_history: bool,
    pub find: Option<Box<str>>,
    pub project: Option<Box<str>>,
    pub on: Option<Box<str>>,
    pub by: Option<Box<str>>,
    pub sub: Option<Box<str>>,
    pub review: bool,
    pub file: Option<Box<str>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Agents,
    Thread { id: Box<str>, context: Option<Box<str>> },
    NewThread { with: Option<Box<str>> },
    Crew { saved: Option<Box<str>> },
    CrewAgent { id: Box<str>, oauth_login: Option<Box<str>> },
    CrewEdit { id: Box<str> },
    Sessions { filters: SessionQuery },
    Session { machine: Box<str>, id: Box<str>, filters: SessionQuery },
    Project { machine: Box<str>, folder: Box<str>, install: bool, find: Option<Box<str>> },
    System { query: SystemQuery, anchor: Option<Box<str>> },
    Machine { id: Box<str> },
    Login { return_to: Option<Box<str>> },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SystemQuery {
    pub range: Option<Box<str>>,
    pub issue: Option<Box<str>>,
    pub status: Option<Box<str>>,
    pub callback: Option<Box<str>>,
    pub oauth_login: Option<Box<str>>,
    pub connection: Option<Box<str>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    Empty,
    BadPath,
}

pub fn parse(raw: &str) -> Result<Route, ParseError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(ParseError::Empty);
    }
    let rest = raw.strip_prefix("agentpack://").unwrap_or(raw);
    let (path_and_query, anchor) = rest.split_once('#').map_or((rest, None), |(a, b)| (a, Some(b)));
    let (path, query) = path_and_query.split_once('?').map_or((path_and_query, ""), |(a, b)| (a, b));
    let segments: Vec<_> = path.split('/').filter(|s| !s.is_empty()).collect();
    parse_segments(&segments, query, anchor)
}

fn parse_segments(path: &[&str], query: &str, anchor: Option<&str>) -> Result<Route, ParseError> {
    let session_q = parse_session_query(query);
    match path {
        [] => Ok(Route::Agents),
        ["login"] => Ok(Route::Login {
            return_to: take_query(query, "return_to").filter(|target| login_destination(target).is_some()),
        }),
        ["agents"] => Ok(Route::Agents),
        ["agents", "t", id] => Ok(Route::Thread { id: Box::from(*id), context: take_query(query, "context") }),
        ["agents", "new-thread"] => Ok(Route::NewThread { with: take_query(query, "with") }),
        ["agents", "crew"] => Ok(Route::Crew { saved: take_query(query, "saved") }),
        ["agents", "crew", id] if *id == "new" || flag_query(query, "edit") => {
            Ok(Route::CrewEdit { id: (*id).into() })
        }
        ["agents", "crew", id] => Ok(Route::CrewAgent {
            id: (*id).into(), oauth_login: take_query(query, "oauth_login"),
        }),
        ["sessions"] => Ok(Route::Sessions { filters: session_q }),
        ["sessions", "project", machine, folder] => Ok(Route::Project {
            machine: Box::from(*machine),
            folder: decode(folder).into_boxed_str(),
            install: flag_query(query, "install"),
            find: take_query(query, "find"),
        }),
        ["sessions", machine, id] => Ok(Route::Session { machine: Box::from(*machine), id: Box::from(*id), filters: session_q }),
        ["system"] => Ok(Route::System { query: parse_system_query(query), anchor: anchor.map(str::to_owned).map(Into::into) }),
        ["system", pane @ ("settings" | "vault")] => Ok(Route::System { query: parse_system_query(query), anchor: Some((*pane).into()) }),
        ["usage"] => Ok(Route::System { query: parse_system_query(query), anchor: Some("usage".into()) }),
        ["usage", ..] | ["limits"] => Ok(Route::System { query: SystemQuery::default(), anchor: Some("usage".into()) }),
        ["machines"] | ["machines", "topology"] => Ok(Route::System { query: SystemQuery::default(), anchor: Some(Box::from("machines")) }),
        ["machines", id] => Ok(Route::Machine { id: Box::from(*id) }),
        ["settings"] => Ok(Route::System { query: parse_system_query(query), anchor: Some(Box::from("settings")) }),
        ["settings", pane] => {
            let anchor = match *pane {
                "connections" => "vault",
                "diagnostics" => "problems",
                "replication" => "machines",
                "agents" | "packages" | "omp" | "notifications" | "sharing" | "vault" | "git" | "git-identities" | "memory" => *pane,
                _ => "settings",
            };
            Ok(Route::System { query: parse_system_query(query), anchor: Some(anchor.into()) })
        }
        ["library"] | ["library", ..] => Ok(Route::Sessions { filters: SessionQuery::default() }),
        _ => Err(ParseError::BadPath),
    }
}

impl Route {
    pub fn connection_return(&self) -> Option<&str> {
        let id = match self {
            Self::CrewAgent { oauth_login, .. } => oauth_login.as_deref(),
            Self::System { query, anchor } if matches!(anchor.as_deref(), Some("vault" | "connections"))
                && !matches!(query.callback.as_deref(), Some("denied" | "expired" | "canceled")) => query.oauth_login.as_deref(),
            _ => None,
        }?;
        app_core::conversation::valid_id(id).then_some(id)
    }
}

pub fn login_destination(target: &str) -> Option<Route> {
    let path = target.split(['?', '#']).next()?;
    let local = path.strip_prefix('/')?;
    if path.contains("//") || target.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    for segment in local.split('/') {
        let segment = decode(segment);
        if matches!(segment.as_str(), "." | "..")
            || segment.contains(['/', '\\'])
            || segment.chars().any(char::is_control)
        {
            return None;
        }
    }
    match local.split('/').next()? {
        "" | "sessions" | "library" | "machines" | "usage" | "limits" | "settings" | "system" => {
            parse(target).ok()
        }
        _ => None,
    }
}

fn parse_session_query(query: &str) -> SessionQuery {
    SessionQuery {
        q: take_query(query, "q"),
        group: take_query(query, "group"),
        new: flag_query(query, "new"),
        view_history: take_query(query, "view").as_deref() == Some("history"),
        find: take_query(query, "find"),
        project: take_query(query, "project"),
        on: take_query(query, "on"),
        by: take_query(query, "by"),
        sub: take_query(query, "sub"),
        review: flag_query(query, "review") || take_query(query, "review").as_deref() == Some("1"),
        file: take_query(query, "file"),
    }
}

fn parse_system_query(query: &str) -> SystemQuery {
    SystemQuery {
        range: take_query(query, "range"),
        issue: take_query(query, "issue"),
        status: take_query(query, "status"),
        callback: take_query(query, "callback"),
        oauth_login: take_query(query, "oauth_login"),
        connection: take_query(query, "connection"),
    }
}

fn take_query(query: &str, key: &str) -> Option<Box<str>> {
    query.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| decode(v).into_boxed_str())
    })
}

fn flag_query(query: &str, key: &str) -> bool {
    query.split('&').any(|pair| pair == key || pair.starts_with(&(key.to_owned() + "=")))
}

fn decode(value: &str) -> String {
    let mut decoded = Vec::with_capacity(value.len());
    let mut bytes = value.as_bytes();
    while let Some((&first, rest)) = bytes.split_first() {
        if let [b'%', a, b, tail @ ..] = bytes {
            if let (Some(a), Some(b)) = (char::from(*a).to_digit(16), char::from(*b).to_digit(16)) {
                decoded.push(((a << 4) | b) as u8);
                bytes = tail;
                continue;
            }
        }
        decoded.push(first);
        bytes = rest;
    }
    String::from_utf8(decoded).unwrap_or_else(|_| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions() -> Route {
        Route::Sessions { filters: SessionQuery::default() }
    }

    #[test]
    fn route_root_and_agents() {
        assert_eq!(parse("/").unwrap(), Route::Agents);
        assert_eq!(parse("/agents").unwrap(), Route::Agents);
        assert_eq!(parse("agentpack://agents").unwrap(), Route::Agents);
    }

    #[test]
    fn route_login_crew_threads() {
        assert_eq!(parse("/login?return_to=%2Fsessions").unwrap(), Route::Login { return_to: Some(Box::from("/sessions")) });
        assert_eq!(parse("/agents/crew").unwrap(), Route::Crew { saved: None });
        assert_eq!(parse("/agents/crew?saved=guide").unwrap(), Route::Crew { saved: Some("guide".into()) });
        assert_eq!(parse("/agents/crew/guide?edit=1").unwrap(), Route::CrewEdit { id: "guide".into() });
        assert_eq!(parse("/agents/crew/guide?oauth_login=opaque").unwrap(), Route::CrewAgent {
            id: "guide".into(), oauth_login: Some("opaque".into()),
        });
        assert_eq!(parse("/agents/crew/new").unwrap(), Route::CrewEdit { id: Box::from("new") });
        assert_eq!(parse("/agents/t/t1?context=agent").unwrap(), Route::Thread { id: Box::from("t1"), context: Some(Box::from("agent")) });
        assert_eq!(parse("/agents/new-thread?with=claude").unwrap(), Route::NewThread { with: Some(Box::from("claude")) });
    }

    #[test]
    fn connection_return_polls_only_valid_ids_on_the_returning_view() {
        for path in ["/agents/crew/guide?oauth_login=opaque", "/system?oauth_login=opaque#vault", "/settings/connections?oauth_login=opaque"] {
            assert_eq!(parse(path).unwrap().connection_return(), Some("opaque"));
        }
        for path in ["/agents/crew/guide?edit&oauth_login=opaque", "/system?oauth_login=opaque#usage",
            "/system?callback=denied&oauth_login=opaque#vault", "/system?oauth_login=%2Fother#vault"]
        {
            assert_eq!(parse(path).unwrap().connection_return(), None);
        }
    }

    #[test]
    fn login_destination_rejects_external_normalized_and_credential_routes() {
        for target in ["/", "/sessions/local/chat?q=limits#reply", "/settings/account", "/system#machines"] {
            assert_eq!(login_destination(target), parse(target).ok());
        }
        for target in [
            "//other.example/sessions", "https://example.com/sessions", "/\\other.example/sessions",
            "/\t/other.example", "/%2F%2Fother.example/sessions", "/sessions/..%2fapi/status",
            "/sessions/%2e%2e/status", "/sessions/local/%5cchat", "/sessions/local/%00chat",
            "/login?return_to=/sessions", "/api/sessions", "/oauth/token", "/just-unknown",
        ] {
            assert_eq!(login_destination(target), None, "{target:?}");
        }
        assert_eq!(parse("/login?return_to=%2F%2Fother.example"), Ok(Route::Login { return_to: None }));
    }

    #[test]
    fn route_sessions_and_project() {
        assert_eq!(parse("/sessions").unwrap(), sessions());
        assert_eq!(parse("/sessions?q=foo&group=project&view=history&on=node&by=claude").unwrap(), Route::Sessions {
            filters: SessionQuery {
                q: Some(Box::from("foo")),
                group: Some(Box::from("project")),
                view_history: true,
                on: Some(Box::from("node")),
                by: Some(Box::from("claude")),
                ..SessionQuery::default()
            },
        });
        assert_eq!(parse("/sessions?new=1").unwrap(), Route::Sessions { filters: SessionQuery { new: true, ..SessionQuery::default() } });
        assert_eq!(parse("/sessions/fixture-desk/s1?review=1&file=a.rs").unwrap(), Route::Session {
            machine: Box::from("fixture-desk"),
            id: Box::from("s1"),
            filters: SessionQuery { review: true, file: Some(Box::from("a.rs")), ..SessionQuery::default() },
        });
        assert_eq!(parse("/sessions/project/fixture-desk/agentpack?install&find=skill").unwrap(), Route::Project {
            machine: Box::from("fixture-desk"),
            folder: Box::from("agentpack"),
            install: true,
            find: Some(Box::from("skill")),
        });
    }

    #[test]
    fn route_system_machines_redirects() {
        assert_eq!(parse("/system?range=7d#usage").unwrap(), Route::System {
            query: SystemQuery { range: Some(Box::from("7d")), ..SystemQuery::default() },
            anchor: Some(Box::from("usage")),
        });
        assert_eq!(parse("/machines/fixture-desk").unwrap(), Route::Machine { id: Box::from("fixture-desk") });
        assert_eq!(parse("/usage").unwrap(), Route::System { query: SystemQuery::default(), anchor: Some(Box::from("usage")) });
        assert_eq!(parse("/limits").unwrap(), Route::System { query: SystemQuery::default(), anchor: Some(Box::from("usage")) });
        assert_eq!(parse("/machines/topology").unwrap(), Route::System { query: SystemQuery::default(), anchor: Some(Box::from("machines")) });
        assert_eq!(parse("/settings/vault").unwrap(), Route::System { query: SystemQuery::default(), anchor: Some(Box::from("vault")) });
        assert_eq!(parse("/usage/drill-down/older?range=month"), parse("/system#usage"));
        assert_eq!(parse("/limits?range=month"), parse("/system#usage"));
        for (alias, anchor) in [
            ("connections", "vault"), ("diagnostics", "problems"), ("replication", "machines"),
            ("agents", "agents"), ("packages", "packages"), ("omp", "omp"), ("notifications", "notifications"),
            ("sharing", "sharing"), ("other", "settings"),
        ] {
            let params = "issue=abc&status=resolved&callback=ok&oauth_login=opaque&connection=fixture";
            assert_eq!(parse(&format!("/settings/{alias}?{params}")), parse(&format!("/system?{params}#{anchor}")));
        }
        assert_eq!(parse("/library/skills").unwrap(), sessions());
    }
}
