use super::{GzDecoder, Read, Source, Value, fs, io_detail};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const PATHS: [&str; 4] = [
    ".claude-plugin/marketplace.json",
    ".cursor-plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
    ".omp-plugin/marketplace.json",
];

pub(super) fn select(reader: impl Read, source: &Source, name: &str) -> Result<Source, String> {
    let catalogs = PATHS.map(|path| join(&source.path, path));
    let mut files = BTreeMap::new();
    let mut archive = tar::Archive::new(GzDecoder::new(reader));
    let mut total = 0u64;
    for entry in archive.entries().map_err(|error| io_detail(&error))? {
        let entry = entry.map_err(|error| format!("read archive: {}", io_detail(&error)))?;
        total = total.saturating_add(entry.size());
        if total > 1 << 30 {
            return Err("unpacked GitHub archive exceeds size limit".into());
        }
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = String::from_utf8_lossy(&entry.path_bytes()).replace('\\', "/");
        let Some((_, relative)) = path.trim_start_matches("./").split_once('/') else {
            continue;
        };
        let Some(catalog) = catalogs.iter().find(|catalog| *catalog == relative) else {
            continue;
        };
        let mut bytes = Vec::new();
        entry
            .take((16 << 20) + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("read archive file {catalog}: {}", io_detail(&error)))?;
        if bytes.len() > 16 << 20 {
            return Err(format!("marketplace catalog {catalog} exceeds size limit"));
        }
        files.insert(catalog.as_str(), bytes);
        if files.len() == catalogs.len() {
            break;
        }
    }
    if files.is_empty() {
        return Err("no marketplace catalog (.claude-plugin/marketplace.json, .cursor-plugin/marketplace.json or .agents/plugins/marketplace.json) at this source, so --plugin has nothing to select from".into());
    }
    let documents = catalogs.iter().filter_map(|path| {
        files
            .get(path.as_str())
            .map(|data| (path.as_str(), data.as_slice()))
    });
    let documents = documents
        .map(|(path, data)| parse(path, data))
        .collect::<Result<Vec<_>, _>>()?;
    select_document(&documents, source, name)
}

fn parse(path: &str, data: &[u8]) -> Result<(String, Value), String> {
    let document = serde_json::from_slice(data)
        .map_err(|error| format!("parse marketplace catalog {path}: {error}"))?;
    Ok((path.to_owned(), document))
}

fn select_document(
    documents: &[(String, Value)],
    source: &Source,
    name: &str,
) -> Result<Source, String> {
    let mut known = Vec::new();
    for (catalog, document) in documents {
        let wanted = document["renames"][name].as_str().unwrap_or(name);
        for entry in document["plugins"].as_array().into_iter().flatten() {
            let entry_name = entry["name"].as_str().unwrap_or_default();
            if entry_name == wanted {
                return coordinates(source, catalog, entry_name, &document, &entry["source"]);
            }
            known.push(entry_name.to_owned());
        }
    }
    known.sort_unstable();
    Err(format!(
        "the marketplace lists no plugin named {name:?}; it lists {}, among them {}",
        known.len(),
        known[..known.len().min(12)].join(", ")
    ))
}

pub(super) fn multiple(root: &Path, source: &Source) -> Result<Vec<(String, Source)>, String> {
    let mut names = BTreeSet::new();
    let mut documents = Vec::new();
    for (index, relative) in PATHS.into_iter().enumerate() {
        let path = root.join(relative);
        if !path.symlink_metadata().is_ok_and(|info| info.is_file()) {
            continue;
        }
        let catalog = join(&source.path, relative);
        let mut bytes = Vec::new();
        fs::File::open(&path)
            .map_err(|error| io_detail(&error))?
            .take((16 << 20) + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| io_detail(&error))?;
        if bytes.len() > 16 << 20 {
            return Err(format!("marketplace catalog {catalog} exceeds size limit"));
        }
        let doc = parse(&catalog, &bytes)?;
        if index != PATHS.len() - 1 || documents.is_empty() {
            let mut seen = BTreeSet::new();
            for entry in doc.1["plugins"].as_array().into_iter().flatten() {
                let name = entry["name"].as_str().unwrap_or_default().trim();
                if name.is_empty() || !seen.insert(name) {
                    return Err(format!(
                        "marketplace manifest {catalog} contains an empty or duplicate plugin name {name:?}"
                    ));
                }
                names.insert(name.to_owned());
            }
        }
        documents.push(doc);
    }
    if names.len() < 2 {
        return Ok(Vec::new());
    }
    names
        .into_iter()
        .map(|name| {
            let selected = select_document(&documents, source, &name)
                .map_err(|error| format!("plugin {name} of {}: {error}", source.module()))?;
            Ok((name, selected))
        })
        .collect()
}

fn coordinates(
    source: &Source,
    catalog: &str,
    name: &str,
    document: &Value,
    spec: &Value,
) -> Result<Source, String> {
    let value = |key: &str| spec[key].as_str().unwrap_or_default();
    let kind = value("source");
    if let Some(local) = spec
        .as_str()
        .or_else(|| (kind == "local").then(|| value("path")))
    {
        let root = document["metadata"]["pluginRoot"]
            .as_str()
            .unwrap_or_default();
        let local = join(root, local).replace('\\', "/");
        if local.starts_with('/')
            || local.contains([':', '\0'])
            || local.split('/').any(|p| p == "..")
        {
            return Err(format!(
                "unsafe marketplace source {local:?} for {name:?} in {catalog}: paths must stay inside the marketplace root"
            ));
        }
        let path = local
            .split('/')
            .filter(|p| !matches!(*p, "" | "."))
            .collect::<Vec<_>>()
            .join("/");
        return Ok(Source {
            owner: source.owner.clone(),
            repo: source.repo.clone(),
            path: join(&source.path, &path),
            reference: source.reference.clone(),
            blob: false,
        });
    }
    if !spec.is_object() {
        return Err(format!(
            "plugin {name:?} in {catalog} has a source that is neither a path nor an object"
        ));
    }
    let resolved = match kind {
        "github" => {
            let repo = value("repo").trim_matches('/');
            if !repo.contains('/') {
                return Err(format!(
                    "plugin {name:?} in {catalog} has a github source without an owner/repo"
                ));
            }
            Source::from_spec(repo)?
        }
        "url" | "git-subdir" | "git" => {
            let url = value("url");
            Source::from_spec(url).map_err(|_| format!("plugin {name:?} in {catalog} lives at {url}; agentpack fetches packages from github.com only, so it cannot be added"))?
        }
        _ => {
            return Err(format!(
                "plugin {name:?} in {catalog} has a {kind:?} source, which is not a git repository or a directory; agentpack cannot add it"
            ));
        }
    };
    let reference = if value("sha").is_empty() {
        value("ref")
    } else {
        value("sha")
    };
    Source::from_spec(&format!(
        "{}@{reference}",
        join(
            &format!("{}/{}", resolved.owner, resolved.repo),
            value("path").trim_matches('/')
        )
    ))
}

fn join(base: &str, path: &str) -> String {
    match (base.is_empty(), path.is_empty()) {
        (true, _) => path.to_owned(),
        (_, true) => base.to_owned(),
        _ => format!("{base}/{path}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marketplace_picks_local_and_renamed_external_sources() {
        let data = br#"{"metadata":{"pluginRoot":"plugins"},"renames":{"old":"remote"},"plugins":[{"name":"local","source":"./sample"},{"name":"remote","source":{"source":"git-subdir","url":"https://github.com/acme/remote.git","path":"sub/dir","ref":"main","sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},{"name":"outside","source":"../../elsewhere"}]}"#;
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(gzip);
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        archive
            .append_data(
                &mut header,
                "repo/sub/.claude-plugin/marketplace.json",
                &data[..],
            )
            .unwrap();
        let compressed = archive.into_inner().unwrap().finish().unwrap();
        let repo = Source::from_spec("acme/repo/sub@v1").unwrap();
        let local = select(&compressed[..], &repo, "local").unwrap();
        assert_eq!(local.module(), "github.com/acme/repo/sub/plugins/sample");
        assert_eq!(local.reference, "v1");
        let remote = select(&compressed[..], &repo, "old").unwrap();
        assert_eq!(remote.module(), "github.com/acme/remote/sub/dir");
        assert_eq!(remote.reference, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        assert!(select(&compressed[..], &repo, "outside").is_err());
    }

    #[test]
    fn marketplace_expansion_keeps_catalog_priority_and_sorts_plugins() {
        let root = tempfile::tempdir().unwrap();
        for (path, data) in [
            (PATHS[0], br#"{"plugins":[{"name":"two","source":"./claude-two"},{"name":"one","source":"./one"}]}"#.as_slice()),
            (PATHS[1], br#"{"plugins":[{"name":"two","source":"./cursor-two"}]}"#.as_slice()),
        ] {
            let file = root.path().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, data).unwrap();
        }
        let repo = Source::from_spec("acme/repo/sub@v1").unwrap();
        let result = multiple(root.path(), &repo).unwrap();
        assert_eq!(
            result
                .iter()
                .map(|(name, source)| (name.as_str(), source.path.as_str()))
                .collect::<Vec<_>>(),
            [("one", "sub/one"), ("two", "sub/claude-two")]
        );
    }
}
