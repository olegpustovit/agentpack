use super::*;
use crate::cli::definition::mcp;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    pub module: String,
    pub pin: String,
}

/// The gateway holds the mutation lock and the rollback journal for both files.
pub(crate) fn apply(
    pm: &mut Handle,
    home: &Path,
    workspace: &Path,
    root: &Path,
    targets: &[Target],
    remote: &mut github::Client<'_>,
) -> Result<Vec<Value>, (u16, &'static str)> {
    const FAILED: (u16, &str) = (500, "Could not save the package update.");
    const INVALID: (u16, &str) = (400, "Choose direct GitHub packages and full commit IDs.");
    const CHANGED: (u16, &str) = (409, "The project pins changed. Check again.");
    let path = root.join(MANIFEST);
    let text = read(&path).map_err(|_| FAILED)?.ok_or(CHANGED)?;
    let mut project = decode_manifest(pm, &text, base(root)).map_err(|_| FAILED)?;
    let mut lock = lock::load(pm, root).map_err(|_| FAILED)?.ok_or(CHANGED)?;
    let document = toml_edit::Document::parse(text.as_str()).map_err(|_| FAILED)?;
    let mut replacements = Vec::new();
    let mut selected = BTreeMap::new();
    let path_base = crate::gateway::projects::pack::path_base(home, root, workspace);
    for target in targets {
        if !github::full_sha(&target.pin) {
            return Err(INVALID);
        }
        let old = lock
            .packages
            .iter()
            .find(|p| p.direct && p.module.eq_ignore_ascii_case(&target.module))
            .ok_or(INVALID)?;
        let key = select(path_base, &project, &old.module).map_err(|_| CHANGED)?;
        let dep = &mut project["dependencies"][&key];
        let source = update_source(&key, dep).ok_or(INVALID)?;
        let pin = target.pin.to_ascii_lowercase();
        if selected
            .insert(old.module.clone(), (pin.clone(), source))
            .is_some()
        {
            return Err(INVALID);
        }
        // Replace only the value's span, preserving inline tables, comments and other keys.
        let entry = &document["dependencies"][&key];
        let commit = entry.get("commit").or_else(|| {
            entry
                .as_str()
                .filter(|s| github::full_sha(s.trim()))
                .map(|_| entry)
        });
        if let Some(value) = commit {
            replacements.push((value.span().ok_or(FAILED)?, quoted(&pin)));
        }
        // Following dependencies keep their authored branch. Only this resolution sees a SHA.
        *dep = json!({"table":{"commit":pin}});
    }
    if selected.is_empty() {
        return Err(INVALID);
    }
    let mut proposed = text.clone();
    replacements.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    for (span, value) in replacements {
        proposed.replace_range(span, &value);
    }
    ensure_home(home).map_err(|_| FAILED)?;
    let mut packages = resolve(
        pm,
        home,
        path_base,
        &project,
        &lock,
        false,
        Refresh::Cached,
        false,
        true,
        &[],
        remote,
    )
    .map_err(|_| {
        (
            502,
            "Couldn't fetch the selected packages. Check GitHub access and dependency pins.",
        )
    })?;
    for pkg in &mut packages {
        if let Some((pin, source)) = selected.get(&pkg.module) {
            if &pkg.commit != pin {
                return Err(CHANGED);
            }
            pkg.url = source.tree_url(&source.reference);
        } else if lock
            .packages
            .iter()
            .any(|old| old.module == pkg.module && old.commit != pkg.commit)
        {
            return Err(CHANGED);
        }
    }
    lock.packages = packages;
    lock.mcp_servers = mcp::records(
        mcp::entries(home, workspace, &lock, &project),
        lock.mcp_servers,
        mcp::Pin {
            resolve: true,
            soft: true,
            refresh: false,
            allow_unpinned: false,
        },
    )
    .map_err(|_| FAILED)?;
    if proposed != text {
        atomic(&path, &proposed).map_err(|_| FAILED)?;
    }
    lock.save(root).map_err(|_| FAILED)?;
    let saved = lock::load(pm, root).map_err(|_| FAILED)?.ok_or(FAILED)?;
    targets
        .iter()
        .map(|target| {
            let pkg = saved
                .packages
                .iter()
                .find(|p| {
                    p.module.eq_ignore_ascii_case(&target.module)
                        && p.commit.eq_ignore_ascii_case(&target.pin)
                })
                .ok_or(FAILED)?;
            Ok(json!({"module":pkg.module,"commit":pkg.commit}))
        })
        .collect()
}
