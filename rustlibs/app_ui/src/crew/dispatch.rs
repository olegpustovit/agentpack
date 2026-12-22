//! The Crew route for a message that starts with an agent mention.
use super::{Agent, Crew, Thread};
use app_core::conversation::valid_id;
use app_core::store::SessionRow;

pub struct Dispatch<'a> {
    pub thread: &'a str,
    pub agent: &'a str,
}

pub struct BuildOrigin {
    pub session: Box<str>,
    pub label: Box<str>,
}

impl Crew {
    pub fn build_origin(&self, session: &str) -> Option<(&Thread, &BuildOrigin)> {
        if !self.available() {
            return None;
        }
        self.threads.iter().find_map(|thread| {
            thread
                .builds
                .iter()
                .find(|build| build.session.as_ref() == session)
                .map(|build| (thread, build))
        })
    }

    pub fn composer_dispatch(&self, text: &str, session: &str) -> Option<Dispatch<'_>> {
        if !self.available() {
            return None;
        }
        let mention = text.trim_start().strip_prefix('@')?;
        let agent = self
            .agents
            .iter()
            .rev()
            .filter(|agent| leading_name(mention, &agent.name))
            .max_by_key(|agent| agent.name.chars().count())?;
        let member = |thread: &&Thread| thread.members.contains(&agent.id);
        let thread = self
            .threads
            .iter()
            .filter(member)
            .find(|thread| has_build(thread, session))
            .or_else(|| {
                self.threads
                    .iter()
                    .filter(member)
                    .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
            })?;
        Some(Dispatch {
            thread: &thread.id,
            agent: &agent.id,
        })
    }
}

fn has_build(thread: &Thread, session: &str) -> bool {
    thread
        .builds
        .iter()
        .any(|build| build.session.as_ref() == session)
}

fn leading_name(text: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let end = text
        .char_indices()
        .nth(name.chars().count())
        .map_or(text.len(), |(offset, _)| offset);
    let (prefix, rest) = text.split_at(end);
    if rest
        .as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return false;
    }
    prefix.eq_ignore_ascii_case(name)
        || (!prefix.is_ascii() || !name.is_ascii())
            && prefix
                .chars()
                .flat_map(char::to_lowercase)
                .eq(name.chars().flat_map(char::to_lowercase))
}

pub fn with_session_source(text: &str, session: &SessionRow) -> Box<str> {
    if !valid_id(&session.node_id) || !valid_id(&session.id) {
        return text.into();
    }
    let name = if session.name.is_empty() {
        &session.title
    } else {
        &session.name
    };
    let safe = name.replace(['[', ']', '@', '\\'], " ");
    let safe = safe.split_whitespace().collect::<Vec<_>>().join(" ");
    let label = if safe.is_empty() {
        session.id.as_ref()
    } else {
        safe.as_str()
    };
    format!(
        "{text}\n\nFrom [{label}](/sessions/{}/{})",
        session.node_id, session.id
    )
    .into_boxed_str()
}

pub fn build_origin(session: Box<str>, agent: Option<&Agent>, thread: &str) -> BuildOrigin {
    let label = if let Some(agent) = agent {
        format!("from {} · {thread}", agent.name)
    } else {
        format!("from {thread}")
    };
    BuildOrigin {
        session,
        label: label.into_boxed_str(),
    }
}

#[cfg(test)]
#[test]
fn crew_composer_dispatch_prefers_its_origin_then_the_agents_newest_thread() {
    let mut crew = super::crew_fixture();
    crew.agents.push(Agent {
        id: "second-dana".into(),
        name: "Dana".into(),
        seed: 2,
        rev: 0,
        job: "".into(),
        instructions: "".into(),
        builds: crate::crew::Builds::Never,
        ..Agent::default()
    });
    crew.threads[0].builds = vec![build_origin(
        "build-one".into(),
        crew.agents.first(),
        "Fixture",
    )];
    crew.threads[0].updated_at = "2026-01-01".into();
    crew.threads.push(Thread {
        id: "latest".into(),
        title: "Latest".into(),
        members: vec!["fixture-agent".into()],
        needs_you: false,
        working: false,
        context: None,
        builds: Vec::new(),
        updated_at: "2026-12-01".into(),
        ..Thread::default()
    });
    assert_eq!(
        crew.composer_dispatch(" @dana, check", "build-one")
            .unwrap()
            .thread,
        "fixture-thread"
    );
    assert_eq!(
        crew.composer_dispatch("@DANA check", "elsewhere")
            .unwrap()
            .thread,
        "latest"
    );
    for input in [
        "ask @Dana to check",
        "@Dana-other check",
        "@Dana_2 check",
        "@Dana2 check",
    ] {
        assert!(crew.composer_dispatch(input, "build-one").is_none());
    }
    crew.unavailable();
    assert!(crew.composer_dispatch("@Dana check", "build-one").is_none());
}

#[cfg(test)]
#[test]
fn crew_dispatch_source_links_back_to_the_exact_chat() {
    let session = SessionRow {
        id: "session-one".into(),
        node_id: "node-one".into(),
        name: "[Check @status]".into(),
        ..SessionRow::default()
    };
    assert_eq!(
        with_session_source("@Dana check", &session).as_ref(),
        "@Dana check\n\nFrom [Check status](/sessions/node-one/session-one)"
    );
}

#[cfg(test)]
#[test]
fn crew_dispatch_frame_opens_the_builds_source_thread() {
    use pxui::{doc, testing, ui::Role};
    let store = app_core::fixtures::store();
    let session = store
        .sessions
        .iter()
        .find(|row| row.id.as_ref() == "session-fixture-00")
        .unwrap();
    let mut shell = crate::shell::Shell::new(crate::Route::Session {
        machine: session.node_id.clone(),
        id: session.id.clone(),
        filters: Default::default(),
    });
    shell.crew = super::crew_fixture();
    let mut draw = |ui: &mut pxui::Ui| {
        shell.frame(ui, &store);
    };
    let mut ui = doc::frames(3, &mut draw);
    let link = testing::find(&ui, Role::Button, "from Build review").unwrap();
    testing::click(
        &mut ui,
        (link.x + link.w / 2.) as f64,
        (link.y + link.h / 2.) as f64,
        &mut draw,
    );
    assert!(
        matches!(shell.route, crate::Route::Thread { id, .. } if id.as_ref() == "fixture-thread")
    );
}
