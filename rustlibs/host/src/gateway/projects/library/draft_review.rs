use super::*;
use crate::gateway::projects::{checkout, snapshot::Snapshot};
use std::time::Duration;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct State {
    reachable: bool,
    folder_identity: String,
    pins: Option<BTreeMap<String, Pin>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_diff: Option<preview::Diff>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missing_objects: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    needed_holder: String,
}

#[derive(Serialize)]
struct Review {
    draft: Draft,
    ready: bool,
    pins_match: bool,
    folder_match: bool,
    reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    diff: Option<preview::Diff>,
}

pub(in crate::gateway) fn draft_state(
    g: &mut Gateway,
    request: &mut Request,
    _: &Call,
) -> Result<Reply, Failure> {
    let draft: Draft = read(request)?;
    super::super::json(local(g, &draft)?)
}

pub(in crate::gateway) fn review(
    g: &mut Gateway,
    _: &mut Request,
    call: &Call,
) -> Result<Reply, Failure> {
    let id = call.param("id")?;
    if !valid_id(&id) {
        return Err((400, "invalid draft id"));
    }
    let body = scalar(
        g.db,
        b"SELECT body FROM registry_drafts WHERE id=?",
        &[&text_param(&id)],
    )?
    .ok_or(MISSING)?;
    let mut draft = decode(&id, &body)?;
    if is_local(g.db, &draft.input.node)? {
        draft.input.node = "local".into();
    }
    let result = if draft.input.node == "local" {
        local(g, &draft)
    } else {
        remote(g, &draft)
    };
    let state = match result {
        Ok(state) => state,
        Err((_, message)) => {
            g.logs.hook.fail_msg(message);
            return super::super::json(Review {
                draft,
                ready: false,
                pins_match: false,
                folder_match: false,
                reason: message.into(),
                diff: None,
            });
        }
    };
    let mut review = Review {
        draft,
        ready: false,
        pins_match: false,
        folder_match: false,
        reason: String::new(),
        diff: state.current_diff,
    };
    review.reason = if !state.reachable {
        if review.draft.input.needed_holder.is_empty() {
            "machine is offline".into()
        } else {
            format!(
                "machine is offline; exact package bytes are available on {}",
                review.draft.input.needed_holder
            )
        }
    } else if state.folder_identity.is_empty()
        || state.folder_identity != review.draft.input.folder_identity
    {
        "destination folder changed".into()
    } else if !state.needed_holder.is_empty() {
        format!(
            "exact package bytes are available only on {}",
            state.needed_holder
        )
    } else if !state.missing_objects.is_empty() {
        "exact package objects are unavailable".into()
    } else if review.diff.is_none() {
        "current diff is unavailable".into()
    } else {
        review.ready = true;
        review.folder_match = true;
        review.pins_match = review
            .draft
            .input
            .expected_pins
            .as_ref()
            .unwrap_or(&BTreeMap::new())
            == state.pins.as_ref().unwrap_or(&BTreeMap::new());
        if review.pins_match {
            "ready for review".into()
        } else {
            "destination pins changed; review the refreshed diff".into()
        }
    };
    super::super::json(review)
}

fn local(g: &mut Gateway, draft: &Draft) -> Result<State, Failure> {
    let mut state = State {
        reachable: true,
        ..Default::default()
    };
    let path = Path::new(&draft.input.directory);
    if !path.is_absolute() || !recent_directory(g.db, path)? {
        return Ok(state);
    }
    let workspace = checkout::canonical(path).map_err(|_| (400, "destination folder changed"))?;
    let Some(identity) = folder_identity(&workspace) else {
        return Ok(state);
    };
    state.folder_identity = identity;
    if state.folder_identity != draft.input.folder_identity {
        return Ok(state);
    }
    let node = mesh::node_id(g.db)?;
    let definition =
        crate::gateway::projects::packages::definition(g.archive.home, &workspace, &node)?;
    let snapshot = Snapshot::read(&definition)?;
    let lock = snapshot
        .lock
        .as_deref()
        .ok_or((400, "project lockfile is missing"))?;
    let mut pm = libraries::load_pinned("pm")
        .and_then(|lib| lib.allocate())
        .map_err(|_| UNAVAILABLE)?;
    let mut pins = BTreeMap::new();
    for value in packages::decode_lock(&mut pm, lock)? {
        let invalid = (400, "invalid draft package pin");
        let field = |key| value[key].as_str().ok_or(invalid);
        pins.insert(
            field("module")?.to_owned(),
            Pin {
                commit: field("commit")?.into(),
                cache_key: field("cacheKey")?.into(),
                content_hash: value["contentHash"].as_str().unwrap_or_default().into(),
            },
        );
    }
    state.pins = Some(pins);
    let mut needed = Vec::new();
    if !draft.input.pack_id.is_empty() {
        let item = &draft.input.revision;
        match preview::preview(g.db, &draft.input.pack_id, item, &definition) {
            Ok(diff) => state.current_diff = Some(diff),
            Err(MISSING) => {
                state.needed_holder = draft.input.needed_holder.clone();
                state.missing_objects.push(item.clone());
                return Ok(state);
            }
            Err(failure) => return Err(failure),
        }
        needed = capture::revision(g.db, item)?.package_ids;
    } else {
        let (module, commit) = draft
            .input
            .item
            .rsplit_once('@')
            .filter(|(module, commit)| !module.is_empty() && !commit.is_empty())
            .ok_or((400, "draft package requires an exact module@commit"))?;
        if let Some(record) = scalar(g.db, b"SELECT digest FROM registry_objects WHERE json_extract(body,'$.module')=? AND json_extract(body,'$.commit')=? ORDER BY digest LIMIT 1", &[&text_param(module), &text_param(commit)])? {
            needed.push(record);
        } else if !module.starts_with("github.com/") || commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
            state.needed_holder = draft.input.needed_holder.clone();
            state.missing_objects.push(draft.input.item.clone());
            return Ok(state);
        }
        let mut diff = preview::Diff::default();
        diff.preview_digest =
            snapshot.digest(&definition, &format!("install:{}", draft.input.item));
        match state.pins.as_ref().and_then(|pins| pins.get(module)) {
            None => diff.add.push(module.into()),
            Some(pin) if pin.commit != commit => diff.update.push(module.into()),
            _ => (),
        }
        state.current_diff = Some(diff);
    }
    for object in needed {
        let body = scalar(
            g.db,
            b"SELECT body FROM registry_objects WHERE digest=?",
            &[&text_param(&object)],
        )?
        .ok_or(MISSING)?;
        let pin = packages::PackageRecord::decode(object.clone(), &body)?;
        if pin.url.starts_with("https://github.com/")
            && !pin.owner.is_empty()
            && !pin.repo.is_empty()
        {
            continue;
        }
        let cache = g.archive.home.join("cache").join(&pin.cache_key);
        if !cache.symlink_metadata().is_ok_and(|info| info.is_dir()) {
            state.missing_objects.push(object);
            state.needed_holder = if pin.source_node.is_empty() {
                draft.input.needed_holder.clone()
            } else {
                pin.source_node
            };
            continue;
        }
        if !pin.content_hash.is_empty() {
            let (status, []) = pm
                .invoke(
                    ap_abi::OP_PM_CACHE_VERIFY,
                    &[
                        cache.as_os_str().as_encoded_bytes(),
                        pin.content_hash.as_bytes(),
                    ],
                    0,
                )
                .map_err(|_| UNAVAILABLE)?;
            if status != ap_abi::ERR_OK {
                return Err((400, "a pinned package failed content verification"));
            }
        }
    }
    Ok(state)
}

fn remote(g: &mut Gateway, draft: &Draft) -> Result<State, Failure> {
    let resolve = mesh::resolve(g.db);
    let Some(address) = resolve(&draft.input.node) else {
        return Ok(State::default());
    };
    let body = json_string(draft)?;
    let mut response = lifecycle::local_client(Duration::from_secs(15))
        .post(format!("http://{address}/api/library/draft-state"))
        .header("Content-Type", "application/json")
        .header("traceparent", trace_parent(g))
        .send(body.as_bytes())
        .map_err(|_| (503, "draft machine is unreachable"))?;
    if response.status() != 200 {
        return Err((503, "draft machine could not review this draft"));
    }
    let data = response
        .body_mut()
        .with_config()
        .limit(64 << 20)
        .read_to_vec()
        .map_err(|_| (400, "draft review response is too large"))?;
    serde_json::from_slice(&data).map_err(|_| (503, "draft machine could not review this draft"))
}
