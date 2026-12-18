use super::super::{
    Error, Handle, MarkdownKind, io_error, libraries, markdown_output, parse_markdown, rejected,
    required_document, stage_member, unsupported, write_rendered,
};
use crate::launch::staging::rule::markdown_stem;
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub(super) fn project(
    snapshot: &Path,
    output: &Path,
    module: &str,
    target: &str,
    files: &[&Path],
    skills: &mut BTreeSet<String>,
) -> Result<(), Error> {
    if files.is_empty() {
        return Ok(());
    }
    let scratch = tempfile::tempdir_in(snapshot.parent().unwrap())
        .map_err(|error| io_error(snapshot, error))?;
    let mut outputs = BTreeSet::new();
    for &path in files {
        let raw = matches!(target, "claude" | "cursor" | "grok" | "omp")
            || target == "agy" && path.starts_with("agents");
        let source = snapshot.join(path);
        if raw
            && source
                .symlink_metadata()
                .map_err(|error| io_error(&source, error))?
                .is_file()
        {
            let dest = scratch.path().join(path);
            let parent = dest.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            fs::copy(&source, &dest).map_err(|error| io_error(&dest, error))?;
            outputs.insert(path.to_owned());
        }
    }

    let mut flattened = BTreeSet::new();
    let mut codex = None;
    for &path in files {
        let filename = path.file_name().unwrap().to_str().unwrap();
        if markdown_stem(filename).is_none() {
            continue;
        }
        let source = required_document(&snapshot.join(path))?;
        let Some(projection) = plan(path, &source, module, target, skills, &mut flattened)? else {
            continue;
        };
        let dest = scratch.path().join(&projection.path);
        let parent = dest.parent().unwrap();
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        write_rendered(&dest, projection.rendered)?;
        outputs.insert(projection.path);
        if let Some(native) = projection.codex_agent {
            if codex.is_none() {
                codex = Some(libraries::load_pinned("harness_codex")?.allocate()?);
            }
            let dest = scratch.path().join(&native);
            let parent = dest.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            write_rendered(
                &dest,
                codex_agent(
                    codex.as_mut().unwrap(),
                    &projection.source_name,
                    projection.description,
                    projection.body,
                )?,
            )?;
            outputs.insert(native);
        }
    }
    let members = outputs
        .iter()
        .map(|path| path.iter().take(2).collect::<std::path::PathBuf>())
        .collect::<BTreeSet<_>>();
    for path in members {
        stage_member(&scratch.path().join(&path), &output.join(&path))?;
    }
    Ok(())
}

pub(in crate::pm::frozen::unix) struct Projection<'a> {
    pub path: PathBuf,
    pub rendered: String,
    pub source_name: String,
    pub codex_agent: Option<PathBuf>,
    description: &'a str,
    body: &'a str,
}

pub(in crate::pm::frozen::unix) fn plan<'a>(
    path: &'a Path,
    source: &'a [u8],
    module: &str,
    target: &str,
    skills: &mut BTreeSet<String>,
    flattened: &mut BTreeSet<String>,
) -> Result<Option<Projection<'a>>, Error> {
    let file = path.file_name().unwrap().to_str().unwrap();
    let Some(stem) = markdown_stem(file) else {
        return Ok(None);
    };
    let command = path.starts_with("commands");
    let kind = if command {
        MarkdownKind::Command
    } else {
        MarkdownKind::Agent
    };
    let artifact = parse_markdown(source, kind, file)
        .ok_or_else(|| unsupported(format!("frontmatter in {file} for {module}")))?;
    let convert = target == "codex" || target == "agy" && command;
    let mut name = artifact.name;
    let mut dest = path.to_owned();
    let flat = Path::new("agents").join(file);
    if convert {
        let mut folder = stem.to_owned();
        if !skills.insert(folder.clone()) {
            let kind = if command { "command" } else { "agent" };
            folder = format!("{stem}-{kind}");
            let mut suffix = 2;
            while !skills.insert(folder.clone()) {
                folder = format!("{stem}-{kind}-{suffix}");
                suffix += 1;
            }
            name = skills.get(&folder).unwrap();
        }
        dest = Path::new("skills").join(folder).join("SKILL.md");
    } else if !command && target != "opencode" && path != flat && flattened.insert(file.to_owned())
    {
        dest = flat;
    }
    let description = artifact.description;
    let fields = if convert || !command || target == "cursor" {
        let mut fields = format!("name: {name}\ndescription: {description}");
        if convert && command {
            fields.push_str("\ndisable-model-invocation: true");
        }
        fields
    } else if matches!(target, "omp" | "opencode") {
        format!("description: {description}")
    } else {
        format!("description: {description}\nname: {name}")
    };
    Ok(Some(Projection {
        path: dest,
        rendered: markdown_output(&fields, artifact.body),
        source_name: stem.into(),
        codex_agent: (target == "codex" && !command)
            .then(|| Path::new("agents").join(format!("{stem}.toml"))),
        description,
        body: artifact.body,
    }))
}

fn codex_agent(
    library: &mut Handle,
    name: &str,
    description: &str,
    body: &str,
) -> Result<String, Error> {
    let instructions = body.trim().to_owned() + "\n";
    let (status, [data]) = library.invoke(
        13,
        &[
            name.as_bytes(),
            description.as_bytes(),
            instructions.as_bytes(),
        ],
        1 << 20,
    )?;
    data.strip_prefix(b"agent\0")
        .filter(|_| status == ap_abi::ERR_OK)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .map(str::to_owned)
        .ok_or_else(|| rejected("pinned Codex library cannot stage a custom agent"))
}
