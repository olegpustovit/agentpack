use super::*;
use crate::cli::definition::mcp::settings::PluginLogin;
use crate::gateway::projects::checkout;
use std::path::Path;

struct Credential {
    id: String,
    url: String,
    kind: String,
    label: String,
}

fn logins<V: serde::de::DeserializeOwned>(
    root: &Path,
    file: &str,
) -> Result<BTreeMap<String, V>, Failure> {
    match checkout::metadata(&root.join(file), 1 << 20) {
        Ok(data) => serde_json::from_slice::<Option<_>>(&data)
            .map(Option::unwrap_or_default)
            .map_err(|_| UNAVAILABLE),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(_) => Err(UNAVAILABLE),
    }
}

pub(super) fn resolve(
    g: &mut Gateway,
    actor: &Actor,
    row: &saved_sessions::SessionRow,
    bindings: &mut BTreeMap<String, Binding>,
) -> Result<(), Failure> {
    if bindings.is_empty() {
        return Ok(());
    }
    let definition = if row.definition_root.is_empty() {
        &row.directory
    } else {
        &row.definition_root
    };
    let root = checkout::state_dir(g.archive.home, Path::new(definition));
    let urls: BTreeMap<String, String> = logins(&root, "mcp-logins.json")?;
    let plugins: BTreeMap<String, PluginLogin> = logins(&root, "mcp-plugin-logins.json")?;
    let mut credentials = Vec::new();
    bound_rows(
        g.db,
        DB_PREPARE,
        b"SELECT id,match,kind,label FROM mcp_credentials WHERE account=? ORDER BY created_at,id",
        &[&text_param(&actor.email)],
        4,
        |row| {
            credentials.push(Credential {
                id: db_string(row)?,
                url: db_string(row)?,
                kind: db_string(row)?,
                label: db_string(row)?,
            });
            Ok(())
        },
    )
    .map_err(|_| UNAVAILABLE)?;
    let mut kept = BTreeMap::new();
    for (name, mut server) in std::mem::take(bindings) {
        if select(g.db, &urls, &plugins, &credentials, &name, &mut server)? {
            kept.insert(name, server);
        }
    }
    *bindings = kept;
    Ok(())
}

fn select(
    db: &mut Handle,
    urls: &BTreeMap<String, String>,
    plugins: &BTreeMap<String, PluginLogin>,
    credentials: &[Credential],
    name: &str,
    server: &mut Binding,
) -> Result<bool, Failure> {
    let remote = server.command.is_empty();
    let url = remote
        .then(|| vault::login_url(&server.url).ok())
        .flatten();
    let authorization = server
        .headers
        .keys()
        .any(|key| key.eq_ignore_ascii_case("authorization"));
    let scoped = plugins.get(name).filter(|login| {
        !server.module.is_empty()
            && login.module == server.module
            && !login.credential.is_empty()
            && url.as_deref().is_some_and(|url| !url.contains('?') && url == login.url)
    });
    let credential = if !server.credential.is_empty() {
        let picked = credentials.iter().find(|c| {
            c.id == server.credential || c.label.eq_ignore_ascii_case(&server.credential)
        });
        if picked.is_none() {
            return Ok(false);
        }
        picked
    } else if remote && !authorization {
        let matching = || {
            credentials
                .iter()
                .filter(|c| c.kind != "env" && url.as_deref() == Some(c.url.as_str()))
        };
        if let Some(scoped) = scoped {
            let picked = matching().find(|c| c.id == scoped.credential);
            if picked.is_none() {
                return Ok(false);
            }
            picked
        } else {
            let preferred = url.as_deref().and_then(|url| urls.get(url));
            matching()
                .find(|c| Some(&c.id) == preferred)
                .or_else(|| matching().next())
        }
    } else {
        None
    };
    if let Some(credential) = credential {
        let approvals = vault::load_mcp_approvals(db, &credential.id)?;
        let approved = server.module.is_empty()
            || scoped.is_some_and(|s| s.credential == credential.id)
            || approvals.iter().any(|module| module == &server.module);
        if approved
            && (credential.kind == "env") == !remote
            && !approvals
                .iter()
                .any(|module| module == vault::AGENT_SHARED_MODULE)
        {
            server.credential.clone_from(&credential.id);
            return Ok(true);
        }
        if !server.credential.is_empty() {
            return Ok(false);
        }
    }
    Ok(!server.oauth)
}
