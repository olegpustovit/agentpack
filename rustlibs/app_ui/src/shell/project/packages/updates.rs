use super::*;
use app_core::client::ErrorKind;
use app_core::readers::project::packages::{Edit, Latest, Pin, State};
use std::time::Instant;

#[derive(Default)]
pub(in crate::shell::project) struct Updates {
    latest: Vec<Latest>,
    checked: Option<Instant>,
    checking: bool,
    refresh: Option<bool>,
    failed: bool,
    unsupported: bool,
    pending: Vec<Pin>,
    sent: usize,
    focus_summary: bool,
    errors: Vec<(Box<str>, Refused)>,
}

impl Updates {
    pub fn check(&mut self, refresh: bool) {
        if !self.checking && !self.unsupported {
            self.refresh = Some(refresh);
        }
    }

    pub fn recheck(&mut self, spec: &str) {
        if !self.unsupported {
            self.latest.retain(|p| !module_of(&p.module).eq_ignore_ascii_case(module_of(spec)));
            // A check already in flight predates the install.
            self.refresh.get_or_insert(false);
        }
    }

    pub fn take(&mut self) -> Option<PackageAction> {
        if self.sent != 0 || self.checking {
            return None;
        }
        if !self.pending.is_empty() {
            self.sent = self.pending.len();
            return Some(PackageAction::Update(self.pending.clone()));
        }
        let refresh = self.refresh.take()?;
        self.checking = true;
        Some(PackageAction::Latest(refresh))
    }

    pub fn receive(&mut self, result: Result<Vec<Latest>, Error>) {
        self.checking = false;
        match result {
            Ok(mut latest) => {
                self.failed = latest.iter().any(|p| p.state == State::Unknown);
                if self.failed {
                    for p in latest.iter_mut().filter(|p| p.state == State::Unknown) {
                        if let Some(old) = self.latest(&p.module) {
                            p.state = old.state;
                            p.pin.clone_from(&old.pin);
                        }
                    }
                } else {
                    self.checked = Some(Instant::now());
                }
                self.latest = latest;
                self.errors
                    .retain(|(module, _)| self.latest.iter().any(|p| p.module.eq_ignore_ascii_case(module) && p.state == State::Behind));
            }
            Err(e) if matches!(e.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(404)) => {
                self.unsupported = true;
                self.refresh = None;
                self.latest.clear();
                self.errors.clear();
            }
            Err(_) => self.failed = true,
        }
    }

    pub fn current(&mut self, pack: &Package) {
        if self.unsupported || !pack.module.starts_with("github.com/") || pack.commit.is_empty() {
            return;
        }
        self.latest.retain(|p| !p.module.eq_ignore_ascii_case(&pack.module));
        self.latest.push(Latest { module: pack.module.clone(), state: State::Current, pin: pack.commit.clone() });
    }

    pub fn finish(&mut self, result: Result<Edit, Refused>, row: &mut Option<Project>) {
        let sent = std::mem::take(&mut self.sent);
        match result {
            Ok(edit) => {
                self.pending.drain(..sent);
                if edit.project.is_some() {
                    *row = edit.project;
                }
                for updated in edit.updated {
                    if let Some(pack) = row
                        .iter_mut()
                        .flat_map(|r| r.packages.iter_mut().flatten())
                        .find(|p| p.module.eq_ignore_ascii_case(&updated.module))
                    {
                        pack.commit = updated.commit;
                        self.current(pack);
                    }
                }
                if self.failed {
                    self.check(true);
                }
            }
            Err(error) => self.errors.extend(self.pending.drain(..sent).map(|pin| (pin.module, error.clone()))),
        }
    }

    pub fn latest(&self, module: &str) -> Option<&Latest> {
        self.latest.iter().find(|p| p.module.eq_ignore_ascii_case(module))
    }

    pub fn error(&self, module: &str) -> Option<&Refused> {
        self.errors.iter().find(|(m, _)| m.eq_ignore_ascii_case(module)).map(|(_, e)| e)
    }

    pub fn pin(&self, pack: &Package) -> Option<&str> {
        let p = self.latest(&pack.module)?;
        (p.state == State::Behind && p.pin.len() == 40 && p.pin.bytes().all(|b| b.is_ascii_hexdigit()) && pack.commit != p.pin)
            .then_some(&p.pin)
    }

    pub fn busy(&self, module: &str) -> bool {
        self.pending.iter().any(|p| p.module.eq_ignore_ascii_case(module))
    }

    pub fn start<'a>(&mut self, packs: impl Iterator<Item = &'a Package>) {
        for p in packs {
            if self.busy(&p.module) {
                continue;
            }
            if let Some(pin) = self.pin(p) {
                self.pending.push(Pin { module: p.module.clone(), pin: pin.into() });
            }
        }
        self.errors.retain(|(m, _)| !self.pending.iter().any(|p| p.module.eq_ignore_ascii_case(m)));
    }

    pub fn updating(&self) -> bool {
        self.sent != 0
    }

    pub fn unchecked(&self) -> bool {
        self.failed && self.checked.is_none() && self.latest.is_empty()
    }

    pub fn supported(&self) -> bool {
        !self.unsupported
    }

    pub fn summary(&mut self, ui: &mut Ui, row: &Project, installing: bool, enabled: bool) {
        if self.unsupported {
            ui.row(Node::row().h_px(*CTL), |_| {});
            return;
        }
        let packs = row.packages.iter().flatten().filter(|p| p.direct);
        let behind = packs.clone().filter(|p| self.pin(p).is_some() && !self.busy(&p.module));
        let n = behind.clone().count();
        let bad = behind.filter(|p| self.error(&p.module).is_some()).count();
        let busy = self.pending.len();
        let mut label = text!("");
        let mut all = false;
        let mut check = None;
        if packs.clone().next().is_none() {
            label.push_str(if installing || row.mcp.iter().flatten().any(|s| &*s.source != "global") {
                "Nothing to update"
            } else {
                "No packages yet"
            });
        } else if busy > 0 {
            label = text!("Updating {busy} package{}", if busy == 1 { "" } else { "s" });
            if n > 0 {
                add_meta(&mut label, &text!("{n} update{} left", if n == 1 { "" } else { "s" }));
            }
        } else if self.checking || self.refresh.is_some() {
            label.push_str("Checking for updates");
        } else {
            if n > 0 {
                label = text!("{n} update{}", if n == 1 { "" } else { "s" });
                if bad == n {
                    label.push_str(" failed");
                } else if bad > 0 {
                    label.push_str(&text!(", {bad} failed"));
                }
                all = n > 1;
            }
            if self.failed {
                if n > 0 {
                    label.push_str(" · ");
                }
                label.push_str("Couldn’t check for updates");
                check = Some("Try again");
            } else if n == 0 {
                check = Some("Check again");
            }
            if let Some(checked) = self.checked.filter(|_| self.failed || n == 0) {
                let elapsed = checked.elapsed().as_secs();
                ui.repaint_after((60 - elapsed % 60) as f64);
                let m = elapsed / 60;
                label.push_str(if self.failed { " · last checked " } else { "Checked " });
                if m == 0 {
                    label.push_str("just now");
                } else {
                    label.push_str(&text!("{m} min ago"));
                }
            }
        }
        ui.row(Node::row().h_px(*CTL).align(Align::Center).gap(12.), |ui| {
            let focus = self.focus_summary || ui.box_of_key("summary").is_some_and(|h| ui.focused(&h));
            let summary = ui.node(
                "summary",
                kit::FIT.shrink(1.).role(pxui::Role::Label).flags(if focus { pxui::Flags::FOCUSABLE } else { pxui::Flags::NONE }),
            );
            ui.a11y_name(&summary, &label);
            ui.within(&summary, &mut |ui| {
                let style = kit::SMALL.color(kit::TEXT2).role(pxui::Role::Unknown);
                ui.label(&label, if kit::phone() && self.failed { style.wrap().line_height(20.) } else { style.ellipsis() });
            });
            if std::mem::take(&mut self.focus_summary) {
                ui.focus_box(&summary);
            }
            if enabled && all && entry::word(ui, "all", if bad == n { "Retry all" } else { "Update all" }, "").clicked {
                self.focus_summary = true;
                self.start(packs.clone());
            }
            if let Some(word) = check {
                if entry::word(ui, "check", word, "").clicked {
                    self.focus_summary = true;
                    self.check(true);
                }
            }
        });
    }
}

#[test]
fn a_visible_age_wakes_at_the_next_minute_of_the_check() {
    let mut updates = Updates { checked: Some(Instant::now() - std::time::Duration::from_secs(142)), ..Default::default() };
    let row = Project { packages: Some(vec![Package { direct: true, ..Default::default() }]), ..Default::default() };
    let mut ui = Ui::new(&crate::Theme::ui_desc()).unwrap();
    ui.set_a11y(true);
    ui.frame(&pxui::FrameIn::new(900., 500.).time(5.), &mut |ui| updates.summary(ui, &row, false, true)).unwrap();
    assert!(pxui::testing::find(&ui, pxui::Role::Label, "Checked 2 min ago").is_some());
    assert_eq!(ui.repaint_at(), Some(5. + 38.));
}
