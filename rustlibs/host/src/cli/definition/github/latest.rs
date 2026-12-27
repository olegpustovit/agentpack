use super::*;
use crate::cli::definition::{document, lock::Lock};
use std::{collections::VecDeque, sync::Mutex};

// Only retain commit IDs and comparison statuses, never the API response or project data.
type Cache = Mutex<VecDeque<(String, Instant, String)>>;
static CACHE: Cache = Mutex::new(VecDeque::new());

pub(crate) fn check(home: &Path, lock: &Lock, project: &Value, refresh: bool) -> Vec<Value> {
    let mut client = Client::with_timeout(home, Duration::from_secs(5));
    batch(lock, project, refresh, &CACHE, |endpoint| {
        client.json(endpoint)
    })
}

fn batch(
    lock: &Lock,
    project: &Value,
    refresh: bool,
    cache: &Cache,
    mut get: impl FnMut(&str) -> Result<Value, String>,
) -> Vec<Value> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seen = BTreeMap::new();
    let mut lookup = |endpoint: String, parse: fn(&Value) -> Option<String>| {
        seen.entry(endpoint.clone())
            .or_insert_with(|| {
                if !refresh {
                    let saved = cache.lock().unwrap();
                    if let Some((_, _, value)) = saved.iter().rev().find(|(key, time, _)| {
                        key == &endpoint && time.elapsed() < Duration::from_secs(900)
                    }) {
                        return Some(value.clone());
                    }
                }
                if Instant::now() >= deadline {
                    return None;
                }
                let value = parse(&get(&endpoint).ok()?)?;
                let mut saved = cache.lock().unwrap();
                if saved.len() == 512 {
                    saved.pop_front();
                }
                saved.push_back((endpoint, Instant::now(), value.clone()));
                Some(value)
            })
            .clone()
    };
    let dependencies: BTreeMap<_, _> = document::table(&project["dependencies"])
        .map(|(key, value)| (key.to_ascii_lowercase(), value))
        .collect();
    let mut rows = Vec::new();
    for pkg in lock.packages.iter().filter(|pkg| pkg.direct) {
        let Some(dep) = dependencies.get(&pkg.module.to_ascii_lowercase()) else {
            continue;
        };
        let Some(source) = package::update_source(&pkg.module, dep) else {
            continue;
        };
        let repo = format!("/repos/{}/{}", source.owner, source.repo);
        let state = (|| {
            if !full_sha(&pkg.commit) {
                return None;
            }
            let reference = percent_encoding::utf8_percent_encode(
                &source.reference,
                percent_encoding::NON_ALPHANUMERIC,
            );
            let head = lookup(format!("{repo}/commits/{reference}"), |v| sha(&v["sha"]))?;
            let state = if pkg.commit.eq_ignore_ascii_case(&head) {
                "current"
            } else {
                // A package can already contain the last folder change even if the branch advanced.
                let last = if source.path.is_empty() {
                    head.clone()
                } else {
                    let query = url::form_urlencoded::Serializer::new(String::new())
                        .append_pair("per_page", "1")
                        .append_pair("sha", &head)
                        .append_pair("path", &source.path)
                        .finish();
                    lookup(format!("{repo}/commits?{query}"), |v| sha(&v[0]["sha"]))?
                };
                if last.eq_ignore_ascii_case(&pkg.commit) {
                    "current"
                } else {
                    let status = lookup(format!("{repo}/compare/{last}...{}", pkg.commit), |v| {
                        Some(v["status"].as_str()?.to_owned())
                    })?;
                    match status.as_str() {
                        "behind" => "behind",
                        "identical" => "current",
                        "ahead" if last != head => {
                            let ancestry =
                                lookup(format!("{repo}/compare/{head}...{}", pkg.commit), |v| {
                                    Some(v["status"].as_str()?.to_owned())
                                })?;
                            if ancestry != "behind" {
                                return None;
                            }
                            "current"
                        }
                        _ => return None,
                    }
                }
            };
            Some(json!({"module":pkg.module,"state":state,"pin":head}))
        })();
        rows.push(state.unwrap_or_else(|| json!({"module":pkg.module,"state":"unknown"})));
    }
    rows
}

#[test]
fn package_latest_checks_each_head_once_and_never_treats_errors_as_updates() {
    let head = "a".repeat(40);
    let folder = "b".repeat(40);
    let old = "c".repeat(40);
    let mut lock = Lock::default();
    let mut project = json!({"dependencies":{}});
    for name in [
        "current", "behind", "denied", "diverged", "version", "local",
    ] {
        let module = format!("github.com/o/r/{name}");
        project["dependencies"][&module] = match name {
            "version" => json!({"table":{"version":"^1.0"}}),
            "local" => json!({"table":{"path":"./test"}}),
            _ => json!({"table":{"branch":"dev"}}),
        };
        lock.packages.push(Package {
            module,
            direct: true,
            commit: if name == "current" {
                folder.clone()
            } else {
                old.clone()
            },
            ..Default::default()
        });
    }
    let cache = Cache::default();
    let mut heads = 0;
    for refresh in [false, false, true] {
        let rows = batch(&lock, &project, refresh, &cache, |endpoint| {
            if endpoint == "/repos/o/r/commits/dev" {
                heads += 1;
                return Ok(json!({"sha":head}));
            }
            if endpoint.contains("/compare/") {
                if endpoint.contains(&"d".repeat(40)) {
                    return Err("403".into());
                }
                return Ok(
                    json!({"status":if endpoint.contains(&folder) {"behind"} else {"diverged"}}),
                );
            }
            assert!(endpoint.contains(&format!("sha={head}")));
            let last = if endpoint.ends_with("denied") {
                "d".repeat(40)
            } else if endpoint.ends_with("diverged") {
                "e".repeat(40)
            } else {
                folder.clone()
            };
            Ok(json!([{"sha":last}]))
        });
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["state"], "current");
        assert_eq!(rows[1]["state"], "behind");
        assert_eq!(rows[1]["pin"], head);
        for row in &rows[2..] {
            assert_eq!(row["state"], "unknown");
            assert!(row.get("pin").is_none());
        }
    }
    assert_eq!(heads, 2);
}
