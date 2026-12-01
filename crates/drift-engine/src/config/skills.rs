//! Skill packs, unpacked from a pinned tarball under the user's skills folder, and the per-skill switch.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::archive::{self, ArchiveError};

const SKILLS_DIR: &str = "skills";
const MARKER: &str = ".drift-pack.json";
const MAX_ARCHIVE_BYTES: usize = 32 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum SkillError {
    #[error("a pack id is letters, digits, dashes and underscores")]
    InvalidId,
    #[error("the archive holds no SKILL.md in the folders asked for")]
    NoSkills,
    #[error("not one of your skills")]
    OutsideSkillFolders,
    #[error("no such pack")]
    NoPack,
    #[error("could not {operation} {}: {source}", path.display())]
    File {
        operation: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Worker(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Config(#[from] super::plugins::PluginError),
}

fn file_error(operation: &'static str, path: &Path, source: std::io::Error) -> SkillError {
    SkillError::File {
        operation,
        path: path.to_path_buf(),
        source,
    }
}

/// What a registry entry of kind `skills` needs to be installed.
#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstallPack {
    /// Becomes the folder name: letters, digits, `-` and `_` only.
    pub id: String,
    pub name: String,
    /// A `.tar.gz` over https, as GitHub's codeload serves one.
    pub archive: String,
    /// Folders inside the archive to keep (after its top-level folder); empty keeps everything.
    #[serde(default)]
    pub subdirs: Vec<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    /// Skill folder names to keep; empty keeps every skill the archive holds.
    #[serde(default)]
    pub skills: Vec<String>,
    /// The registry source it was listed by; its token and trust apply to the archive. An empty
    /// `archive` with a repository source means the source's own repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
}

/// One skill the user has, from a pack or their own folders.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UserSkill {
    pub name: String,
    pub description: String,
    /// Its folder, absolute.
    pub path: String,
    /// The pack it came from, by id; none for the user's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<String>,
    /// In the workspace (or a parent up to its repository root) rather than the user's own folders.
    #[serde(default)]
    pub workspace: bool,
    pub enabled: bool,
    /// When true, only the user can invoke this skill; Drift cannot load it autonomously.
    #[serde(default)]
    pub explicit_only: bool,
}

/// An installed pack as the API reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Pack {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    pub archive: String,
    /// The skills it brought, by folder name.
    pub skills: Vec<String>,
    pub installed_at: i64,
}

/// What the model is told the skill is for: its `description`, then any `when_to_use`, as Claude Code
/// lists them; without a description, the body's first line.
pub(super) fn described(document: &super::frontmatter::Document) -> String {
    let description = document.field("description").or_else(|| {
        document
            .body
            .lines()
            .map(|line| line.trim().trim_start_matches('#').trim())
            .find(|line| !line.is_empty())
            .map(str::to_string)
    });

    [description, document.field("when_to_use")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn invocation(document: &super::frontmatter::Document) -> super::Invocation {
    // The value alone: front matter keeps an inline `# comment` after it.
    let set = |key: &str, value: &str| {
        document
            .field(key)
            .is_some_and(|field| field.split('#').next().unwrap_or_default().trim() == value)
    };

    super::Invocation {
        model: !set("disable-model-invocation", "true"),
        user: !set("user-invocable", "false"),
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

pub fn packs_dir() -> Result<PathBuf, SkillError> {
    Ok(super::plugins::config_dir()?.join(SKILLS_DIR))
}

/// Fetches the archive and unpacks the wanted folders under `skills/<id>`, replacing what was there.
pub async fn install(
    fetcher: &super::sources::Fetcher,
    source: Option<&super::sources::RegistrySource>,
    pack: InstallPack,
) -> Result<Pack, SkillError> {
    if !valid_id(&pack.id) {
        return Err(SkillError::InvalidId);
    }

    let bytes = archive::fetch(fetcher, source, &pack.archive, MAX_ARCHIVE_BYTES).await?;
    let dir = packs_dir()?.join(&pack.id);
    let into = dir.clone();
    let subdirs = pack.subdirs.clone();
    let wanted = pack.skills.clone();
    let skills = tokio::task::spawn_blocking(move || unpack(&bytes, &into, &subdirs, &wanted)).await??;

    let installed = Pack {
        id: pack.id,
        name: pack.name,
        source: pack.source,
        image: pack.image,
        archive: pack.archive,
        skills,
        installed_at: crate::id::now_ms(),
    };
    let marker = serde_json::to_string_pretty(&installed)?;
    std::fs::write(dir.join(MARKER), marker).map_err(|error| file_error("write", &dir, error))?;

    Ok(installed)
}

/// Writes the archive's files under `into`, keeping only `subdirs` and `wanted` skills when given; the skills it holds.
fn unpack(bytes: &[u8], into: &Path, subdirs: &[String], wanted: &[String]) -> Result<Vec<String>, SkillError> {
    let keep = |relative: &Path| kept(relative, subdirs, wanted).then(|| relative.to_path_buf());
    let plan = archive::Unpack {
        into,
        keep: &keep,
        max_file: Some(MAX_FILE_BYTES),
    };
    let staged = archive::unpack(bytes, &plan)?;
    let mut skills: Vec<String> = staged.paths.iter().filter_map(|relative| skill_of(relative)).collect();
    if skills.is_empty() {
        return Err(SkillError::NoSkills);
    }
    staged.commit(into)?;

    skills.sort();
    Ok(skills)
}

/// Inside one of `subdirs` when any are given, and inside a wanted skill's folder when any are named.
fn kept(relative: &Path, subdirs: &[String], wanted: &[String]) -> bool {
    let in_subdir = subdirs.is_empty() || subdirs.iter().any(|sub| relative.starts_with(sub.trim_matches('/')));
    let in_skill = wanted.is_empty()
        || relative
            .components()
            .any(|part| wanted.iter().any(|skill| part.as_os_str() == skill.as_str()));

    in_subdir && in_skill
}

fn skill_of(relative: &Path) -> Option<String> {
    if relative.file_name()? != "SKILL.md" {
        return None;
    }

    relative
        .parent()
        .and_then(Path::file_name)
        .map(|skill| skill.to_string_lossy().into_owned())
}

/// Every pack installed this way, by its marker.
pub fn list() -> Vec<Pack> {
    let Ok(dir) = packs_dir() else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut packs: Vec<Pack> = entries
        .flatten()
        .filter_map(|entry| std::fs::read_to_string(entry.path().join(MARKER)).ok())
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect();
    packs.sort_by(|left, right| left.name.cmp(&right.name));

    packs
}

/// The folders skills are read from, as the engine walks them: the workspace's up to its repository root, each
/// with the folder its files must stay inside, then the user's.
fn skill_dirs(workspace: Option<&Path>) -> Vec<(PathBuf, Option<PathBuf>)> {
    let home = super::home();
    let user: Vec<PathBuf> = home
        .iter()
        .flat_map(|home| super::HOME_SKILL_DIRS.map(|skills| home.join(skills)))
        .collect();
    let mut dirs: Vec<(PathBuf, Option<PathBuf>)> = workspace
        .map(|workspace| super::skill_folders(workspace, home.as_deref(), Vec::new()))
        .unwrap_or_default()
        .into_iter()
        .filter(|(dir, within)| within.is_some() && !user.contains(dir))
        .collect();
    dirs.extend(user.into_iter().map(|dir| (dir, None)));
    dirs
}

/// Every skill in the user's folders and the workspace's, each marked off when its folder is in `off`.
pub fn list_skills(workspace: Option<&Path>, off: &[PathBuf], explicit: &[PathBuf]) -> Vec<UserSkill> {
    let packs = packs_dir().unwrap_or_default();
    let mut skills = Vec::new();
    for (dir, within) in skill_dirs(workspace) {
        for file in super::skill_files(&dir, within.as_deref()) {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let folder = file.parent().unwrap_or(&dir);
            let doc = super::frontmatter::parse(&text);
            let name = doc
                .field("name")
                .unwrap_or_else(|| folder.file_name().unwrap_or_default().to_string_lossy().into_owned());
            let pack = pack_of(folder, &packs);
            skills.push(UserSkill {
                name,
                description: doc.field("description").unwrap_or_default(),
                path: folder.to_string_lossy().into_owned(),
                pack,
                workspace: within.is_some(),
                enabled: !off.contains(&crate::tool::canonical(folder)),
                explicit_only: explicit.contains(&crate::tool::canonical(folder)),
            });
        }
    }
    skills.sort_by(|left, right| left.pack.cmp(&right.pack).then(left.name.cmp(&right.name)));
    skills
}

/// The installed pack a skill folder sits in; a user's own skill beside the packs, with no marker, has none.
fn pack_of(folder: &Path, packs: &Path) -> Option<String> {
    let id = folder.strip_prefix(packs).ok()?.components().next()?.as_os_str();
    packs
        .join(id)
        .join(MARKER)
        .is_file()
        .then(|| id.to_string_lossy().into_owned())
}

/// The skill folder the switch names, as the engine compares it; only a folder under a skill folder of the user's or the workspace's.
pub fn skill_folder(folder: &str, workspace: Option<&Path>) -> Result<PathBuf, SkillError> {
    let folder = Path::new(folder);
    let allowed = skill_dirs(workspace).iter().any(|(dir, _)| folder.starts_with(dir));
    if !allowed || folder.components().any(|part| matches!(part, Component::ParentDir)) {
        return Err(SkillError::OutsideSkillFolders);
    }
    Ok(crate::tool::canonical(folder))
}

pub fn remove(id: &str) -> Result<(), SkillError> {
    if !valid_id(id) {
        return Err(SkillError::NoPack);
    }
    let dir = packs_dir()?.join(id);
    if !dir.join(MARKER).is_file() {
        return Err(SkillError::NoPack);
    }
    std::fs::remove_dir_all(&dir).map_err(|error| file_error("remove", &dir, error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn archive(files: &[(&str, &str)]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        for (path, text) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(text.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, path, text.as_bytes()).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn a_workspaces_own_skills_list_beside_the_users_and_a_switch_never_touches_their_files() {
        let root = crate::platform::temp::test_run().join(format!("drift-skill-list-{}", crate::random_hex(4)));
        let ws = root.join("ws");
        std::fs::create_dir_all(ws.join(".drift/skills/triage")).unwrap();
        std::fs::write(
            ws.join(".drift/skills/triage/SKILL.md"),
            "---
name: triage
description: Sorts new issues.
---
body",
        )
        .unwrap();
        std::fs::create_dir_all(ws.join(".claude/skills/plain")).unwrap();
        std::fs::write(
            ws.join(".claude/skills/plain/SKILL.md"),
            "---\nname: plain\n---\nbody",
        )
        .unwrap();
        let listed = list_skills(Some(&ws), &[], &[]);
        let names: Vec<(&str, bool, bool)> = listed
            .iter()
            .map(|skill| (skill.name.as_str(), skill.workspace, skill.enabled))
            .collect();
        assert_eq!(
            names,
            vec![("plain", true, true), ("triage", true, true)],
            "both layouts, the folder name standing in for a missing one"
        );
        assert_eq!(listed[1].description, "Sorts new issues.");
        let explicit = skill_folder(&listed[0].path, Some(&ws)).unwrap();
        assert!(list_skills(Some(&ws), &[], std::slice::from_ref(&explicit))[0].explicit_only);
        let explicit_config = crate::config::Config::load_from(&ws, None, &[], &[], std::slice::from_ref(&explicit));
        let skill = explicit_config.skill("plain").expect("explicit skill remains installed");
        assert!(!skill.invocation.model && skill.invocation.user, "only explicit slash invocation remains");
        let off = skill_folder(&listed[1].path, Some(&ws)).unwrap();
        assert_eq!(
            list_skills(Some(&ws), std::slice::from_ref(&off), &[])
                .iter()
                .map(|skill| skill.enabled)
                .collect::<Vec<_>>(),
            vec![true, false]
        );
        assert!(
            ws.join(".drift/skills/triage/SKILL.md").is_file(),
            "the skill's own file is left as it is"
        );
        let config = crate::config::Config::load_skipping(&ws, std::slice::from_ref(&off));
        assert!(
            config.skill("triage").is_none() && config.commands.iter().all(|command| command.name != "triage"),
            "off, the model and the slash menu never see it"
        );
        assert!(config.skill("plain").is_some());
        assert!(
            skill_folder(&root.join("elsewhere").to_string_lossy(), Some(&ws)).is_err(),
            "only a skill folder may be switched"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_skill_beside_the_packs_is_the_users_own_unless_its_folder_has_a_pack_marker() {
        let packs = crate::platform::temp::test_run().join(format!("drift-pack-of-{}", crate::random_hex(4)));
        std::fs::create_dir_all(packs.join("unslop")).unwrap();
        std::fs::create_dir_all(packs.join("kit/skills/a")).unwrap();
        std::fs::write(packs.join("kit").join(MARKER), "{}").unwrap();
        assert_eq!(pack_of(&packs.join("unslop"), &packs), None);
        assert_eq!(pack_of(&packs.join("kit/skills/a"), &packs), Some("kit".to_owned()));
        assert_eq!(pack_of(&packs.join("kit/skills/a"), Path::new("")), None);
        let _ = std::fs::remove_dir_all(&packs);
    }

    #[test]
    fn only_the_asked_folders_land_the_top_folder_is_stripped_and_escapes_are_dropped() {
        let into = crate::platform::temp::test_run().join(format!("drift-pack-{}", crate::random_hex(4)));
        let bytes = archive(&[
            ("repo-main/README.md", "# hi"),
            ("repo-main/skills/grill-me/SKILL.md", "---\nname: grill-me\n---\nask"),
            ("repo-main/skills/grill-me/notes.md", "n"),
            ("repo-main/docs/other/SKILL.md", "not asked for"),
        ]);
        let skills = unpack(&bytes, &into, &["skills".to_owned()], &[]).unwrap();
        assert_eq!(skills, vec!["grill-me".to_owned()]);
        assert!(into.join("skills/grill-me/SKILL.md").is_file());
        assert!(into.join("skills/grill-me/notes.md").is_file());
        assert!(!into.join("README.md").exists() && !into.join("docs").exists());
        assert_eq!(
            archive::without_top_folder(Path::new("repo-main/skills/../../escape.md")),
            None,
            "a climbing path is dropped"
        );
        assert_eq!(
            archive::without_top_folder(Path::new("repo-main")),
            None,
            "the top folder itself is nothing"
        );
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(b"junk").unwrap();
        assert!(unpack(&gz.finish().unwrap(), &into, &[], &[]).is_err());
        let bytes = archive(&[
            ("r/skills/a/SKILL.md", "a"),
            ("r/skills/b/SKILL.md", "b"),
            ("r/skills/b/extra.md", "e"),
        ]);
        assert_eq!(
            unpack(&bytes, &into, &[], &["b".to_owned()]).unwrap(),
            vec!["b".to_owned()],
            "only the wanted skill lands"
        );
        assert!(!into.join("skills/a").exists() && into.join("skills/b/extra.md").is_file());
        let _ = std::fs::remove_dir_all(&into);
    }
}
