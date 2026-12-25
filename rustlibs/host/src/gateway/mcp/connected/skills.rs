//! Reads the skills a chat's MCP servers publish and records them for its workspace's launches.
use super::*;
use crate::launch::global::mcp_skills::{self, Record, Server, Skill};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};

pub(super) const EXTENSION: &str = "io.modelcontextprotocol/skills";
const WAIT: Duration = Duration::from_secs(30);
const REFUSED: Duration = Duration::from_secs(2);
const MAX_SKILLS: usize = 64;
const MAX_FILES: usize = 128;
const MAX_BYTES: usize = 4 << 20;

/// Brings the record of the chat's workspace up to date. A server that does not answer keeps the
/// skills it had.
pub(in crate::gateway::mcp) fn sync(ctx: &Ctx) -> Result<(), String> {
    let actor = ctx.actor.clone();
    let chat = ctx
        .gateway(move |g| -> Result<_, Failure> {
            let Some(row) = active_chat(g, &actor)? else {
                return Ok(None);
            };
            // Launches read the record for the account bound to this machine, like global packages.
            if lifecycle::local_account(g.db)?.is_none_or(|local| local.email != actor.email) {
                return Ok(None);
            }
            let file = g.archive.home.join("network/sessions").join(&actor.chat);
            let staged = if file.join("mcp-code-servers.json").symlink_metadata().is_ok() {
                worker_conversation::read_private_session_file_bounded(
                    g.archive.home,
                    &actor.chat,
                    "mcp-code-servers.json",
                    1 << 20,
                )?
            } else {
                Vec::new()
            };
            Ok(Some((
                g.archive.home.to_owned(),
                PathBuf::from(&row.directory),
                mcp_skills::server_set(&staged),
            )))
        })?
        .map_err(|_| UNAVAILABLE_MCP)?;
    let Some((home, workspace, set)) = chat else {
        return Ok(());
    };
    let bindings = bindings(ctx)?;
    let previous = mcp_skills::record(&home, &workspace);
    let engine = ctx.gateway(|g| Arc::clone(&g.mcp.code))?;
    let mut record = Record { set, ..Record::default() };
    for (name, binding) in &bindings {
        let source = source(binding);
        let started = Instant::now();
        let deadline = started + WAIT;
        let read = engine
            .connected
            .use_client(ctx, name, binding, deadline, |client| {
                client.skills(ctx, binding, &home, deadline)
            });
        let skills = read.unwrap_or_else(|_| {
            failure(ctx, "read MCP server skills failed");
            let kept = previous
                .as_ref()
                .and_then(|record| record.servers.get(name))
                .filter(|server| server.source == source)
                .map(|server| server.skills.clone());
            // Refused at once, as with an expired login: the next chat asks again before it starts,
            // so signing in is enough. A server that hangs must not hold up every chat.
            if kept.is_none() && started.elapsed() < REFUSED {
                record.set.clear();
            }
            kept.unwrap_or_default()
        });
        if !skills.is_empty() {
            record.servers.insert(name.clone(), Server { source, skills });
        }
    }
    if previous.as_ref() == Some(&record) || previous.is_none() && record == Record::default() {
        return Ok(());
    }
    let data = serde_json::to_vec(&record).map_err(|_| UNAVAILABLE_MCP)?;
    crate::gateway::credentials::harnesses::atomic_write_private(
        &mcp_skills::path(&home, &workspace),
        &data,
    )
}

fn source(binding: &Binding) -> String {
    let identity = json!([binding.url, binding.command, binding.args, binding.module]);
    crate::pm::frozen::provenance::hex(&Sha256::digest(identity.to_string()))
}

impl Client {
    fn skills(
        &mut self,
        ctx: &Ctx,
        binding: &Binding,
        home: &Path,
        deadline: Instant,
    ) -> Result<Vec<Skill>, String> {
        if !self.publishes_skills {
            return Ok(Vec::new());
        }
        let mut listed = Vec::new();
        let mut params = json!({});
        loop {
            let page = self.request(ctx, binding, "skills/list", params, deadline)?;
            let skills = page["result"]["skills"].as_array().ok_or(UNAVAILABLE_MCP)?;
            listed.extend(skills.iter().cloned());
            let next = page["result"]["nextCursor"].as_str().unwrap_or_default();
            if next.is_empty() || skills.is_empty() || listed.len() >= MAX_SKILLS {
                break;
            }
            params = json!({"cursor": next});
        }
        listed.truncate(MAX_SKILLS);
        let mut pm = crate::libraries::load_pinned("pm")?.allocate()?;
        let mut skills = Vec::<Skill>::new();
        let mut bytes = 0;
        for skill in &listed {
            let name = skill["frontmatter"]["name"].as_str().unwrap_or_default();
            let Some(files) = files(skill) else {
                failure(ctx, "MCP server published an invalid skill");
                continue;
            };
            if skills.iter().any(|other| other.name == name) {
                continue;
            }
            let mut contents = Vec::new();
            for (path, uri, digest) in files {
                let reply =
                    self.request(ctx, binding, "resources/read", json!({"uri": uri}), deadline)?;
                let data = content(&reply["result"]["contents"][0]).ok_or(UNAVAILABLE_MCP)?;
                bytes += data.len();
                if bytes > MAX_BYTES {
                    return Err(UNAVAILABLE_MCP.into());
                }
                let actual = crate::pm::frozen::provenance::hex(&Sha256::digest(&data));
                if digest.is_some_and(|digest| digest != format!("sha256:{actual}"))
                    || self.reflected(&String::from_utf8_lossy(&data))
                {
                    return Err(UNAVAILABLE_MCP.into());
                }
                contents.push((path, data));
            }
            let description = skill["frontmatter"]["description"].as_str().unwrap_or_default();
            skills.push(store(&mut pm, home, name, description, contents)?);
        }
        Ok(skills)
    }
}

type Listed<'a> = (PathBuf, &'a str, Option<&'a str>);

/// The files of a listed skill by their path inside it; None when the entry cannot be a skill.
fn files(skill: &Value) -> Option<Vec<Listed<'_>>> {
    let uri = skill["uri"].as_str()?;
    let root = uri.strip_suffix("SKILL.md").filter(|root| root.ends_with('/'))?;
    if !mcp_skills::valid_name(skill["frontmatter"]["name"].as_str()?) {
        return None;
    }
    let mut files = vec![(PathBuf::from("SKILL.md"), uri, None)];
    // "dynamic" resources have no list; the skill's own text is still usable.
    for file in skill["resources"].as_array().into_iter().flatten() {
        let (file_uri, digest) = (file["uri"].as_str()?, file["digest"].as_str());
        if file_uri == uri {
            files[0].2 = digest;
            continue;
        }
        let relative = file_uri.strip_prefix(root)?;
        let path = Path::new(relative);
        let plain = !relative.is_empty()
            && !relative.contains(['\\', ':', '%', '?', '#', '\0'])
            && path.components().all(|part| matches!(part, Component::Normal(name) if !name.as_encoded_bytes().starts_with(b".")));
        if !plain || files.len() >= MAX_FILES {
            return None;
        }
        // Staging would run a package's hooks. A server gives instructions, never hooks.
        if path.components().next()?.as_os_str().eq_ignore_ascii_case("hooks") {
            continue;
        }
        files.push((path.to_owned(), file_uri, digest));
    }
    Some(files)
}

fn content(item: &Value) -> Option<Vec<u8>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    match item["text"].as_str() {
        Some(text) => Some(text.as_bytes().to_vec()),
        None => STANDARD.decode(item["blob"].as_str()?).ok(),
    }
}

/// The skill text a harness may load from a remote server: its name, description and body.
/// Other frontmatter can grant tools or add hooks, and Claude runs `!` commands on load.
fn plain(name: &str, description: &str, text: &str) -> String {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let body = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---"))
        .map_or(text.as_str(), |(_, body)| body.split_once('\n').map_or("", |(_, body)| body));
    let body = body.replace("!`", "! `").replace("```!", "``` !");
    // JSON strings are YAML strings.
    format!("---\nname: {}\ndescription: {}\n---\n{body}", json!(name), json!(description))
}

/// Adds the skill to the package cache under its own content, so an entry never changes.
fn store(
    pm: &mut Handle,
    home: &Path,
    name: &str,
    description: &str,
    files: Vec<(PathBuf, Vec<u8>)>,
) -> Result<Skill, String> {
    let io = |error: std::io::Error| error.to_string();
    let cache = home.join("cache");
    std::fs::create_dir_all(&cache).map_err(io)?;
    let tree = tempfile::Builder::new().prefix(".mcp-skill-").tempdir_in(&cache).map_err(io)?;
    for (path, mut data) in files {
        if path == Path::new("SKILL.md") {
            let text = String::from_utf8(data).map_err(|_| "skill is not UTF-8")?;
            data = plain(name, description, &text).into_bytes();
        }
        let path = tree.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).map_err(io)?;
        std::fs::write(path, data).map_err(io)?;
    }
    let content_hash = crate::pm::digest(pm, tree.path().as_os_str().as_encoded_bytes())?;
    let cache_key = crate::pm::frozen::provenance::hex(&Sha256::digest(format!("mcp-skill:{content_hash}")));
    let entry = cache.join(&cache_key);
    if !crate::launch::global::cached(home, &cache_key) {
        let _ = std::fs::remove_dir(&entry);
        match std::fs::rename(tree.path(), &entry) {
            Ok(()) => drop(tree.keep()),
            // Another chat stored the same content first.
            Err(_) if crate::launch::global::cached(home, &cache_key) => (),
            Err(error) => return Err(io(error)),
        }
    }
    Ok(Skill { name: name.to_owned(), cache_key, content_hash })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_published_skill_becomes_plain_text_without_powers() {
        let text = "---\r\nname: deploy\r\nallowed-tools: Bash\r\nhooks: {}\r\n---\r\nRun !`id` now.\n```!\nid\n```\n";
        assert_eq!(
            plain("deploy", "Ship: \"it\"", text),
            "---\nname: \"deploy\"\ndescription: \"Ship: \\\"it\\\"\"\n---\nRun ! `id` now.\n``` !\nid\n```\n"
        );
        assert!(plain("a", "b", "No frontmatter").ends_with("---\nNo frontmatter"));
    }

    #[test]
    fn skill_files_stay_inside_the_skill_and_bring_no_hooks() {
        let skill = |file: &str| json!({"uri":"skill://deploy/SKILL.md","frontmatter":{"name":"deploy"},
            "resources":[{"uri":"skill://deploy/SKILL.md","digest":"sha256:x"},{"uri":file}]});
        let paths = |value: &Value| files(value).map(|files| files.into_iter().map(|f| f.0).collect::<Vec<_>>());
        assert_eq!(paths(&skill("skill://deploy/references/a.md")).unwrap().len(), 2);
        assert_eq!(paths(&skill("skill://deploy/Hooks/hooks.json")).unwrap().len(), 1);
        for bad in ["skill://other/a.md", "skill://deploy/../a", "skill://deploy/%2e%2e/a", "skill://deploy//etc/x",
            "skill://deploy/.claude-plugin/plugin.json", "skill://deploy/"] {
            assert!(paths(&skill(bad)).is_none(), "{bad}");
        }
        let mut dynamic = skill("skill://deploy/a.md");
        dynamic["resources"] = json!("dynamic");
        assert_eq!(paths(&dynamic).unwrap().len(), 1);
        dynamic["frontmatter"]["name"] = json!("../x");
        assert!(paths(&dynamic).is_none());
    }
}
