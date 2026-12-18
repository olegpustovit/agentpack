use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

const PROJECT_SKILLS: &str = ".claude/skills";

pub(crate) fn user_roots(target: &str) -> &'static [&'static str] {
    match target {
        "claude" => &[".claude"],
        "grok" => &[".claude", ".grok"],
        _ => &[],
    }
}

pub(crate) fn skill_directories(root: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut directories = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            directories.push(entry);
        }
    }
    directories.sort_by_key(fs::DirEntry::file_name);
    Ok(directories)
}

pub(crate) fn skill_marker(directory: &Path, strict: bool) -> io::Result<bool> {
    match fs::metadata(directory.join("SKILL.md")) {
        Ok(info) => Ok(info.is_file()),
        Err(error) if strict && error.kind() != io::ErrorKind::NotFound => Err(error),
        Err(_) => Ok(false),
    }
}

fn markdown(root: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    match root.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => {
            result?;
        }
    }
    let mut files = Vec::new();
    for entry in ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .build()
    {
        let entry = entry.map_err(io::Error::other)?;
        if entry.file_type().is_some_and(|kind| !kind.is_dir())
            && entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            let name = entry
                .path()
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .to_lowercase();
            files.push((name, entry.into_path()));
        }
    }
    files.sort_unstable();
    Ok(files)
}

#[derive(Default, PartialEq, Eq)]
pub(crate) struct Collisions {
    project: BTreeSet<String>,
    skills: BTreeSet<String>,
    commands: BTreeSet<String>,
    agents: BTreeSet<String>,
}

impl Collisions {
    pub(crate) fn read(
        workspace: &Path,
        target: &str,
        ejected: &BTreeSet<PathBuf>,
    ) -> io::Result<Self> {
        let mut names = Self::default();
        let roots = user_roots(target);
        if roots.is_empty() {
            return Ok(names);
        }
        let home = crate::launch::user_home().map_err(io::Error::other)?;
        for relative in roots {
            let root = home.join(relative);
            for entry in skill_directories(&root.join("skills"))? {
                names
                    .skills
                    .insert(entry.file_name().to_string_lossy().to_lowercase());
            }
            for (kind, names) in [
                ("commands", &mut names.commands),
                ("agents", &mut names.agents),
            ] {
                names.extend(
                    markdown(&root.join(kind))?
                        .into_iter()
                        .map(|(name, _)| name),
                );
            }
        }
        if target == "claude" {
            for entry in skill_directories(&workspace.join(PROJECT_SKILLS))? {
                let directory = entry.path();
                if !ejected.contains(&directory.join("SKILL.md")) && skill_marker(&directory, true)?
                {
                    names
                        .project
                        .insert(entry.file_name().to_string_lossy().to_lowercase());
                }
            }
        }
        Ok(names)
    }

    pub(crate) fn apply(&self, root: &Path, target: &str) -> io::Result<()> {
        if user_roots(target).is_empty() {
            return Ok(());
        }
        for entry in skill_directories(&root.join("skills"))? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            if self.project.contains(&lower) {
                fs::remove_dir_all(entry.path())?;
                eprintln!("using same-name project skill `{name}`; omitted plugin duplicate from Claude Code bundle");
            } else if self.skills.contains(&lower) {
                fs::remove_dir_all(entry.path())?;
                eprintln!("warning: Using user-installed skill `{lower}`; omitted pack duplicate from {target} staged bundle");
            }
        }
        for (dir, kind, names) in [
            ("commands", "command", &self.commands),
            ("agents", "agent", &self.agents),
        ] {
            let mut reported = BTreeSet::new();
            for (name, path) in markdown(&root.join(dir))? {
                if names.contains(&name) {
                    fs::remove_file(path)?;
                    if reported.insert(name.clone()) {
                        eprintln!("warning: Using user-installed {kind} `{name}`; omitted pack duplicate from {target} staged bundle");
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn update_stamp(&self, hash: &mut Sha256) {
        for (kind, names) in [
            ("project-skills", &self.project),
            ("user-skills", &self.skills),
            ("user-commands", &self.commands),
            ("user-agents", &self.agents),
        ] {
            hash.update(kind.as_bytes());
            hash.update([0]);
            for name in names {
                hash.update(name.as_bytes());
                hash.update([0]);
            }
        }
    }
}
