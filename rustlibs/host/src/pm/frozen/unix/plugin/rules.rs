use super::super::{io_error, required_document, stage_member, unsupported, write_rendered, Error};
use crate::launch::staging::rule::{markdown_stem, Rule};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(in crate::pm::frozen::unix) struct Guidance {
    seen: BTreeSet<String>,
    sections: String,
}

impl Guidance {
    pub(in crate::pm::frozen::unix) fn authored(
        &mut self,
        pm: &mut crate::libraries::Handle,
        workspace: &Path,
        selected: super::super::ModeSelection<'_>,
    ) -> Result<(), Error> {
        use super::super::authored::{Tree, RULES};
        let root = workspace.join(RULES);
        let Some(tree) = Tree::read(pm, root.clone())? else {
            return Ok(());
        };
        for path in &tree.files {
            let Some(stem) = path
                .file_name()
                .and_then(|name| markdown_stem(name.to_str()?))
            else {
                continue;
            };
            if selected.allows_authored_path(&Path::new("rules").join(path)) {
                let contents =
                    super::super::read_artifact_file(&mut tree.open(path)?, &root.join(path))?;
                if let Ok(text) = std::str::from_utf8(&contents) {
                    self.add(&Rule::parse(text, stem));
                }
            }
        }
        tree.validate(pm)
    }

    fn add(&mut self, rule: &Rule<'_>) {
        use std::fmt::Write;
        if !rule.always || !self.seen.insert(rule.name.clone()) {
            return;
        }
        write!(&mut self.sections, "---\n\n## {}\n\n", rule.name).unwrap();
        let description = rule.description.trim();
        if !description.is_empty() {
            write!(&mut self.sections, "_{description}_\n\n").unwrap();
        }
        write!(&mut self.sections, "{}\n\n", rule.body.trim()).unwrap();
    }

    fn text(&self) -> String {
        let header = "# Agentpack-injected guidance\n\n_The following rules were declared with \x60alwaysApply: true\x60 in one or more pinned plugins. They are injected into every supported harness for consistency._\n\n";
        header.to_owned() + &self.sections
    }

    pub(in crate::pm::frozen::unix) fn write_markdown(
        &self,
        root: &Path,
        source: Option<&Path>,
    ) -> Result<(), Error> {
        if self.sections.is_empty() {
            return Ok(());
        }
        const BEGIN: &str = "<!-- agentpack:guidance:begin -->";
        const END: &str = "<!-- agentpack:guidance:end -->";
        let existing = source
            .map(super::super::document)
            .transpose()?
            .flatten()
            .unwrap_or_default();
        let existing = std::str::from_utf8(&existing)
            .map_err(|_| unsupported("authored guidance encoding"))?;
        let mut base = if let Some((before, after)) = existing
            .split_once(BEGIN)
            .and_then(|(before, rest)| rest.split_once(END).map(|(_, after)| (before, after)))
        {
            before.trim_end_matches('\n').to_owned() + after.trim_start_matches('\n')
        } else {
            existing.to_owned()
        };
        base.truncate(base.trim_end_matches('\n').len());
        if base.is_empty() {
            base.push_str("# AGENTS.md");
        }
        fs::create_dir_all(root).map_err(|error| io_error(root, error))?;
        write_rendered(
            &root.join("AGENTS.md"),
            format!("{base}\n\n{BEGIN}\n{}\n{END}\n", self.text().trim()),
        )
    }

    pub(in crate::pm::frozen::unix) fn write_claude(
        &self,
        stage: &Path,
        published: &Path,
    ) -> Result<(), Error> {
        use super::super::{document, libraries, rejected};
        if self.sections.is_empty() {
            return Ok(());
        }
        let file = "_agentpack/guidance.md";
        let normalized = published.join(file);
        let executable = std::env::current_exe()
            .and_then(fs::canonicalize)
            .map_err(|error| io_error(published, error))?;
        let mut library = libraries::load_pinned("harness_claude")?.allocate()?;
        let (status, [data]) = library.invoke(
            15,
            &[
                executable.as_os_str().as_encoded_bytes(),
                normalized.as_os_str().as_encoded_bytes(),
            ],
            1 << 16,
        )?;
        let command = data
            .strip_prefix(b"plan\0")
            .filter(|_| status == ap_abi::ERR_OK)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .ok_or_else(|| rejected("pinned Claude library cannot stage guidance"))?;
        let hooks = stage.join("hooks/hooks.json");
        let mut root: Value = document(&hooks)?
            .as_deref()
            .and_then(|data| serde_json::from_slice(data).ok())
            .unwrap_or_else(|| json!({"hooks":{}}));
        let sessions = root["hooks"]
            .as_object_mut()
            .ok_or_else(|| rejected("invalid Claude guidance hook configuration"))?
            .entry("SessionStart")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| rejected("invalid Claude SessionStart hook groups"))?;
        sessions.retain(|group| !group.to_string().contains(" hook-exec inject-guidance "));
        sessions.push(json!({"hooks":[{"type":"command","command":command}]}));
        for (path, text) in [
            (stage.join(file), self.text()),
            (
                hooks,
                crate::pm::go_json_escapes(&serde_json::to_string_pretty(&root).unwrap()),
            ),
        ] {
            let parent = path.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
            write_rendered(&path, text)?;
        }
        Ok(())
    }
}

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
    guidance: Option<&mut Guidance>,
) -> Option<Projection> {
    let stem = markdown_stem(source.file_name()?.to_str()?)?;
    let rule = Rule::parse(text, stem);
    if let Some(guidance) = guidance {
        guidance.add(&rule);
    }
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
    mut guidance: Option<&mut Guidance>,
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
            let result =
                project_rule(source, text, target, &mut names, guidance.as_deref_mut()).unwrap();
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
