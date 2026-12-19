use super::{io_error, write_rendered, Error};
use crate::{cli::definition::mcp::pinned_argument, launch::mcp::Spec};
use serde_json::{json, Value};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub(super) struct Trees {
    root: PathBuf,
    pub(super) files: Vec<(PathBuf, Spec)>,
}

impl Trees {
    pub(super) fn new(generation: &Path) -> Self {
        Self {
            root: generation.join("plugins/agentpack-bundle/mcp-trees"),
            files: Vec::new(),
        }
    }

    pub(super) fn write(self, staged_bundle: Option<&Path>) -> Result<(), Error> {
        if self.files.is_empty() {
            return Ok(());
        }
        let root = staged_bundle.map_or(self.root, |bundle| bundle.join("mcp-trees"));
        fs::create_dir_all(&root).map_err(|error| io_error(&root, error))?;
        for (path, spec) in self.files {
            write_rendered(&root.join(path.file_name().unwrap()), spec.render()?)?;
        }
        Ok(())
    }
}

pub(super) fn pin(
    name: &str,
    server: &Value,
    records: &[Value],
    trees: Option<&mut Trees>,
) -> Result<Option<Value>, Error> {
    let Some((index, argument, record)) = pinned_argument(name, server, records) else {
        return Ok(None);
    };
    let mut server = server.clone();
    let planned = match trees {
        Some(trees) => Spec::from_record(record, &server)?.map(|spec| (trees, spec)),
        None => None,
    };
    if let Some((trees, spec)) = planned {
        let safe_name: String = name.chars().map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            }
        }).collect();
        let path = trees.root.join(format!("{safe_name}.json"));
        if trees.files.iter().any(|(planned, _)| planned == &path) {
            return Err(super::rejected(format!("MCP server {name:?} has a conflicting tree filename")));
        }
        let command = env::current_exe().map_err(|error| error.to_string())?;
        let command = command.canonicalize().unwrap_or(command);
        let spec_path = path.to_str().ok_or_else(|| super::rejected("non-UTF-8 MCP tree spec path"))?;
        let command = command.to_str().ok_or_else(|| super::rejected("non-UTF-8 Agentpack executable path"))?;
        let mut args = vec![json!("mcp-exec"), json!("--spec"), json!(spec_path), json!("--")];
        args.extend_from_slice(&server["args"].as_array().unwrap()[index + 1..]);
        server["command"] = json!(command);
        server["args"] = args.into();
        trees.files.push((path, spec));
    } else {
        server["args"][index] = argument.into();
    }
    Ok(Some(server))
}
