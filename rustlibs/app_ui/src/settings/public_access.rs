//! The Public access row and its setup: the web's `features/settings/public-access.tsx`.
use app_core::text::Text;
use super::*;
use app_core::readers::{
    system_actions::{PublicChange, PublicReport, PublicResult},
};
use pxui::ui::{Align, Size};

#[derive(Clone, PartialEq, Eq)]
pub enum PublicAction {
    Check(Box<str>),
    Enable {
        requested: Box<str>,
        origin: Box<str>,
    },
    Disable,
}

impl PublicAction {
    pub fn change(&self) -> PublicChange<'_> {
        match self {
            Self::Check(address) => PublicChange::Check(address),
            Self::Enable { origin, .. } => PublicChange::Enable(origin),
            Self::Disable => PublicChange::Disable,
        }
    }

    fn applies_to(&self, candidate: &str) -> bool {
        match self {
            Self::Check(address)
            | Self::Enable {
                requested: address, ..
            } => address.as_ref() == candidate,
            Self::Disable => true,
        }
    }
}

#[derive(Default)]
pub(super) struct PublicForm {
    open: bool,
    address: String,
    checked: Option<(Box<str>, Box<str>)>,
    pending: Option<PublicAction>,
    last: Option<(PublicAction, Result<PublicReport, Error>)>,
}

impl PublicForm {
    pub(super) fn begin(&mut self, action: PublicAction) {
        if matches!(action, PublicAction::Check(_)) {
            self.checked = None;
        }
        self.pending = Some(action);
        self.last = None;
    }

    pub(super) fn finish(
        &mut self,
        action: PublicAction,
        report: Result<PublicReport, Error>,
    ) -> Option<PublicAccess> {
        if self.pending.as_ref() != Some(&action) {
            return None;
        }
        self.pending = None;
        if let Ok(report) = &report {
            if let (PublicAction::Check(requested), Some(PublicResult::Verified(origin))) =
                (&action, &report.result)
            {
                self.checked = Some((requested.clone(), origin.clone()));
            }
        }
        match report {
            Ok(PublicReport {
                result: Some(PublicResult::Changed(public)),
                ..
            }) => {
                self.checked = None;
                Some(public)
            }
            report => {
                self.last = Some((action, report));
                None
            }
        }
    }

    pub(super) fn draw(&mut self, ui: &mut Ui, ledger: Ledger, public: &PublicAccess, can_manage: bool, open: &mut Open, action: &mut Option<Action>) {
        let locked = public.pinned || !can_manage;
        let on = public.enabled && !matches!(self.pending, Some(PublicAction::Disable));
        let host = self.address.trim().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/');
        let candidate = match &public.candidate { Some(candidate) => Text::from(&**candidate), None if public.catch_all && !host.is_empty() => text!("https://{host}"), None => Text::default() };
        let checked = self.checked.clone().filter(|(requested, _)| **requested == *candidate);
        let note: &dyn fmt::Display = if public.pinned { &"AGENTPACK_PUBLIC_URL manages this setting." }
            else if !can_manage { &"Only the gateway owner can change public access." }
            else if let Some(origin) = public.origin.as_ref().filter(|_| public.enabled) { origin }
            else if let Some((_, origin)) = &checked { &format!("{} passed its checks", origin.trim_start_matches("https://")) }
            else if public.candidate.is_some() { &"A proxy forwards here: check the address" }
            else { &"Only this machine and your tailnet can reach it" };
        ledger.lead(ui, "Public access", Some(note), false, if locked { First::Text } else { First::Switch }, |ui| {
            // Turning on needs a checked address first, so Off opens the setup instead of switching.
            if ledger::toggle(ui, ledger, "public", "Public access", on, !locked) && self.pending.is_none() {
                if public.enabled { *action = Some(Action::Public(PublicAction::Disable)); } else { self.open = !self.open; }
            }
        });
        let checking = matches!(self.pending, Some(PublicAction::Check(_) | PublicAction::Enable { .. }));
        let last = self.last.as_ref().filter(|(attempt, _)| self.pending.is_none() && attempt.applies_to(&candidate));
        let failure = last.and_then(|(attempt, report)| match report {
            Ok(report) => report.result.is_none().then_some(("Couldn't verify public access.", report.trace.as_deref())),
            Err(error) if error.kind == ErrorKind::InvalidResponse && matches!(attempt, PublicAction::Check(_)) => Some(("Enter a host name or HTTPS origin without a path.", error.trace.as_deref())),
            Err(error) => Some(("Couldn't change public access.", error.trace.as_deref())),
        });
        let setup = !public.enabled && !locked && (self.open || self.pending.is_some() || last.is_some());
        if !setup && failure.is_none() {
            if let Some(origin) = public.origin.as_ref().filter(|_| public.enabled) {
                ledger.inset(ui, |ui| {
                    let address = format!("{origin}/mcp");
                    ledger::form_line(ui, ledger, |ui| {
                        ui.label("MCP address", *BODY);
                        ui.label(&address, kit::KEYS.color(TEXT).grow().wrap());
                    }, |ui| {
                        let copied = open.just_copied(ui, "mcp-address");
                        if kit::word(ui, "copy-mcp", if copied { "Copied" } else { "Copy" }).clicked { open.copy(ui, "mcp-address", &address); }
                    });
                });
            }
            return;
        }
        ledger.inset(ui, |ui| { ui.column(Node::column().w(Size::Grow).gap(S[2]).pad_y(S[2]), |ui| {
            if setup && public.catch_all {
                ui.row(Node::row().w_px(256.0), |ui| {
                    if let Some(text) = kit::field(ui, "public-address", &self.address, &Field { name: "Public address", placeholder: "agentpack.example.com", ..Field::default() }).changed { self.address = text; }
                });
            }
            if setup && !candidate.is_empty() && checked.is_none() && kit::button(ui, "check-public", "Check address", Level::Edge).clicked && !checking {
                *action = Some(Action::Public(PublicAction::Check(candidate.as_str().into())));
            }
            if let Some((requested, origin)) = checked.as_ref().filter(|_| setup) {
                ledger::note(ui, format_args!("Enable access to make the sign-in page and MCP endpoint at {} reachable from the internet. Gateway data and MCP operations still require sign-in.", origin.trim_start_matches("https://")));
                if kit::button(ui, "enable-public", "Enable access", Level::Primary).clicked && !checking { *action = Some(Action::Public(PublicAction::Enable { requested: requested.clone(), origin: origin.clone() })); }
            }
            if checking { ui.row(FIT.gap(S[2]).align(Align::Center), |ui| { kit::working_line(ui); ui.label("Checking HTTPS", *META); }); }
            let checks = last.and_then(|(_, report)| report.as_ref().ok()).map_or(&[][..], |report| &report.checks);
            if !checks.is_empty() {
                ui.column(Node::column().gap(S[1]), |ui| for (id, title) in [("reachable", "Reachable"), ("sign_in", "Sign-in required"), ("cookies", "Secure cookies"), ("mcp", "MCP sign-in works")] {
                    let Some(check) = checks.iter().find(|check| check.check.as_ref() == id) else { continue };
                    ui.row(FIT.gap(S[2]).align(Align::Center), |ui| {
                        ledger::mark(ui, check.ok);
                        ui.label(title, META.color(TEXT));
                        ui.label(&check.detail, *META);
                    });
                });
            }
            if setup && !checking && checks.is_empty() && checked.is_none() {
                ui.row(Node::row().w(Size::Grow).max_w(if phone() { 417.0 } else { 357.0 }), |ui| ledger::note(ui, format_args!("{}",
                    if public.candidate.is_some() { "Check the detected address before opening the sign-in page and MCP endpoint to the internet." }
                    else if public.catch_all { "Your proxy forwards any host name, so the address isn't suggested. Type your own; it is checked before anything opens." }
                    else { "Put an HTTPS proxy or Tailscale Funnel in front of this gateway and open its address once; it appears here." })));
            }
            if let (Some((text, trace)), Some((attempt, _))) = (failure, last) {
                ui.row(FIT.gap(S[2]).align(Align::Center), |ui| {
                    ui.label_fmt(format_args!("{text} {}", trace.unwrap_or("")), META.color(DANGER).wrap());
                    if ledger::small(ui, "retry-public", "Retry", Level::Edge, false).clicked { *action = Some(Action::Public(attempt.clone())); }
                });
            }
        }); });
    }
}
