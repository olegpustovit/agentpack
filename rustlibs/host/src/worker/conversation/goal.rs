use super::*;
use controls::fields;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Support {
    pub reports: bool,
    rpc: bool,
    command: bool,
    pause: bool,
    pub initial: Option<Value>,
}
impl Support {
    pub fn from_init(init: &Value) -> Self {
        let goal = &init["_meta"]["jetbrains"]["air"]["goal"];
        let reports = goal["version"] == 1 && goal["controlMethod"] == "_session/goal";
        let rpc = reports
            && goal["actions"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v == "pause"));
        Self {
            reports,
            rpc,
            ..Self::default()
        }
    }
    pub fn commands(&mut self, update: &Value) {
        let cmd = update["availableCommands"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| field(c, "name").trim_start_matches('/') == "goal");
        self.command = cmd.is_some();
        self.pause = cmd.is_some_and(|c| field(&c["input"], "hint").contains("pause"));
    }
}

/// The goal the last clear took, and whether that clear was dropped before the agent read it. Follows the log, so a restart keeps it.
#[derive(Default)]
pub(super) struct Clears {
    last: Value,
    pub was: Value,
    queued: Value,
    lost: bool,
}
impl Clears {
    pub fn apply(&mut self, e: &Value) {
        let p = &e["payload"];
        match field(e, "kind") {
            "goal_update" => {
                let last = std::mem::take(&mut self.last);
                *self = if p["state"] == "cleared" {
                    Self { was: last, ..Self::default() }
                } else {
                    Self { last: p.clone(), ..Self::default() }
                };
            }
            "queued_prompt" if p["goal"] == true && p["text"]["text"] == "/goal clear" => {
                self.queued = p["queueId"].clone();
            }
            "dequeued_prompt" if !self.queued.is_null() && p["queueId"] == self.queued => {
                self.lost = p["reason"] == "removed";
            }
            // The agent's own word on its goal settles it.
            "session_info_update" if p["_meta"]["jetbrains"]["air"].get("goal").is_some() => {
                self.lost = false;
            }
            _ => {}
        }
    }
    fn restores(&self) -> bool {
        self.lost && !self.was.is_null()
    }
}

fn transition(goal: &mut Value, state: &str, reason: &str, time: i64) {
    if state == "active" && goal["state"] != "active" {
        goal["resumed_at"] = json!(time);
    }
    if state != "active" && goal["state"] == "active" {
        goal["active_ms"] = json!(elapsed(goal, time));
        goal.as_object_mut().unwrap().remove("resumed_at");
    }
    goal["state"] = json!(state);
    goal["updated_at"] = json!(time);
    if !reason.is_empty() {
        goal["last_reason"] = json!(reason);
    }
}
fn elapsed(g: &Value, time: i64) -> i64 {
    g["active_ms"].as_i64().unwrap_or_default().saturating_add(
        time.saturating_sub(g["resumed_at"].as_i64().unwrap_or(time))
            .max(0),
    )
}
fn native_command(g: &Value) -> String {
    let mut command = format!("/goal {}", field(g, "objective"));
    let checks = field(g, "checks");
    if !checks.is_empty() {
        command.push_str(&format!(". Done when: {checks}. If the user explicitly stops the work or puts it on hold, the goal is deferred: let the agent stop. Require no evidence beyond this literal condition."));
    }
    command
}
fn verdict(text: &str) -> (&str, &str) {
    for line in text.lines().rev() {
        let line = line.trim_matches([' ', '\t', '\r', '*', '\x60', '_', '>']);
        if !line
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("GOAL:"))
        {
            continue;
        }
        let rest = line[5..].trim();
        let (word, reason) = rest.split_once(' ').unwrap_or((rest, ""));
        let word = word.trim_matches(['*', '\x60', '_', '.', ':']);
        for choice in ["met", "blocked", "continue"] {
            if choice.eq_ignore_ascii_case(word) {
                return (choice, reason.trim_matches([' ', '*', '\x60', '_']));
            }
        }
    }
    ("", "")
}
fn limit(g: &Value, used: i64, cost: f64, time: i64) -> Option<&'static str> {
    let limits = &g["limits"];
    if limits["turns"]
        .as_i64()
        .is_some_and(|n| n > 0 && g["turns"].as_i64().unwrap_or_default() >= n)
    {
        Some("turn limit reached")
    } else if limits["minutes"]
        .as_f64()
        .is_some_and(|n| n > 0. && elapsed(g, time) as f64 >= n * 60000.)
    {
        Some("time limit reached")
    } else if limits["tokens"]
        .as_i64()
        .is_some_and(|n| n > 0 && used >= n)
    {
        Some("token limit reached")
    } else if limits["cost_usd"]
        .as_f64()
        .is_some_and(|n| n > 0. && cost >= n)
    {
        Some("cost limit reached")
    } else {
        None
    }
}
fn repeated(a: &str, b: &str) -> bool {
    let words = |s: &str| {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
    };
    let (a, b) = (words(a), words(b));
    !a.is_empty() && a.intersection(&b).count() * 5 >= a.union(&b).count() * 4
}
impl Chat<'_> {
    pub(super) fn goal_rpc(&self) -> bool {
        self.agent.as_ref().is_some_and(|a| a.goals.rpc)
            && self.log.goal["engine"] == "native"
            && self.log.goal["state"] == "active"
    }
    pub(super) fn goal(&mut self, method: &str, p: &Value) -> Api<()> {
        fields(p, &["action", "objective", "checks", "limits"])?;
        let action = field(p, "action");
        if method == "POST" && p.get("action").is_some()
            || ["objective", "checks", "action"]
                .iter()
                .any(|k| !p[*k].is_null() && !p[*k].is_string())
        {
            return Err(BAD);
        }
        if !matches!(action, "" | "pause" | "resume") {
            return Err((400, "action must be pause or resume"));
        }
        let objective = field(p, "objective").trim();
        if (method == "POST" || !p["objective"].is_null()) && objective.is_empty() {
            return Err((400, "objective is required"));
        }
        if !p["limits"].is_null() {
            fields(&p["limits"], &["turns", "minutes", "cost_usd", "tokens"])?;
            if p["limits"].as_object().unwrap().iter().any(|(k, v)| {
                !v.is_number() || matches!(k.as_str(), "tokens" | "turns") && !v.is_i64()
            }) {
                return Err(BAD);
            }
        }
        let time = now() / 1_000_000;
        let native = self
            .agent
            .as_ref()
            .is_some_and(|a| a.goals.reports || a.goals.command);
        let mut g = if method == "POST" {
            self.goal_held = false;
            self.goal_idle = 0;
            self.goal_blocked = 0;
            self.cancelled = false;
            json!({"engine":if native{"native"}else{"gateway"},"state":"active","started_at":time,"resumed_at":time,"active_ms":0,"turns":0})
        } else {
            self.log.goal.clone()
        };
        if g.is_null() {
            return Err((404, "no goal is set"));
        }
        let can_pause = self
            .agent
            .as_ref()
            .is_some_and(|a| a.goals.pause || a.goals.rpc);
        let mut command = String::new();
        match (method, action) {
            ("DELETE", _) => {
                transition(&mut g, "cleared", "", time);
                command = "/goal clear".into();
            }
            (_, "pause") => {
                if g["state"] != "active" {
                    return Ok(());
                }
                return self.pause_goal("paused by the user").map_err(|_| FAILED);
            }
            (_, "resume") => {
                if g["state"] == "active" {
                    return Ok(());
                }
                transition(&mut g, "active", "", time);
                g.as_object_mut().unwrap().remove("last_reason");
                self.cancelled = false;
                self.goal_idle = 0;
                self.goal_blocked = 0;
                self.goal_held = false;
                command = if can_pause {
                    "/goal resume".into()
                } else {
                    native_command(&g)
                };
            }
            _ => {
                if !objective.is_empty() {
                    g["objective"] = json!(objective);
                }
                if !p["checks"].is_null() {
                    let checks = field(p, "checks").trim();
                    if checks.is_empty() {
                        g.as_object_mut().unwrap().remove("checks");
                    } else {
                        g["checks"] = json!(checks);
                    }
                }
                if !p["limits"].is_null() {
                    g["limits"] = p["limits"].clone();
                }
                g["updated_at"] = json!(time);
                if method == "POST"
                    || g["objective"] != self.log.goal["objective"]
                    || g["checks"] != self.log.goal["checks"]
                {
                    command = native_command(&g);
                    self.goal_held = false;
                }
            }
        }
        let send = g["engine"] == "native" && !command.is_empty();
        self.publish_goal(g).map_err(|_| FAILED)?;
        if send {
            self.goal_command(&command).map_err(|_| FAILED)?;
        }
        Ok(())
    }
    fn publish_goal(&mut self, g: Value) -> Result<()> {
        if g != self.log.goal {
            self.log.append("goal_update", g)?;
        }
        Ok(())
    }
    /// The clear never reached the agent, so it still pursues the goal.
    pub(super) fn restore_goal(&mut self) -> Result<()> {
        if self.log.goal.is_null() && self.log.clears.restores() {
            self.log.append("goal_update", self.log.clears.was.clone())?;
        }
        Ok(())
    }
    // Steered: a native goal keeps its turn from ending, so a queued command could wait forever.
    fn goal_command(&mut self, cmd: &str) -> Result<()> {
        let mut item = json!({"text":{"text":cmd},"goal":true,"queueId":token()?});
        if !self.log.fold.state.needs_you
            && self.agent.as_ref().is_some_and(|a| a.steering)
        {
            item["steer"] = json!(true);
        }
        self.log.append("queued_prompt", item.clone())?;
        if item["steer"] == true {
            self.inject(item)?;
        }
        Ok(())
    }
    pub(super) fn pause_goal(&mut self, reason: &str) -> Result<()> {
        let mut g = self.log.goal.clone();
        if g["state"] != "active" {
            return Ok(());
        }
        let native = g["engine"] == "native";
        transition(&mut g, "paused", reason, now() / 1_000_000);
        self.goal_held = true;
        self.publish_goal(g)?;
        if native && reason != "chat stopped" {
            self.pause_native()?;
        }
        Ok(())
    }
    fn pause_native(&mut self) -> Result<()> {
        let pause = self
            .agent
            .as_ref()
            .is_some_and(|a| a.goals.pause || a.goals.rpc);
        self.goal_command(if pause { "/goal pause" } else { "/goal clear" })
    }
    pub(super) fn person_prompt(&mut self) -> Result<()> {
        if self.log.goal["state"] == "met" {
            let mut g = self.log.goal.clone();
            transition(&mut g, "cleared", "", now() / 1_000_000);
            self.publish_goal(g)?;
        } else if self.log.goal["engine"] == "native"
            && self
                .agent
                .as_ref()
                .is_some_and(|a| !a.goals.reports && !(a.goals.pause && a.steering))
        {
            self.pause_goal("paused because you sent a message")?;
        }
        Ok(())
    }
    pub(super) fn native_goal(&mut self, snapshot: &Value) -> Result<()> {
        let Some(agent) = self.agent.as_ref() else {
            return Ok(());
        };
        let reports = agent.goals.reports;
        let time = now() / 1_000_000;
        let mut g = self.log.goal.clone();
        let held = matches!(field(&g, "state"), "blocked" | "paused")
            && (!reports || self.goal_held && !(agent.goals.rpc || agent.goals.pause));
        if snapshot.is_null() {
            if !g.is_null() && !held && (!reports || g["engine"] == "native") {
                transition(&mut g, "cleared", "", time);
                self.publish_goal(g)?;
            }
            return Ok(());
        }
        let mut state = match field(snapshot, "status") {
            "active" if held => return Ok(()),
            "complete" => "met",
            s @ ("active" | "paused" | "blocked" | "limited") => s,
            _ => return Ok(()),
        };
        let objective = field(snapshot, "objective");
        if state == "met"
            && g.is_null()
            && !self.log.clears.was.is_null()
            && (objective.is_empty() || objective.starts_with(field(&self.log.clears.was, "objective")))
        {
            return Ok(());
        }
        if g.is_null() || reports && g["engine"] != "native" {
            let mut start = snapshot["createdAt"].as_f64().unwrap_or_default() as i64;
            if start <= 0 {
                start = time;
            } else if start < 1_000_000_000_000 {
                start *= 1000;
            }
            g = json!({"engine":"native","state":"paused","objective":"","started_at":start,"active_ms":0,"turns":0});
            self.goal_held = false;
        }
        if !objective.is_empty()
            && (field(&g, "objective").is_empty() || !objective.starts_with(field(&g, "objective")))
        {
            g["objective"] = json!(objective);
        }
        let turns = g["turns"].as_i64().unwrap_or_default();
        let iterations = snapshot["iterations"].as_i64().unwrap_or_default();
        let mut reason = field(snapshot, "lastReason");
        let mut pause = false;
        if !reports
            && g["state"] == "active"
            && state == "active"
            && iterations > turns
            && !reason.is_empty()
        {
            self.goal_idle = if self.used_tools {
                0
            } else if repeated(field(&g, "last_reason"), reason) {
                self.goal_idle + 1
            } else {
                1
            };
            self.used_tools = false;
            if self.goal_idle >= 3 {
                state = "blocked";
                reason = "the goal check kept repeating itself";
                pause = true;
            }
        }
        g["turns"] = json!(iterations.max(turns));
        if g["state"] != state {
            self.goal_held = false;
        }
        if reports && reason.is_empty() {
            g.as_object_mut().unwrap().remove("last_reason");
        }
        transition(&mut g, state, reason, time);
        self.publish_goal(g)?;
        if pause {
            self.pause_native()?;
        }
        Ok(())
    }
    pub(super) fn finish_goal(&mut self, stop: &str) -> Result<()> {
        let mut g = self.log.goal.clone();
        if g["state"] != "active" {
            return Ok(());
        }
        let time = now() / 1_000_000;
        if self.sign_in_lost {
            transition(&mut g, "blocked", "sign-in required", time);
            self.goal_held = true;
            return self.publish_goal(g);
        }
        if g["engine"] == "native" {
            if self.agent.as_ref().is_some_and(|a| a.goals.reports) {
                return Ok(());
            }
            if !matches!(stop, "error" | "failed" | "cancelled") {
                transition(&mut g, "met", "the agent finished", time);
            }
            return self.publish_goal(g);
        }
        g["turns"] = json!(g["turns"].as_i64().unwrap_or_default().saturating_add(1));
        g["updated_at"] = json!(time);
        let (word, mut reason) = verdict(&self.last);
        if matches!(stop, "failed" | "error") {
            transition(&mut g, "blocked", "the agent turn failed", time);
        } else if word == "met" {
            transition(&mut g, "met", reason, time);
        } else {
            self.goal_idle = if self.used_tools {
                0
            } else {
                self.goal_idle + 1
            };
            if word == "blocked" {
                self.goal_blocked += 1;
                if reason.is_empty() {
                    reason = "the agent is blocked";
                }
                g["last_reason"] = json!(reason);
            } else {
                self.goal_blocked = 0;
            }
            if self.goal_blocked >= 3 {
                transition(&mut g, "blocked", reason, time);
            } else if self.goal_idle >= 3 {
                transition(&mut g, "blocked", "no progress", time);
            } else if let Some(reason) = limit(&g, self.goal_used, self.goal_cost, time) {
                transition(&mut g, "limited", reason, time);
            }
        }
        self.publish_goal(g)
    }
}
#[test]
fn a_clear_dropped_before_the_agent_read_it_gives_the_goal_back() {
    let goal = json!({"kind":"goal_update","payload":{"state":"active","objective":"Ship it"}});
    let cleared = json!({"kind":"goal_update","payload":{"state":"cleared","objective":"Ship it"}});
    let queued = json!({"kind":"queued_prompt","payload":{"goal":true,"queueId":"q","text":{"text":"/goal clear"}}});
    let removed = |id: &str| json!({"kind":"dequeued_prompt","payload":{"queueId":id,"reason":"removed"}});
    let read = json!({"kind":"prompt","payload":{"goal":true,"queueId":"q"}});
    let gone = json!({"kind":"session_info_update","payload":{"_meta":{"jetbrains":{"air":{"goal":null}}}}});
    let after = |events: &[&Value]| {
        let mut clears = Clears::default();
        events.iter().for_each(|e| clears.apply(e));
        clears.restores().then(|| clears.was["objective"].clone())
    };
    let lost = removed("q");
    assert_eq!(after(&[&goal, &cleared, &queued, &lost]), Some(json!("Ship it")));
    assert_eq!(after(&[&goal, &cleared, &queued, &removed("other")]), None);
    assert_eq!(after(&[&goal, &cleared, &queued, &read]), None);
    assert_eq!(after(&[&goal, &cleared, &queued, &lost, &gone]), None);
    assert_eq!(after(&[&goal, &cleared, &queued, &lost, &goal]), None, "restored once");
    assert_eq!(after(&[&goal, &queued, &lost]), None, "a pause sends the same words");
}
#[test]
fn goal_verdict_and_limits() {
    assert_eq!(
        verdict("GOAL: met\n**Goal: blocked** reason\nGoal: invalid"),
        ("blocked", "reason")
    );
    assert!(repeated(
        "Cannot proceed without user input.",
        "Cannot proceed without input"
    ));
    let mut goal = json!({"state":"active","resumed_at":1000,"limits":{"minutes":1,"tokens":42,"cost_usd":0.7}});
    transition(&mut goal, "paused", "", 31000);
    transition(&mut goal, "active", "", 70000);
    assert_eq!(limit(&goal, 0, 0., 99999), None);
    assert_eq!(limit(&goal, 0, 0., 100000), Some("time limit reached"));
    assert_eq!(limit(&goal, 42, 0., 70000), Some("token limit reached"));
    assert_eq!(limit(&goal, 0, 0.7, 70000), Some("cost limit reached"));
}
