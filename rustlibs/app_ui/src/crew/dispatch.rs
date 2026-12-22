//! The Crew route for a message that starts with an agent mention.
use super::{Agent, Crew, Thread};
use app_core::conversation::valid_id;
use app_core::conversation::Row;
use app_core::markdown::{Block, Link, Markdown, Span, BOLD};
use app_core::store::SessionRow;

pub struct Dispatch<'a> {
    pub thread: &'a str,
    pub agent: &'a str,
}

/// Makes each @name in a sent message a bold link to its agent.
pub fn link_mentions(agents: &[Agent], row: &mut Row) {
    let plain = || Markdown { text: row.text.clone(), blocks: vec![Block::Paragraph(vec![Span { range: 0..row.text.len(), flags: 0, link: None }])] };
    let mut markdown = row.markdown.as_deref().cloned().unwrap_or_else(plain);
    let found: Vec<_> = markdown.text.match_indices('@').filter_map(|(at, _)| {
        let (_, agent) = named_at(agents, &markdown.text, at)?;
        let end = markdown.text[at + 1..].char_indices().nth(agent.name.chars().count()).map_or(markdown.text.len(), |(offset, _)| at + 1 + offset);
        Some((at..end, format!("agentpack://agents/crew/{}", agent.id)))
    }).collect();
    let [Block::Paragraph(spans)] = markdown.blocks.as_mut_slice() else { return };
    if found.is_empty() { return; }
    for (range, address) in found {
        let Some(index) = spans.iter().position(|span| span.link.is_none() && span.range.start <= range.start && range.end <= span.range.end) else { continue };
        let whole = spans[index].range.clone();
        let mention = Span { range: range.clone(), flags: BOLD, link: Some(Link::Web(address.into())) };
        let around = |range: std::ops::Range<usize>| (!range.is_empty()).then_some(Span { range, flags: 0, link: None });
        spans.splice(index..=index, around(whole.start..range.start).into_iter().chain([mention]).chain(around(range.end..whole.end)));
    }
    row.markdown = Some(std::sync::Arc::new(markdown));
}

pub struct BuildOrigin {
    pub session: Box<str>,
    pub label: Box<str>,
    /// The agent that started the build, empty when unknown.
    pub agent: Box<str>,
    pub agent_id: Box<str>,
}

#[derive(Default)]
pub(super) struct Addressing {
    pub(super) thread: Box<str>,
    pub(super) member: Option<usize>,
    pub(super) outside: Vec<usize>,
}

fn mentions<'a, 'text>(
    agents: &'a [Agent],
    text: &'text str,
) -> impl Iterator<Item = (usize, &'a Agent)> + use<'a, 'text> {
    text.match_indices('@').filter_map(move |(at, _)| named_at(agents, text, at))
}

/// The agent the "@" at `at` names; where two names start there, the longer wins.
fn named_at<'a>(agents: &'a [Agent], text: &str, at: usize) -> Option<(usize, &'a Agent)> {
    if at > 0 && !text[..at].ends_with(char::is_whitespace) {
        return None;
    }
    agents.iter().enumerate()
        .filter(|(_, agent)| leading_name(&text[at + 1..], &agent.name))
        .max_by_key(|(_, agent)| agent.name.chars().count())
}

impl Crew {
    pub fn thread_recipient(&self, thread: &str, text: &str) -> Option<&str> {
        let row = self.threads.iter().find(|row| row.id.as_ref() == thread)?;
        mentions(&self.agents, text)
            .find(|(_, agent)| row.members.contains(&agent.id))
            .map(|(_, agent)| agent.id.as_ref())
            .or_else(|| self.recipient(thread))
    }

    /// The members a text names, in its order.
    pub(super) fn named(&self, text: &str, members: &[Box<str>]) -> Vec<Box<str>> {
        let mut out: Vec<Box<str>> = Vec::new();
        for (_, agent) in mentions(&self.agents, text) { if members.contains(&agent.id) && !out.contains(&agent.id) { out.push(agent.id.clone()); } }
        out
    }

    pub fn preview_addressing(&mut self, thread: &str, text: &str) {
        let preview = &mut self.addressing;
        preview.member = None;
        preview.outside.clear();
        if preview.thread.as_ref() != thread {
            preview.thread = thread.into();
        }
        let Some(row) = self.threads.iter().find(|row| row.id.as_ref() == thread) else { return };
        for (index, agent) in mentions(&self.agents, text) {
            if row.members.contains(&agent.id) {
                preview.member.get_or_insert(index);
            } else if !preview.outside.contains(&index) {
                preview.outside.push(index);
            }
        }
    }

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

    /// Each build's session and the agent that started it.
    pub(crate) fn build_owners(&self) -> impl Iterator<Item = (&str, &str)> {
        self.threads.iter().flat_map(|thread| &thread.builds).map(|build| (build.session.as_ref(), build.agent.as_ref()))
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
        agent: agent.map(|agent| agent.name.clone()).unwrap_or_default(),
        agent_id: agent.map(|agent| agent.id.clone()).unwrap_or_default(),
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
    use pxui::{testing, ui::Role};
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
    let mut ui = pxui::Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    for _ in 0..3 { ui.frame(&pxui::FrameIn::new(1200.0, 800.0), &mut draw).unwrap(); }
    let link = testing::find(&ui, Role::Button, "from Build review").unwrap();
    let at = (f64::from(link.x + link.w / 2.0), f64::from(link.y + link.h / 2.0));
    for kind in [pxui::Event::POINTER_PRESSED, pxui::Event::POINTER_RELEASED] {
        ui.frame(&pxui::FrameIn::new(1200.0, 800.0).events(&[pxui::Event::pointer(kind, 0, at.0, at.1)]), &mut draw).unwrap();
    }
    assert!(
        matches!(shell.route, crate::Route::Thread { id, .. } if id.as_ref() == "fixture-thread")
    );
}

#[cfg(test)]
#[test]
fn crew_thread_targets_the_first_mention_of_a_member() {
    let mut crew = super::crew_fixture();
    crew.agents.push(Agent { id: "long".into(), name: "Dana Lee".into(), ..Agent::default() });
    crew.agents.push(Agent { id: "outside".into(), name: "Outside".into(), ..Agent::default() });
    crew.threads[0].members.push("long".into());
    crew.recipient = Some(("fixture-thread".into(), "fixture-agent".into()));
    assert_eq!(crew.thread_recipient("fixture-thread", "Hi @Outside and @Dana Lee, check this with @Dana"), Some("long"));
    assert_eq!(crew.thread_recipient("fixture-thread", "email@Dana Lee, @Dana-other"), Some("fixture-agent"));
    assert_eq!(crew.thread_recipient("fixture-thread", "@Dana and @Dana Lee"), Some("fixture-agent"));

    crew.preview_addressing("fixture-thread", "@Outside, ask @Dana Lee to review @Outside");
    let mut ui = pxui::Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    let route = crate::Route::Thread { id: "fixture-thread".into(), context: None };
    ui.frame(&pxui::FrameIn::new(740.0, 960.0), &mut |ui| {
        crew.draw(ui, &Default::default(), &route, &mut Default::default(), Some(&mut |ui, _, part| if let crate::shell::ChatPart::Thread(crew, _) = part { crew.draw_to(ui, "fixture-thread") }));
    }).unwrap();
    for value in ["Dana Lee", "· Outside isn't in this thread", "Auto · Codex"] {
        assert!(pxui::testing::find(&ui, pxui::Role::Label, value).is_some(), "missing {value}");
    }
    assert_eq!(crew.addressing.outside.len(), 1);
}
