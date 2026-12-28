use super::super::{io_error, required_document, unsupported, write_rendered, Error};
use crate::launch::staging::{HarnessLibraries, rule::{markdown_stem, Rule}};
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
    pub(in crate::pm::frozen::unix) fn add(&mut self, rule: &Rule<'_>) {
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
        source: Option<&[u8]>,
    ) -> Result<(), Error> {
        if self.sections.is_empty() {
            return Ok(());
        }
        let existing = std::str::from_utf8(source.unwrap_or_default())
            .map_err(|_| unsupported("authored guidance encoding"))?;
        fs::create_dir_all(root).map_err(|error| io_error(root, error))?;
        write_rendered(
            &root.join("AGENTS.md"),
            crate::launch::staging::render_guidance(existing, &self.text()),
        )
    }

    pub(in crate::pm::frozen::unix) fn write_input(&self, root: &Path) -> Result<(), Error> {
        if self.sections.is_empty() {
            return Ok(());
        }
        fs::create_dir_all(root).map_err(|error| io_error(root, error))?;
        write_rendered(&root.join(crate::launch::staging::GUIDANCE_INPUT), self.text())
    }

    pub(in crate::pm::frozen::unix) fn write_managed(
        &self, root: &Path, workspace: Option<&[u8]>, authored: Option<&[u8]>,
    ) -> Result<(), Error> {
        use super::super::rejected;
        let decode = |bytes| std::str::from_utf8(bytes).map_err(|_| rejected("invalid managed instructions encoding"));
        let workspace = decode(workspace.unwrap_or_default())?;
        let authored = decode(authored.unwrap_or_default())?;
        let instructions = [workspace, authored].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n");
        let rendered = if self.sections.is_empty() {
            instructions
        } else {
            crate::launch::staging::render_guidance(&instructions, &self.text())
        };
        if rendered.len() > 8 << 20 {
            return Err(rejected("managed instructions exceed 8 MiB"));
        }
        if !rendered.is_empty() {
            crate::launch::files::write_private(&root.join("AGENTS.md"), rendered.as_bytes())?;
        }
        Ok(())
    }

    pub(in crate::pm::frozen::unix) fn write_claude(
        &self,
        stage: &Path,
        published: &Path,
        harnesses: &mut HarnessLibraries,
    ) -> Result<(), Error> {
        use super::super::{document, rejected};
        if self.sections.is_empty() {
            return Ok(());
        }
        let file = "_agentpack/guidance.md";
        let normalized = published.join(file);
        let executable = crate::program()
            .and_then(fs::canonicalize)
            .map_err(|error| io_error(published, error))?;
        let (status, [data]) = harnesses.load("claude")?.invoke(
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
    stem: &str,
    text: &str,
    target: &str,
    names: &mut BTreeSet<String>,
    guidance: Option<&mut Guidance>,
    harnesses: &mut HarnessLibraries,
) -> Result<Projection, Error> {
    let rule = Rule::parse(text, stem);
    if let Some(guidance) = guidance {
        guidance.add(&rule);
    }
    if matches!(target, "agy" | "cursor" | "omp" | super::super::MANAGED) {
        let path = if source.starts_with("rules") {
            source.to_owned()
        } else {
            source.iter().skip(1).collect()
        };
        let (path, rendered) = if target == "agy" {
            let rendered = crate::launch::agy::render_rule(harnesses.load("agy")?, &rule)?;
            let path = if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("mdc")) {
                path.with_extension("md")
            } else {
                path
            };
            (path, rendered)
        } else {
            (path, rule.native())
        };
        return Ok(Projection {
            path,
            rendered,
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
    Ok(Projection {
        path: Path::new("skills").join(&folder).join("SKILL.md"),
        rendered: rule.skill((folder != stem).then_some(&folder), super::extras::SKILL).map_err(unsupported)?,
        loses_scope: !rule.globs.is_empty(),
    })
}

pub(super) fn stage(
    snapshot: &Path,
    output: &Path,
    module: &str,
    target: &str,
    source: &Path,
    raw: bool,
    names: &mut BTreeSet<String>,
    guidance: Option<&mut Guidance>,
    harnesses: &mut HarnessLibraries,
) -> Result<(), Error> {
    let filename = source.file_name().unwrap().to_str().unwrap();
    let original = snapshot.join(source);
    let parsed = if let Some(stem) = markdown_stem(filename) {
        let data = required_document(&original)?;
        let text = std::str::from_utf8(&data)
            .map_err(|_| unsupported(format!("rule encoding in {}", source.display())))?;
        let rule = project_rule(source, stem, text, target, names, guidance, harnesses)?;
        super::warn_skill_rename(module, target, "rule", stem, &rule.path);
        Some(rule)
    } else {
        None
    };
    if raw && !matches!(target, "codex" | "opencode")
        && !parsed.as_ref().is_some_and(|rule| rule.path == source)
        && original.symlink_metadata().map_err(|error| io_error(&original, error))?.is_file()
    {
        let destination = output.join(source);
        let parent = destination.parent().unwrap();
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        fs::copy(&original, &destination).map_err(|error| io_error(&destination, error))?;
    }
    if let Some(rule) = parsed {
        let destination = output.join(rule.path);
        let parent = destination.parent().unwrap();
        fs::create_dir_all(parent).map_err(|error| io_error(parent, error))?;
        write_rendered(&destination, rule.rendered)?;
    }
    Ok(())
}
