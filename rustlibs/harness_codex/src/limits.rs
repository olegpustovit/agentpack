use serde::{de::IgnoredAny, Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const REQUEST: &[u8] = concat!(
    "app-server\0",
    "2\0",
    r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"agentpack","version":"agentpack"}}}"#,
    "\0",
    r#"{"method":"initialized"}"#,
    "\0",
    r#"{"id":2,"method":"account/rateLimits/read","params":null}"#,
)
.as_bytes();

// Unknown protocol extensions are ignored. Case variants fall back to the Go
// decoder, which accepts case-insensitive matches for declared JSON fields.
type ExtraFields = BTreeMap<String, IgnoredAny>;

fn canonical_fields(extra: &ExtraFields, fields: &[&str]) -> bool {
    extra
        .keys()
        .all(|key| key.is_ascii() && !fields.iter().any(|field| key.eq_ignore_ascii_case(field)))
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Response {
    rate_limits: Option<Bucket>,
    rate_limits_by_limit_id: Option<BTreeMap<String, Option<Bucket>>>,
    #[serde(flatten)]
    extra: ExtraFields,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bucket {
    #[serde(rename = "limitId")]
    _limit_id: Option<String>,
    limit_name: Option<String>,
    plan_type: Option<String>,
    primary: Option<Window>,
    secondary: Option<Window>,
    #[serde(flatten)]
    extra: ExtraFields,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    used_percent: Option<f64>,
    window_duration_mins: Option<i64>,
    resets_at: Option<i64>,
    #[serde(flatten)]
    extra: ExtraFields,
}

impl Bucket {
    fn canonical(&self) -> bool {
        canonical_fields(
            &self.extra,
            &["limitId", "limitName", "planType", "primary", "secondary"],
        ) && [&self.primary, &self.secondary]
            .into_iter()
            .flatten()
            .all(|window| {
                canonical_fields(
                    &window.extra,
                    &["usedPercent", "windowDurationMins", "resetsAt"],
                )
            })
    }
}

#[derive(Serialize)]
struct Observation {
    plan: String,
    windows: Vec<LimitWindow>,
}

#[derive(Serialize)]
struct LimitWindow {
    id: String,
    label: String,
    used_percent: f64,
    remaining_percent: f64,
    duration_seconds: Option<i64>,
    reset_unix_seconds: Option<i64>,
}

pub(crate) fn project(data: &[u8]) -> Option<Vec<u8>> {
    let mut observation = Observation {
        plan: String::new(),
        windows: Vec::new(),
    };
    if let Some(response) = serde_json::from_slice::<Option<Response>>(data).ok()? {
        if !canonical_fields(&response.extra, &["rateLimits", "rateLimitsByLimitId"])
            || response
                .rate_limits
                .iter()
                .chain(
                    response
                        .rate_limits_by_limit_id
                        .iter()
                        .flat_map(|buckets| buckets.values().flatten()),
                )
                .any(|bucket| !bucket.canonical())
        {
            return None;
        }
        let mut buckets = response.rate_limits_by_limit_id.unwrap_or_default();
        if buckets.is_empty() {
            if let Some(bucket) = response.rate_limits {
                buckets.insert("codex".into(), Some(bucket));
            }
        }
        for (key, bucket) in buckets {
            let bucket = bucket.unwrap_or_default();
            if observation.plan.is_empty() {
                observation.plan = bucket.plan_type.unwrap_or_default();
            }
            let name = bucket
                .limit_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(&key);
            for (slot, window) in [("primary", bucket.primary), ("secondary", bucket.secondary)] {
                let Some(window) = window else { continue };
                let used = window.used_percent.unwrap_or(0.0).clamp(0.0, 100.0) + 0.0;
                let duration_seconds = window
                    .window_duration_mins
                    .map(|minutes| minutes.wrapping_mul(60));
                let label = match duration_seconds {
                    Some(seconds) if seconds % 86400 == 0 => format!("{name} {}d", seconds / 86400),
                    Some(seconds) if seconds % 3600 == 0 => format!("{name} {}h", seconds / 3600),
                    Some(seconds) => format!("{name} {}m", seconds / 60),
                    None => format!("{name} {slot}"),
                };
                observation.windows.push(LimitWindow {
                    id: format!("{key}/{slot}"),
                    label,
                    used_percent: used,
                    remaining_percent: 100.0 - used,
                    duration_seconds,
                    reset_unix_seconds: window.resets_at,
                });
            }
        }
    }
    let mut result = b"plan\0".to_vec();
    serde_json::to_writer(&mut result, &observation).ok()?;
    Some(result)
}
