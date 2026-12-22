use app_core::client::ErrorKind;
use app_core::readers::project::{
    Apps,
    apps::{AppAction, AppReply, Instance, Spec, valid_app_name},
};
use pxui::{
    AreaCallbacks, Button, Dialog, DialogButton, Label, Size, TextArea, TextField, Ui, ui::Node,
};
use crate::kit::{self, Level, META, S};
use crate::settings::ledger::more_button;
use pxui::ui::{Align, Justify};
use pxui::{MenuItem, Rect};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct AppPane {
    intent: Option<Intent>,
    /// The app whose menu is open, and the word it hangs from.
    menu: Option<(usize, Rect)>,
    draft: Option<Draft>,
    removal: Option<Box<str>>,
    logs: Option<LogView>,
    error: Option<&'static str>,
}

struct LogView {
    name: Box<str>,
    directory: Box<str>,
    run_id: Option<Box<str>>,
    lines: Vec<Box<str>>,
    truncated: bool,
    next: Option<Instant>,
    failure: Option<ErrorKind>,
}

#[derive(Default)]
struct Draft {
    name: String,
    run: String,
    prepare: String,
    folder: String,
    path: String,
    port: String,
    original: Option<Spec>,
    previous: Option<Box<str>>,
}

#[derive(Clone, Copy)]
enum Intent {
    Run(usize, Option<usize>, bool),
    Open(usize, Option<usize>),
    Logs(usize, Option<usize>),
    Edit(Option<usize>),
    ReviewRemove(usize),
    Remove,
    Save,
    Cancel,
}

pub(super) enum AppCommand {
    Server(AppAction),
    Open(Box<str>),
}

impl AppPane {
    pub fn draw(&mut self, ui: &mut Ui, apps: &Apps, write: bool) -> bool {
        let write = write && !apps.read_only();
        if apps.read_only() {
            ui.label("Read-only", Label::CAPTION);
        }
        for (i, app) in apps.apps.iter().enumerate() {
            ui.id(i as u64, |ui| {
                self.instance(ui, i, None, &app.name, app.instance.as_ref(), write);
                for (j, copy) in app.instances.iter().enumerate().filter(|(_, row)| !row.own) {
                    let name = if copy.branch.is_empty() { &copy.directory } else { &copy.branch };
                    ui.id(j as u64, |ui| self.instance(ui, i, Some(j), name, Some(&copy.instance), write));
                }
            });
        }
        if let Some((i, anchor)) = self.menu {
            let menu = kit::menu_under(ui, "app-menu", anchor, true, "App", &[MenuItem::new("Edit"), MenuItem::new("Remove").danger()]);
            match menu.chosen {
                Some(0) => self.intent = Some(Intent::Edit(Some(i))),
                Some(_) => self.intent = Some(Intent::ReviewRemove(i)),
                None => {}
            }
            if menu.chosen.is_some() || menu.dismissed { self.menu = None; }
        }
        if let Some(draft) = self.draft.as_mut().filter(|_| write) {
            ui.column(Node::column().w(Size::Grow).pad(S[4]).gap(S[2]).look(pxui::theme::Look::NONE.fill(kit::ink(kit::SURFACE))), |ui| {
                edit(ui, "app-name", "App name", &mut draft.name);
                ui.label("Prepare", *META);
                if let Some(value) = ui.text_area("app-prepare", &draft.prepare, Node::DEFAULT.w(Size::Grow).h_px(64.0), &TextArea::DEFAULT.name("Prepare commands"), &AreaCallbacks::DEFAULT).changed {
                    draft.prepare.clear();
                    draft.prepare.push_str(value);
                }
                edit(ui, "app-run", "Run", &mut draft.run);
                edit(ui, "app-folder", "Folder", &mut draft.folder);
                edit(ui, "app-path", "Path", &mut draft.path);
                edit(ui, "app-port", "Port on main", &mut draft.port);
                if let Some(error) = self.error { ui.label(error, META.color(kit::DANGER).grow().wrap()); }
                ui.row(Node::row().w(Size::Grow).gap(S[2]).justify(Justify::End), |ui| {
                    if kit::button_small(ui, "cancel-app", "Cancel", Level::Edge, false).clicked { self.intent = Some(Intent::Cancel); }
                    if kit::button_small(ui, "save-app", "Save", Level::Primary, false).clicked { self.intent = Some(Intent::Save); }
                });
            });
        } else {
            super::adder(ui, S[3], |ui| {
                if apps.apps.is_empty() { ui.label("No apps", *META); }
                if write && kit::word(ui, "add-app", "Add app").clicked { self.intent = Some(Intent::Edit(None)); }
            });
        }
        let mut redraw = false;
        if let Some(name) = &self.removal {
            let response = ui.dialog(
                "confirm-remove-app",
                "Remove the app definition?",
                &[
                    DialogButton::new("Cancel").cancel(),
                    DialogButton::new("Remove").danger(),
                ],
                &Dialog::DEFAULT,
                &mut |ui: &mut Ui| {
                    ui.label(name, Label::BODY);
                    ui.label(
                        "This removes the definition from all checkouts of this project.",
                        Label::CAPTION,
                    );
                },
            );
            match response.chosen {
                Some(1) if write => self.intent = Some(Intent::Remove),
                Some(_) => {
                    self.removal = None;
                    redraw = true;
                }
                None => {}
            }
        }
        if let Some(logs) = &mut self.logs {
            let mut retry = false;
            if let Some(next) = logs.next {
                let delay = next.saturating_duration_since(Instant::now());
                if !delay.is_zero() { ui.repaint_after(delay.as_secs_f64()); }
            }
            let response = ui.dialog(
                "app-logs",
                &logs.name,
                &[DialogButton::new("Close").cancel()],
                &Dialog::DEFAULT,
                &mut |ui: &mut Ui| {
                    if let Some(error) = &logs.failure {
                        ui.label(error.unavailable_label().unwrap_or("Couldn't load logs"), Label::BODY);
                        retry = *error != ErrorKind::NeedsUpdate
                            && ui.button("retry-app-logs", "Retry", &Button::DEFAULT).clicked;
                    }
                    if logs.truncated {
                        ui.label("Showing the end of the log", Label::CAPTION);
                    }
                    if logs.lines.is_empty() && logs.failure.is_none() {
                        ui.label("No output yet", Label::BODY);
                    }
                    ui.list(
                        "app-log-lines",
                        logs.lines.len(),
                        18.0,
                        &|i| i as i64,
                        |ui, i| {
                            ui.label(&logs.lines[i], Label::MONO);
                        },
                    );
                },
            );
            if response.chosen.is_some() {
                self.logs = None;
                redraw = true;
            } else if retry {
                logs.failure = None;
                logs.next = Some(Instant::now());
                redraw = true;
            }
        }
        redraw || self.intent.is_some()
    }

    /// One copy of an app: On or Off, its state under its name, then what it can do.
    fn instance(&mut self, ui: &mut Ui, i: usize, j: Option<usize>, name: &str, instance: Option<&Instance>, write: bool) {
        let running = instance.is_some_and(Instance::running);
        let busy = instance.is_some_and(Instance::busy);
        let failed = instance.filter(|row| row.state.as_ref() == "failed");
        let mut status = failed.map_or_else(|| instance.map_or("Stopped", Instance::state_label), Instance::failure_label).to_owned();
        if let Some(row) = failed {
            if let Some(port) = row.port.filter(|port| *port != 0 && row.error_code.as_deref() == Some("port_busy")) { status += &format!(" · port {port}"); }
            if let Some(code) = row.exit_code { status += &format!(" · exit {code}"); }
            if let Some(trace) = row.trace_id.as_deref().filter(|trace| !trace.is_empty()) { status += &format!(" · Trace {trace}"); }
        }
        let url = instance.and_then(|row| row.url.as_deref()).filter(|_| running);
        if let Some(url) = url { status += &format!(" · {}", url.split_once("://").map_or(url, |(_, rest)| rest).trim_end_matches('/')); }
        let on = running || busy;
        let logs = !busy && instance.and_then(|row| row.run_id.as_ref()).is_some_and(|id| !id.is_empty());
        let mut intent = None;
        let mut run = None;
        super::line(ui, name, &status, !on && failed.is_none(), |ui| {
            if j.is_some() || !write { return; }
            let style = if on { kit::SMALL.weight(700) } else { kit::SMALL.color(kit::TEXT2) };
            let switch = kit::text_button(ui, "run-app", if on { "On" } else { "Off" }, style, kit::TEXT, *kit::CTL, true);
            ui.a11y_name(&switch.handle, &format!("Run {name}"));
            if switch.clicked && !busy { run = Some(Intent::Run(i, j, !running)); }
        }, |ui, hot| {
            if url.is_some() && kit::word(ui, "open-app", "Open").clicked { intent = Some(Intent::Open(i, j)); }
            if write && j.is_none() {
                let seen = hot || self.menu.is_some_and(|(at, _)| at == i) || ui.box_of_key("more-app").is_some_and(|more| ui.focused(&more));
                if let Some(anchor) = more_button(ui, "more-app", &format!("More for {name}"), seen) { self.menu = Some((i, anchor)); }
            }
            if logs && if failed.is_some() { kit::word(ui, "read-app-logs", "Logs").clicked } else { super::rare(ui, "read-app-logs", "Logs", &format!("Logs of {name}"), hot) } { intent = Some(Intent::Logs(i, j)); }
            if write && j.is_some() && running && kit::quiet(ui, "stop-app", "Stop").clicked { intent = Some(Intent::Run(i, j, false)); }
        });
        if let Some(intent) = run.or(intent) { self.intent = Some(intent); }
    }

    pub fn take(&mut self, apps: &Apps, directory: &str) -> Option<AppCommand> {
        let Some(intent) = self.intent.take() else {
            let logs = self.logs.as_mut()?;
            if logs.next? > Instant::now() { return None; }
            logs.next = None;
            return Some(AppCommand::Server(AppAction::Logs { name: logs.name.clone(), directory: logs.directory.clone(), run_id: logs.run_id.clone() }));
        };
        let selected = |i, j| -> Option<_> {
            let row: &app_core::readers::project::apps::App = apps.apps.get(i)?;
            let (directory, instance) = match j {
                Some(j) => {
                    let copy: &app_core::readers::project::apps::Copy = row.instances.get(j)?;
                    (&*copy.directory, Some(&copy.instance))
                }
                None => (directory, row.instance.as_ref()),
            };
            Some((&row.name, directory, instance))
        };
        let action = match intent {
            Intent::Open(i, j) => return Some(AppCommand::Open(selected(i, j)?.2?.url.clone()?)),
            Intent::Logs(i, j) => {
                let (name, directory, instance) = selected(i, j)?;
                let run_id = instance?.run_id.clone();
                self.logs = Some(LogView { name: name.clone(), directory: directory.into(), run_id: run_id.clone(), lines: Vec::new(), truncated: false, next: None, failure: None });
                AppAction::Logs {
                    name: name.clone(),
                    directory: directory.into(),
                    run_id,
                }
            }
            _ if apps.read_only() => return None,
            Intent::Run(i, j, start) => {
                let (name, directory, instance) = selected(i, j)?;
                if instance.is_some_and(Instance::busy) {
                    return None;
                }
                AppAction::Run {
                    name: name.clone(),
                    directory: directory.into(),
                    start,
                }
            }
            Intent::ReviewRemove(i) => {
                self.removal = Some(apps.apps.get(i)?.name.clone());
                return None;
            }
            Intent::Remove => {
                let name = self.removal.take()?;
                if !apps.apps.iter().any(|app| app.name == name) {
                    return None;
                }
                AppAction::Edit { name, spec: None }
            }
            Intent::Edit(i) => {
                self.error = None;
                self.draft = Some(match i {
                    Some(i) => {
                        let app = apps.apps.get(i)?;
                        Draft {
                            name: app.name.to_string(),
                            run: app.spec.run.to_string(),
                            prepare: app.spec.prepare.join("\n"),
                            folder: app.spec.cwd.to_string(),
                            path: app.spec.url_path.to_string(),
                            port: app
                                .spec
                                .port
                                .map(|port| port.to_string())
                                .unwrap_or_default(),
                            original: Some(app.spec.clone()),
                            previous: Some(app.name.clone()),
                        }
                    }
                    None => Draft::default(),
                });
                return None;
            }
            Intent::Save => {
                let draft = self.draft.as_ref()?;
                let name = draft.name.trim();
                if !valid_app_name(name) || draft.run.trim().is_empty() {
                    self.error = Some("Enter a lower-case app name and a command to run.");
                    return None;
                }
                if draft.previous.as_deref() != Some(name) && apps.apps.iter().any(|app| app.name.as_ref() == name)
                {
                    self.error = Some("An app already uses that name.");
                    return None;
                }
                let port = if draft.port.trim().is_empty() {
                    None
                } else {
                    let Ok(port) = draft.port.trim().parse::<std::num::NonZeroU16>() else {
                        self.error = Some("Enter a port between 1 and 65535.");
                        return None;
                    };
                    Some(port.get())
                };
                let path = draft.path.trim();
                let url_path = if path.is_empty() || path.starts_with('/') {
                    path.into()
                } else {
                    format!("/{path}").into()
                };
                let spec = Spec {
                        run: draft.run.trim().into(),
                        cwd: draft.folder.trim().into(),
                        url_path,
                        prepare: draft
                            .prepare
                            .lines()
                            .map(str::trim)
                            .filter(|line| !line.is_empty())
                            .map(Box::from)
                            .collect(),
                        port,
                        ..draft.original.clone().unwrap_or_default()
                };
                if let Some(previous) = draft.previous.as_ref().filter(|previous| previous.as_ref() != name) {
                    AppAction::Rename { name: name.into(), previous: previous.clone(), spec }
                } else {
                    AppAction::Edit { name: name.into(), spec: Some(spec) }
                }
            }
            Intent::Cancel => {
                self.draft = None;
                return None;
            }
        };
        Some(AppCommand::Server(action))
    }

    pub(super) fn perf_edit_first(&mut self, apps: &Apps) {
        self.intent = Some(Intent::Edit(Some(0)));
        self.take(apps, "");
    }

    pub fn reply(&mut self, reply: AppReply) -> Option<Apps> {
        match reply {
            AppReply::Changed(apps) => {
                self.draft = None;
                Some(apps)
            }
            AppReply::Logs {
                name,
                run_id,
                lines,
                truncated,
            } => {
                if let Some(logs) = self.logs.as_mut().filter(|logs| logs.name == name && logs.run_id == run_id) {
                    logs.lines = lines;
                    logs.truncated = truncated;
                    logs.failure = None;
                    logs.next = Some(Instant::now() + Duration::from_secs(1));
                }
                None
            }
        }
    }

    pub fn failed(&mut self, kind: ErrorKind) {
        if let Some(logs) = &mut self.logs {
            logs.failure = Some(kind);
            logs.next = None;
        }
    }
}

fn edit(ui: &mut Ui, id: &'static str, label: &'static str, text: &mut String) {
    if let Some(value) = ui
        .text_field(id, text, &TextField::DEFAULT.name(label))
        .changed
    {
        text.clear();
        text.push_str(value);
    }
}

#[test]
fn project_apps_separates_checkout_controls_and_read_only_snapshot() {
    use app_core::readers::project::apps::{App, Copy};
    use pxui::{Event, FrameIn, Role, doc, testing};
    let mut apps = Apps {
        source: "repo".into(),
        apps: vec![App {
            name: "fixture".into(),
            spec: Spec {
                run: "bun run dev".into(),
                ..Default::default()
            },
            instances: vec![Copy {
                directory: "/build/feature".into(),
                branch: "feature".into(),
                instance: Instance {
                    state: "running".into(),
                    ..Default::default()
                },
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut pane = AppPane::default();
    let mut ui = doc::frames(2, &mut |ui| {
        pane.draw(ui, &apps, true);
    });
    let remove = testing::find(&ui, Role::Button, "Remove app").unwrap();
    testing::click(
        &mut ui,
        f64::from(remove.x + remove.w / 2.0),
        f64::from(remove.y + remove.h / 2.0),
        &mut |ui| {
            pane.draw(ui, &apps, true);
        },
    );
    assert!(pane.take(&apps, "/main").is_none());
    let layout = FrameIn::new(1200.0, 800.0);
    for _ in 0..2 {
        ui.frame(&layout, &mut |ui| {
            pane.draw(ui, &apps, true);
        })
        .unwrap();
    }
    let confirm = testing::find(&ui, Role::Button, "Remove").unwrap();
    for kind in [Event::POINTER_PRESSED, Event::POINTER_RELEASED] {
        let event = [Event {
            kind,
            x: f64::from(confirm.x + confirm.w / 2.0),
            y: f64::from(confirm.y + confirm.h / 2.0),
            ..Default::default()
        }];
        ui.frame(&FrameIn::new(1200.0, 800.0).events(&event), &mut |ui| {
            pane.draw(ui, &apps, true);
        })
        .unwrap();
    }
    assert!(
        matches!(pane.take(&apps, "/main"), Some(AppCommand::Server(AppAction::Edit { name, spec: None })) if name.as_ref() == "fixture")
    );
    testing::frame(&mut ui, &[], &mut |ui| {
        pane.draw(ui, &apps, true);
    });
    assert!(testing::find(&ui, Role::Button, "Off").is_some());
    assert!(testing::find(&ui, Role::Button, "Stop").is_some());
    pane.intent = Some(Intent::Run(0, Some(0), false));
    assert!(
        matches!(pane.take(&apps, "/main"), Some(AppCommand::Server(AppAction::Run { directory, start: false, .. })) if directory.as_ref() == "/build/feature")
    );
    pane.perf_edit_first(&apps);
    let form = doc::frames(2, &mut |ui| {
        pane.draw(ui, &apps, true);
    });
    assert!(testing::find(&form, Role::TextArea, "Prepare commands").is_some());
    let draft = pane.draft.as_mut().unwrap();
    draft.prepare = "  bun install\n\nbun run setup  ".into();
    draft.path = "status".into();
    pane.intent = Some(Intent::Save);
    let Some(AppCommand::Server(AppAction::Edit {
        spec: Some(spec), ..
    })) = pane.take(&apps, "/main")
    else {
        panic!("expected a definition update");
    };
    assert_eq!(
        spec.prepare,
        [Box::from("bun install"), Box::from("bun run setup")]
    );
    assert_eq!(spec.url_path.as_ref(), "/status");
    pane.draft.as_mut().unwrap().name = "renamed".into();
    pane.intent = Some(Intent::Save);
    assert!(matches!(pane.take(&apps, "/main"), Some(AppCommand::Server(AppAction::Rename { name, previous, .. })) if name.as_ref() == "renamed" && previous.as_ref() == "fixture"));
    apps.source = "snapshot".into();
    let ui = doc::frames(2, &mut |ui| {
        pane.draw(ui, &apps, true);
    });
    assert!(testing::find(&ui, Role::Label, "Read-only").is_some());
    assert!(testing::find(&ui, Role::Button, "Off").is_none());
    assert!(testing::find(&ui, Role::Button, "Remove app").is_none());
}

#[test]
fn project_apps_reports_failure_and_retries_the_same_log_run() {
    use app_core::readers::project::apps::App;
    use pxui::{Role, doc, testing};
    let apps = Apps { apps: vec![App {
        name: "preview".into(),
        instance: Some(Instance { state: "failed".into(), error_code: Some("prepare_exit".into()), exit_code: Some(9), run_id: Some("run-1".into()), ..Default::default() }),
        ..Default::default()
    }], ..Default::default() };
    let mut pane = AppPane::default();
    let ui = doc::frames(2, &mut |ui| { pane.draw(ui, &apps, true); });
    assert!(testing::find(&ui, Role::Label, "Prepare failed").is_some());
    assert!(testing::find(&ui, Role::Label, "Exit 9").is_some());
    pane.intent = Some(Intent::Logs(0, None));
    assert!(matches!(pane.take(&apps, "/main"), Some(AppCommand::Server(AppAction::Logs { run_id: Some(id), .. })) if id.as_ref() == "run-1"));
    pane.reply(AppReply::Logs { name: "preview".into(), run_id: Some("run-1".into()), lines: vec!["initial output".into()], truncated: false });
    let logs = pane.logs.as_mut().unwrap();
    assert_eq!(logs.lines[0].as_ref(), "initial output");
    logs.next = Some(Instant::now());
    assert!(matches!(pane.take(&apps, "/main"), Some(AppCommand::Server(AppAction::Logs { directory, run_id: Some(id), .. })) if id.as_ref() == "run-1" && directory.as_ref() == "/main"));
    pane.failed(ErrorKind::Status(500));
    let ui = doc::frames(2, &mut |ui| { pane.draw(ui, &apps, true); });
    assert!(testing::find(&ui, Role::Button, "Retry").is_some());
    pane.failed(ErrorKind::NeedsUpdate);
    let ui = doc::frames(2, &mut |ui| { pane.draw(ui, &apps, true); });
    assert!(testing::find(&ui, Role::Label, "Needs update").is_some());
    assert!(testing::find(&ui, Role::Button, "Retry").is_none());
    assert_eq!(pane.logs.as_ref().unwrap().lines[0].as_ref(), "initial output");
    assert!(pane.take(&apps, "/main").is_none());
}
