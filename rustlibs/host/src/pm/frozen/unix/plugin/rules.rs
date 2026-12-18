use super::super::{Error, io_error, required_document, stage_member, unsupported, write_rendered};
use crate::launch::staging::rule::{Rule, markdown_stem};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

pub(in crate::pm::frozen::unix) struct Projection {
    pub path: PathBuf,
    pub rendered: String,
    pub loses_scope: bool,
}

pub(in crate::pm::frozen::unix) fn project_rule(
    source: &Path,
    text: &str,
    target: &str,
    names: &mut BTreeSet<String>,
) -> Option<Projection> {
    let stem = markdown_stem(source.file_name()?.to_str()?)?;
    let rule = Rule::parse(text, stem);
    if matches!(target, "agy" | "cursor" | "omp") {
        let path = if source.starts_with("rules") {
            source.to_owned()
        } else {
            source.iter().skip(1).collect()
        };
        let path = if target == "agy" {
            path.with_extension("md")
        } else {
            path
        };
        return Some(Projection {
            path,
            rendered: rule.native(target),
            loses_scope: false,
        });
    }
    let mut folder = stem.to_owned();
    if !names.insert(folder.clone()) {
        folder = format!("{stem}-rule");
        let mut suffix = 2;
        while !names.insert(folder.clone()) {
            folder = format!("{stem}-rule-{suffix}");
            suffix += 1;
        }
    }
    Some(Projection {
        path: Path::new("skills").join(&folder).join("SKILL.md"),
        rendered: rule.skill((folder != stem).then_some(&folder)),
        loses_scope: !rule.globs.is_empty(),
    })
}

pub(super) fn project(
    snapshot: &Path,
    output: &Path,
    module: &str,
    target: &str,
    files: &[&Path],
    skills: &BTreeSet<String>,
) -> Result<usize, Error> {
    if files.is_empty() {
        return Ok(0);
    }
    let scratch = tempfile::tempdir_in(snapshot.parent().unwrap())
        .map_err(|error| io_error(snapshot, error))?;
    let mut members = BTreeSet::new();
    let mut names = skills.clone();
    let native = matches!(target, "agy" | "cursor" | "omp");
    let raw = !matches!(target, "codex" | "opencode");
    for &source in files {
        let direct = source.starts_with("rules");
        let filename = source.file_name().unwrap().to_str().unwrap();
        let parsed = if markdown_stem(filename).is_some() {
            let data = required_document(&snapshot.join(source))?;
            let text = std::str::from_utf8(&data)
                .map_err(|_| unsupported(format!("rule encoding in {filename} for {module}")))?;
            let result = project_rule(source, text, target, &mut names).unwrap();
            members.insert(if native {
                result.path.clone()
            } else {
                result.path.parent().unwrap().to_owned()
            });
            Some((result.path, result.rendered))
        } else {
            None
        };
        if raw && direct && !parsed.as_ref().is_some_and(|(path, _)| path == source) {
            let original = snapshot.join(source);
            if original
                .symlink_metadata()
                .map_err(|error| io_error(&original, error))?
                .is_file()
            {
                let target = scratch.path().join(source);
                let parent = target.parent().unwrap();
                fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
                fs::copy(&original, &target).map_err(|error| io_error(&target, error))?;
                members.insert(source.to_owned());
            }
        }
        if let Some((relative, rendered)) = parsed {
            let target = scratch.path().join(relative);
            let parent = target.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            write_rendered(&target, rendered)?;
        }
    }
    for member in members {
        stage_member(&scratch.path().join(&member), &output.join(&member))?;
    }
    Ok(names.len() - skills.len())
}
