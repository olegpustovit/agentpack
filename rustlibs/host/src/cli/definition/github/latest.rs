use super::*;
use crate::cli::definition::{document, lock::Lock};
use std::{collections::VecDeque, sync::Mutex};

// Only retain commit IDs and comparison statuses, never the API response or project data.
type Cache = Mutex<VecDeque<(String, Instant, String)>>;
static CACHE: Cache = Mutex::new(VecDeque::new());

pub(crate) fn check(
    home: &Path,
    lock: &Lock,
    project: &Value,
    refresh: bool,
) -> (Vec<Value>, bool) {
    let mut client = Client::with_timeout(home, Duration::from_secs(5));
    let deadline = Instant::now() + Duration::from_secs(20);
    batch(
        lock,
        project,
        refresh,
        &CACHE,
        || Instant::now() >= deadline,
        |endpoint| client.json(endpoint),
    )
}

fn batch(
    lock: &Lock,
    project: &Value,
    refresh: bool,
    cache: &Cache,
    expired: impl Fn() -> bool,
    mut get: impl FnMut(&str) -> Result<Value, String>,
) -> (Vec<Value>, bool) {
    let mut failed = false;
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
                if expired() {
                    return None;
                }
                let response = get(&endpoint).ok()?;
                let value = parse(&response)?;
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
        if !full_sha(&pkg.commit) {
            continue;
        }
        let checked = (|| {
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
                                return Some(());
                            }
                            "current"
                        }
                        _ => return Some(()),
                    }
                }
            };
            rows.push(json!({"module":pkg.module,"state":state,"pin":head}));
            Some(())
        })();
        if checked.is_none() {
            failed = true;
            rows.push(json!({"module":pkg.module,"state":"unknown"}));
        }
    }
    (rows, failed)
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
        let get = |endpoint: &str| {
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
        };
        let (rows, failed) = batch(&lock, &project, refresh, &cache, || false, get);
        assert!(failed);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["state"], "current");
        assert_eq!(rows[1]["state"], "behind");
        assert_eq!(rows[1]["pin"], head);
        assert_eq!(rows[2], json!({"module":"github.com/o/r/denied", "state":"unknown"}));
    }
    assert_eq!(heads, 2);
}

#[test]
fn package_latest_checks_resume_after_deadline_and_divergence_is_normal() {
    let mut lock = Lock::default();
    let mut project = json!({"dependencies":{}});
    for i in 0..20 {
        let module = format!("github.com/o/repo{i}");
        project["dependencies"][&module] = json!({"table":{}});
        lock.packages.push(Package {
            module,
            direct: true,
            commit: "a".repeat(40),
            ..Default::default()
        });
    }
    let cache = Cache::default();
    // Expire between the head and the comparison of the thirteenth repository.
    for (limit, expected, refresh) in [(25, 25, false), (40, 15, false), (40, 40, true)] {
        let calls = std::cell::Cell::new(0);
        let (rows, failed) = batch(
            &lock,
            &project,
            refresh,
            &cache,
            || calls.get() >= limit,
            |endpoint| {
                calls.set(calls.get() + 1);
                if endpoint.contains("/commits/") {
                    Ok(json!({"sha":"b".repeat(40)}))
                } else {
                    let status = if endpoint.starts_with("/repos/o/repo0/") {
                        "diverged"
                    } else if endpoint.starts_with("/repos/o/repo1/") {
                        "ahead"
                    } else {
                        "behind"
                    };
                    Ok(json!({"status":status}))
                }
            },
        );
        assert_eq!(calls.get(), expected);
        assert_eq!(failed, limit == 25);
        assert_eq!(rows.len(), 18);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row["module"], format!("github.com/o/repo{}", i + 2));
            assert_eq!(row["state"], if failed && i >= 10 { "unknown" } else { "behind" });
        }
    }
}
