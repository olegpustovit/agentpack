use super::super::{Error, io_error, required_document, stage_member, unsupported, write_rendered};
use crate::launch::staging::rule::{Rule, markdown_stem};
use std::{collections::BTreeSet, fs, path::Path};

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
        let virtual_path = if direct {
            source.to_owned()
        } else {
            source.iter().skip(1).collect()
        };
        let filename = source.file_name().unwrap().to_str().unwrap();
        let parsed = if let Some(stem) = markdown_stem(filename) {
            let data = required_document(&snapshot.join(source))?;
            let text = std::str::from_utf8(&data)
                .map_err(|_| unsupported(format!("rule encoding in {filename} for {module}")))?;
            let rule = Rule::parse(text, stem);
            let relative = if native {
                if target == "agy" {
                    virtual_path.with_extension("md")
                } else {
                    virtual_path.to_owned()
                }
            } else {
                let mut folder = stem.to_owned();
                if !names.insert(folder.clone()) {
                    folder = format!("{stem}-rule");
                    let mut suffix = 2;
                    while !names.insert(folder.clone()) {
                        folder = format!("{stem}-rule-{suffix}");
                        suffix += 1;
                    }
                }
                let directory = Path::new("skills").join(&folder);
                members.insert(directory.clone());
                directory.join("SKILL.md")
            };
            let rendered = if native {
                members.insert(relative.clone());
                rule.native(target)
            } else {
                let name = relative
                    .parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap();
                rule.skill((name != stem).then_some(name))
            };
            Some((relative, rendered))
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
