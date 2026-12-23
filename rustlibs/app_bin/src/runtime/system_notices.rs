use app_core::events::Update;
use app_core::notify::SystemKind;
use app_core::readers::limits::Limit;
use app_core::store::Store;

pub(super) struct SystemNotice {
    pub kind: SystemKind,
    pub tag: Box<str>,
    pub title: Box<str>,
    pub body: Box<str>,
}

#[derive(Default)]
pub(super) struct SystemNotices {
    limits: Vec<(Box<str>, f64)>,
    seen_nodes: bool,
}

impl SystemNotices {
    pub(super) fn observe(
        &mut self,
        update: &Update,
        before: &Store,
        now_ms: u64,
        mut publish: impl FnMut(SystemNotice),
    ) {
        match update {
            Update::Limits(Ok(limits)) => {
                let mut next = Vec::new();
                for (provider, left) in remaining(limits, now_ms) {
                    if left <= 20.0
                        && self
                            .limits
                            .iter()
                            .any(|(name, prior)| name.as_ref() == provider && *prior > 20.0)
                    {
                        publish(SystemNotice {
                            kind: SystemKind::Limit,
                            tag: format!("limit:{provider}").into(),
                            title: format!(
                                "{} limit is low",
                                crate::system_data::harness_name(provider)
                            )
                            .into(),
                            body: format!("{}% left", left.round()).into(),
                        });
                    }
                    next.push((provider.into(), left));
                }
                self.limits = next;
            }
            Update::Nodes(Ok(nodes)) => {
                if !std::mem::replace(&mut self.seen_nodes, true) {
                    return;
                }
                // Every machine gone at once is this one losing its network, even before the gateway has said so.
                let online = |nodes: &[app_core::store::Gateway]| nodes.iter().filter(|node| node.id.as_ref() != "local" && node.online).count();
                if before.offline() || online(nodes) == 0 && online(&before.gateways) > 1 {
                    return;
                }
                for node in nodes
                    .iter()
                    .filter(|node| node.id.as_ref() != "local" && !node.online)
                {
                    if before
                        .gateways
                        .iter()
                        .any(|entry| entry.id == node.id && entry.online)
                    {
                        let name = if node.name.is_empty() {
                            &node.id
                        } else {
                            &node.name
                        };
                        publish(SystemNotice {
                            kind: SystemKind::Offline,
                            tag: format!("offline:{}", node.id).into(),
                            title: format!("{name} went offline").into(),
                            body: "Its sessions stay listed; live controls wait until it is back."
                                .into(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
}

fn remaining(rows: &[Limit], now_ms: u64) -> impl Iterator<Item = (&str, f64)> {
    use app_core::time::utc_time_ms;
    let mut selected: Vec<(&str, u64, Option<f64>)> = Vec::new();
    for row in rows.iter().filter(|row| row.state.as_ref() == "available") {
        let mut active = row
            .windows
            .iter()
            .flatten()
            .filter(|window| {
                window
                    .reset_at
                    .as_deref()
                    .and_then(utc_time_ms)
                    .is_none_or(|reset| reset > now_ms)
            })
            .peekable();
        if active.peek().is_none() {
            continue;
        }
        let left = active
            .filter_map(|window| {
                window
                    .remaining_percent
                    .or_else(|| window.used_percent.map(|used| 100.0 - used))
            })
            .filter(|left| left.is_finite())
            .min_by(f64::total_cmp)
            .map(|left| left.clamp(0.0, 100.0));
        let observed_at = utc_time_ms(&row.observed_at).unwrap_or_default();
        let provider = row.harness.as_ref();
        match selected.binary_search_by_key(&provider, |(name, _, _)| *name) {
            Ok(index) if observed_at > selected[index].1 => {
                selected[index] = (provider, observed_at, left)
            }
            Ok(_) => {}
            Err(index) => selected.insert(index, (provider, observed_at, left)),
        }
    }
    selected
        .into_iter()
        .filter_map(|(provider, _, left)| left.map(|left| (provider, left)))
}

#[test]
fn alerts_remember_baselines_and_only_report_new_crossings() {
    use app_core::readers::limits::Window;
    use app_core::store::Gateway;

    let rows = |left, online| {
        let limit = Limit {
            harness: "codex".into(),
            state: "available".into(),
            observed_at: "1970-01-01T00:00:02Z".into(),
            windows: Some(vec![
                Window {
                    remaining_percent: Some(0.0),
                    reset_at: Some("1970-01-01T00:00:01Z".into()),
                    ..Default::default()
                },
                Window {
                    used_percent: Some(100.0 - left),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        };
        let stale = Limit {
            harness: "codex".into(),
            state: "available".into(),
            observed_at: "1970-01-01T00:00:01Z".into(),
            windows: Some(vec![Window {
                remaining_percent: Some(1.0),
                ..Default::default()
            }]),
            ..Default::default()
        };
        (
            Update::Limits(Ok(vec![stale, limit])),
            Update::Nodes(Ok(vec![
                Gateway {
                    id: "local".into(),
                    online,
                    ..Default::default()
                },
                Gateway {
                    id: "desk".into(),
                    name: "Desk Mac".into(),
                    online,
                    ..Default::default()
                },
            ])),
        )
    };
    let mut policy = SystemNotices::default();
    let mut store = Store::default();
    let mut posted = Vec::new();
    let mut read = |left, online| {
        let (limits, nodes) = rows(left, online);
        for update in [limits, nodes] {
            policy.observe(&update, &store, 5_000, |notice| {
                posted.push((notice.kind, notice.title, notice.body))
            });
            store.apply_refresh(update);
        }
    };
    read(19.0, false);
    read(21.0, true);
    read(20.0, false);
    read(18.0, false);
    assert_eq!(
        posted,
        [
            (
                SystemKind::Limit,
                "Codex limit is low".into(),
                "20% left".into()
            ),
            (
                SystemKind::Offline,
                "Desk Mac went offline".into(),
                "Its sessions stay listed; live controls wait until it is back.".into()
            ),
        ]
    );

    let machines = |online| Update::Nodes(Ok(["desk", "vm"].map(|id| Gateway { id: id.into(), online, ..Default::default() }).into()));
    store.apply_refresh(machines(true));
    policy.observe(&machines(false), &store, 5_000, |_| panic!("this machine lost its network, not both others"));

    let (Update::Limits(Ok(mut limits)), _) = rows(25.0, true) else {
        unreachable!()
    };
    limits.push(Limit {
        harness: "claude".into(),
        state: "available".into(),
        windows: Some(vec![Window {
            remaining_percent: Some(50.0),
            ..Default::default()
        }]),
        ..Default::default()
    });
    assert_eq!(
        remaining(&limits, 5_000).collect::<Vec<_>>(),
        [("claude", 50.0), ("codex", 25.0)]
    );
    limits.pop();
    limits[1].windows.as_mut().unwrap()[1].used_percent = None;
    assert_eq!(remaining(&limits, 5_000).count(), 0);
}
