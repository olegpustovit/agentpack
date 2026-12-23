//! Making and editing an agent (web crew/builder.tsx).
use super::agent::{pair, scope, Limit};
use super::face::{face, Mood};
use super::field::{area, error, line, Area};
use super::list::primary;
use super::pick::{picker, Choice};
use super::{machine_name, project_label, Action, Agent, Builds, Crew, Draft};
use crate::kit::{self, BODY, CTL, META, S};
use crate::shell::new_session::LOCAL;
use crate::Route;
use app_core::readers::crew::Traits;
use app_core::store::Store;
use pxui::ui::{key_of, Align, Edges, Node, Size};
use pxui::{Pressable, Role, Ui};
use std::hash::{BuildHasher, Hasher};

const EXAMPLES: [&str; 3] = ["Tell me when main breaks on CI", "Every morning, summarise what my builds did", "Review my open PRs and flag risky ones"];
const POLICIES: [(Builds, &str); 3] = [(Builds::Never, "Never builds"), (Builds::Ask, "Asks before starting a build"), (Builds::Auto, "Starts builds on its own")];
const BODIES: [&str; 7] = ["Round", "Puff", "Bear", "Drop", "Sprite", "Waddle", "Orbit"];
const EYES: [&str; 4] = ["Big", "Wide", "Small", "Sleepy"];
const MOUTHS: [&str; 6] = ["Smile", "Cat", "O", "Wavy", "Blep", "Smirk"];
/// Stands for an agent until its gateway has made it.
pub const PENDING: &str = "pending-agent";

fn random_seed() -> i64 { (std::hash::RandomState::new().build_hasher().finish() % 1_000_000) as i64 }

/// The traits of body `index` of `BODIES`.
fn body(index: usize) -> Traits {
    let mut traits = Traits::new();
    for (key, value) in [("lobes", 0.0), ("peak", 0.0), ("sats", 0.0), ("spin", 0.0), ("squash", [0.05, 0.0, 0.15, -0.1, 0.0, 0.25, 0.0][index])] { traits.insert(key.into(), value.into()); }
    for key in ["muzzle", "arms", "legs", "antenna"] { traits.insert(key.into(), false.into()); }
    traits.insert("ears".into(), if index == 2 { "round" } else { "none" }.into());
    // Only the bodies that set a squash carry one.
    if matches!(index, 1 | 4 | 6) { traits.remove("squash"); }
    match index {
        1 => for (key, value) in [("lobes", 6.0), ("lobeSize", 0.46), ("lobeSpread", 0.9), ("spin", 0.35)] { traits.insert(key.into(), value.into()); },
        2 => { traits.insert("muzzle".into(), true.into()); }
        3 => { traits.insert("peak".into(), 1.0.into()); }
        4 => for key in ["arms", "antenna"] { traits.insert(key.into(), true.into()); },
        5 => { traits.insert("legs".into(), true.into()); }
        6 => { traits.insert("sats".into(), 1.0.into()); traits.insert("satMode".into(), "orbit".into()); }
        _ => {}
    }
    traits
}

fn eyes(index: usize) -> Traits {
    let [size, gap, lid] = [[0.19, 0.38, 0.0], [0.155, 0.58, 0.0], [0.13, 0.48, 0.0], [0.17, 0.46, 0.42]][index];
    [("eyeSize", size), ("eyeGap", gap), ("lid", lid)].map(|(key, value)| (key.to_owned(), value.into())).into_iter().collect()
}

/// The words of a line that carry its meaning.
fn keywords(line: &str) -> impl Iterator<Item = &str> {
    const STOP: [&str; 13] = ["about", "and", "the", "for", "with", "that", "this", "from", "into", "only", "your", "their", ""];
    line.split(|letter: char| !letter.is_ascii_alphanumeric()).filter(|word| word.len() > 2 && !STOP.iter().any(|stop| stop.eq_ignore_ascii_case(word)))
        .map(|word| word.strip_suffix(['s', 'S']).unwrap_or(word))
}

/// Whether two lines have two keywords in common.
fn alike(a: &str, b: &str) -> bool {
    let mut shared = keywords(a).filter(|word| keywords(b).any(|other| other.eq_ignore_ascii_case(word)));
    shared.next().is_some_and(|first| shared.any(|word| !word.eq_ignore_ascii_case(first)))
}

/// The first other agent that already handles something this draft asks for, and that line.
fn overlap<'a>(draft: &Draft, agents: &'a [Agent]) -> Option<(&'a str, &'a str)> {
    agents.iter().filter(|agent| draft.id.as_ref() != Some(&agent.id)).find_map(|agent| {
        let line = agent.handles.iter().find(|theirs| std::iter::once(draft.job.as_str()).chain(draft.handles.lines()).any(|mine| alike(theirs, mine)))?;
        Some((agent.name.as_ref(), line.as_ref()))
    })
}

fn row(ui: &mut Ui, label: &str, mut f: impl FnMut(&mut Ui)) {
    ui.id(key_of(0, label), |ui| { pair(ui, Align::Center, *CTL, |ui| {
        ui.label(label, META.w_px(120.0));
        ui.column(Node::column().w(Size::Grow), |ui| f(ui));
    }); });
}

/// The way back, then the page's name.
fn head(ui: &mut Ui, back: &str, title: &str) -> bool {
    let mut left = false;
    ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
        left = kit::word(ui, "back", back).clicked;
        kit::headline(ui, title, false);
    });
    left
}

impl Crew {
    pub(super) fn draw_new_agent(&mut self, ui: &mut Ui) -> Option<Route> {
        let fresh = self.drafted_for.as_deref() != Some("new");
        if fresh {
            let seed = random_seed();
            self.draft = Some(Draft { seed, look: super::Look::new(seed, &Traits::new()), builds_max: 1, ..Draft::default() });
            self.drafted_for = Some("new".into());
        }
        let draft = self.draft.as_mut()?;
        let (mut next, mut submit) = (None, false);
        kit::page(ui, "crew-pane", |ui| {
            ui.column(Node::column().w(Size::Grow).gap(S[4]), |ui| {
                if head(ui, "‹ Crew", "New agent") { next = Some(Route::Crew { saved: None }); }
                ui.row(Node::row().w(Size::Grow).gap(S[4]).align(Align::Center), |ui| {
                    face(ui, "face", &draft.look, if draft.name.trim().is_empty() { "New agent" } else { draft.name.trim() }, 96.0, Mood::Idle);
                    ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                        submit |= line(ui, "agent-name", "Name", "Name", &mut draft.name, Size::Grow, false);
                        ui.row(kit::FIT.gap(S[3]).align(Align::Center), |ui| {
                            let mut seed = draft.seed;
                            if kit::word(ui, "shuffle", "Shuffle").clicked { seed = random_seed(); }
                            let mut text = draft.seed.to_string();
                            submit |= line(ui, "agent-seed", "Seed", "", &mut text, Size::Px(112.0), false);
                            if seed == draft.seed { seed = text.chars().filter(char::is_ascii_digit).take(15).collect::<String>().parse().unwrap_or(0); }
                            if seed != draft.seed {
                                draft.seed = seed;
                                draft.look = super::Look::new(seed, &draft.traits);
                                ui.request_frame();
                            }
                        });
                    });
                });
                if let Some((end, _)) = draft.name.char_indices().nth(18) { draft.name.truncate(end); }
                ui.column(Node::column().w(Size::Grow), |ui| {
                    let max = ui.content_rect().h * 0.4;
                    let mut example = None;
                    let job = Area { name: "What should it do?", placeholder: "What should it do?", body: *BODY, min: 96.0, max, pad: S[2], grab: fresh, enter: true, ..Area::DEFAULT };
                    submit |= area(ui, "agent-job", &mut draft.job, &job);
                    if draft.tried && draft.job.trim().is_empty() { error(ui, "Say what it should do."); }
                    ui.column(Node::column().w(Size::Fit).padding(Edges::ZERO.t(S[1])), |ui| {
                        for (index, text) in EXAMPLES.iter().enumerate() { if kit::quiet(ui, index as i64, text).clicked { example = Some(*text); } }
                    });
                    if let Some(text) = example {
                        draft.job = text.into();
                        ui.request_frame();
                    }
                });
                submit |= primary(ui, "save-agent", "Create", false).clicked;
            });
        });
        if submit {
            draft.tried = draft.job.trim().is_empty();
            if draft.tried { return next; }
            self.action = Some(Action::SaveAgent(draft.clone()));
            let agent = Agent { id: PENDING.into(), name: if draft.name.trim().is_empty() { "New agent".into() } else { draft.name.trim().into() }, look: draft.look, seed: draft.seed, job: draft.job.trim().into(), ..Agent::default() };
            self.agents.push(agent);
            return Some(Route::Crew { saved: Some(PENDING.into()) });
        }
        next
    }

    /// Takes back the agent that could not be made; its draft waits in New agent.
    pub fn create_failed(&mut self) { self.agents.retain(|agent| agent.id.as_ref() != PENDING); }

    /// Drops the draft and its stand-in once the agent exists.
    pub fn created(&mut self) {
        self.create_failed();
        (self.draft, self.drafted_for) = (None, None);
    }

    pub(super) fn draw_builder(&mut self, ui: &mut Ui, store: &Store, id: &str) -> Option<Route> {
        if self.drafted_for.as_deref() != Some(id) {
            self.draft = self.agent(id).map(Draft::from);
            self.drafted_for = Some(id.into());
            self.pick = Default::default();
        }
        let saved = self.agents.iter().chain(&self.retired).find(|agent| agent.id.as_ref() == id);
        let (Some(draft), Some(saved)) = (self.draft.as_mut(), saved) else {
            kit::page(ui, "crew-pane", |ui| { ui.label("No such agent", *BODY); });
            return None;
        };
        let (agents, pick) = (&self.agents, &mut self.pick);
        let (mut next, mut submit, mut delete) = (None, false, false);
        let page = || Route::CrewAgent { id: id.into(), oauth_login: None };
        kit::page(ui, "crew-pane", |ui| {
            ui.column(Node::column().w(Size::Grow).gap(S[4]), |ui| {
                if head(ui, &text!("‹ {}", saved.name), &saved.name) { next = Some(page()); }
                ui.column(Node::column().w(Size::Grow).gap(S[1]), |ui| {
                    row(ui, "Name", |ui| {
                        submit |= line(ui, "agent-name", "Name", "", &mut draft.name, Size::Grow, false);
                        if draft.tried && draft.name.trim().is_empty() { error(ui, "Give the agent a name."); }
                    });
                    if let Some((end, _)) = draft.name.char_indices().nth(18) { draft.name.truncate(end); }
                    row(ui, "Job", |ui| {
                        area(ui, "agent-job", &mut draft.job, &Area { name: "Job", body: *BODY, ..Area::DEFAULT });
                        if draft.tried && draft.job.trim().is_empty() { error(ui, "Give the agent a job."); }
                        if let Some((name, line)) = overlap(draft, agents) {
                            ui.row(Node::row().w(Size::Grow).padding(Edges::ZERO.t(S[0])), |ui| { ui.label_fmt(format_args!("Overlaps {name}: “{line}”"), META.color(kit::TEXT).grow().wrap()); });
                        }
                    });
                    row(ui, "Instructions", |ui| {
                        area(ui, "agent-instructions", &mut draft.instructions, &Area { name: "Instructions", placeholder: "Sent ahead of the first message", body: *BODY, min: 96.0, max: 96.0, pad: S[2], ..Area::DEFAULT });
                    });
                });
                character(ui, pick, draft);
                ui.column(Node::column().w(Size::Grow), |ui| {
                    let more = kit::word(ui, "more", "More");
                    kit::expandable(ui, &more.handle, draft.more);
                    if more.clicked { draft.more = !draft.more; ui.request_frame(); }
                    if draft.more { submit |= more_rows(ui, store, pick, draft); }
                });
                ui.row(kit::FIT.gap(S[4]).align(Align::Center), |ui| {
                    submit |= primary(ui, "save-agent", "Save", false).clicked;
                    if kit::quiet(ui, "cancel-agent", "Cancel").clicked { next = Some(Route::Crew { saved: None }); }
                });
                delete = kit::quiet(ui, "retire-agent", "Delete agent").clicked;
            });
        });
        if delete { self.confirming = Some(super::Confirming::Agent(id.into())); }
        if submit {
            draft.tried = draft.name.trim().is_empty() || draft.job.trim().is_empty();
            if draft.tried { return next; }
            next = Some(page());
            self.action = Some(Action::SaveAgent(draft.clone()));
        }
        if next.is_some() { (self.draft, self.drafted_for) = (None, None); }
        next
    }
}

/// The face, and the words that change it.
fn character(ui: &mut Ui, pick: &mut super::pick::Open, draft: &mut Draft) {
    let mut changed = false;
    ui.row(Node::row().w(Size::Grow).gap(S[5]).align(Align::Center).padding(Edges::ZERO.t(S[3])), |ui| {
        face(ui, "face", &draft.look, &draft.name, 120.0, Mood::Idle);
        ui.column(Node::column().w(Size::Grow), |ui| {
            if kit::word(ui, "shuffle", "Shuffle").clicked {
                (draft.seed, draft.traits, changed) = (random_seed(), Traits::new(), true);
            }
            let look = draft.look;
            let nearest = |count: usize, preset: fn(usize) -> Traits| {
                let score = |index| look.likeness(&preset(index));
                (1..count).fold(0, |best, index| if score(index) > score(best) { index } else { best })
            };
            // The look moves only when it is picked anew.
            if draft.nearest.0 != look.key() { draft.nearest = (look.key(), nearest(BODIES.len(), body), nearest(EYES.len(), eyes)); }
            let shown = [draft.nearest.1, draft.nearest.2, look.mouth_index()];
            for (at, (label, names)) in [("Body", &BODIES[..]), ("Eyes", &EYES), ("Mouth", &MOUTHS)].into_iter().enumerate() {
                let Some(index) = choose(ui, pick, label, names, shown[at]) else { continue };
                changed = true;
                match at {
                    0 => draft.traits.extend(body(index)),
                    1 => draft.traits.extend(eyes(index)),
                    _ => { draft.traits.insert("mouth".into(), MOUTHS[index].to_lowercase().into()); }
                }
            }
        });
    });
    if changed {
        draft.look = super::Look::new(draft.seed, &draft.traits);
        ui.request_frame();
    }
}

fn choose(ui: &mut Ui, pick: &mut super::pick::Open, label: &'static str, names: &[&str], current: usize) -> Option<usize> {
    let mut chosen = None;
    row(ui, label, |ui| { ui.column(Node::column().w(Size::Fit).padding(Edges::ZERO.t(if kit::phone() { 0.0 } else { 0.5 })), |ui| {
        chosen = picker(ui, label, pick, label, names[current], BODY.weight(650), names.iter().map(|name| Choice::new(name)), Some(current));
    }); });
    chosen
}

fn more_rows(ui: &mut Ui, store: &Store, pick: &mut super::pick::Open, draft: &mut Draft) -> bool {
    let mut submit = false;
    ui.column(Node::column().w(Size::Grow).gap(S[1]).padding(Edges::ZERO.t(S[1])), |ui| {
        let policy = POLICIES.iter().position(|(policy, _)| *policy == draft.builds).unwrap_or(0);
        if let Some(index) = choose(ui, pick, "Builds", &POLICIES.map(|(_, name)| name), policy) { draft.builds = POLICIES[index].0; }
        if draft.builds != Builds::Never {
            if let Some(index) = choose(ui, pick, "At a time", &["1", "2", "3", "4"], (draft.builds_max.clamp(1, 4) - 1) as usize) { draft.builds_max = index as u32 + 1; }
        }
        row(ui, "Build scope", |ui| {
            let mut remove = None;
            scope(ui, store, &draft.projects, &draft.exclude_projects, &draft.exclude_machines, &mut |ui, limit, words| {
                let (at, name) = match limit {
                    Limit::All => (0, String::new()),
                    Limit::Only(index) => (1 + index, format!("Remove {}", project_label(&draft.projects[index].project_key))),
                    Limit::NotProject(index) => (100 + index, format!("Remove exclusion {}", project_label(&draft.exclude_projects[index]))),
                    Limit::NotMachine(index) => (200 + index, format!("Remove exclusion {}", machine_name(store, &draft.exclude_machines[index]))),
                };
                ui.id(at as i64, |ui| { ui.row(kit::FIT.min_h(*CTL).gap(S[2]).align(Align::Center), |ui| {
                    words(ui);
                    if at == 0 { return; }
                    let cross = ui.pressable("remove", kit::FIT.role(Role::Button).h_px(*CTL).pad_x(S[2]).align(Align::Center), &Pressable::DEFAULT.look(&kit::WASH), |ui, _| { ui.label("×", *BODY); });
                    ui.a11y_name(&cross.handle, &name);
                    if cross.clicked { remove = Some(limit); }
                }); });
            });
            match remove {
                Some(Limit::Only(index)) => { draft.projects.remove(index); }
                Some(Limit::NotProject(index)) => { draft.exclude_projects.remove(index); }
                Some(Limit::NotMachine(index)) => { draft.exclude_machines.remove(index); }
                _ => {}
            }
            let tall = kit::FIT.h_px(*CTL).align(Align::Center);
            ui.row(Node::row().w(Size::Grow).gap(S[4]).wrap(), |ui| {
                // shortcut: a project no chat used on another machine is not offered, until the app keeps every machine's project list.
                let mut projects: Vec<&Box<str>> = store.sessions.iter().chain(&store.history).map(|row| &row.project_key)
                    .chain(store.projects.iter().filter_map(|project| project.key.as_ref()))
                    .filter(|key| !key.is_empty() && !draft.exclude_projects.contains(key)).collect();
                projects.sort();
                projects.dedup();
                let mut chosen = None;
                ui.row(tall, |ui| { chosen = picker(ui, "exclude-project", pick, "Exclude a project", "Exclude a project", BODY.weight(650), projects.iter().map(|key| Choice::new(project_label(key))), None); });
                if let Some(index) = chosen { draft.exclude_projects.push(projects[index].clone()); }
                // The gateway lists its peers, never itself; saving looks up its own id.
                let own = draft.exclude_machines.iter().all(|id| store.gateways.iter().any(|row| row.id == *id)).then(|| (LOCAL, machine_name(store, LOCAL)));
                let machines: Vec<_> = own.into_iter().chain(store.gateways.iter().filter(|row| !draft.exclude_machines.contains(&row.id)).map(|row| (&*row.id, &*row.name))).collect();
                let mut chosen = None;
                ui.row(tall, |ui| { chosen = picker(ui, "exclude-machine", pick, "Exclude a machine", "Exclude a machine", BODY.weight(650), machines.iter().map(|(_, name)| Choice::new(name)), None); });
                if let Some(index) = chosen { draft.exclude_machines.push(machines[index].0.into()); }
            });
        });
        row(ui, "Handles", |ui| {
            area(ui, "agent-handles", &mut draft.handles, &Area { name: "Handles", placeholder: "One per line, 2 to 5", body: *BODY, ..Area::DEFAULT });
        });
        row(ui, "Hands off", |ui| submit |= line(ui, "agent-hands-off", "Hands off", "", &mut draft.hands_off, Size::Grow, false));
        row(ui, "Done when", |ui| submit |= line(ui, "agent-done-when", "Done when", "", &mut draft.done_when, Size::Grow, false));
    });
    submit
}

#[cfg(test)]
#[test]
fn crew_builder_names_an_overlap_and_the_nearest_presets() {
    let honey = Agent { id: "honey".into(), name: "Honey".into(), job: "Writes release notes and docs".into(), handles: vec!["Release notes drafts".into()], ..Agent::default() };
    let draft = |job: &str| Draft { job: job.into(), ..Draft::default() };
    let agents = [honey];
    assert_eq!(overlap(&draft("Writes the release note"), &agents).map(|(name, _)| name), Some("Honey"));
    assert!(overlap(&draft("Ships releases"), &agents).is_none());
    assert!(overlap(&Draft::from(&agents[0]), &agents).is_none());
    for index in 0..BODIES.len() {
        let mut traits = body(index);
        traits.extend(eyes(index % EYES.len()));
        let look = super::Look::new(7, &traits);
        let best = (0..BODIES.len()).max_by(|a, b| look.likeness(&body(*a)).total_cmp(&look.likeness(&body(*b))));
        assert_eq!(best, Some(index), "{}", BODIES[index]);
    }
}
