//! The user's own agent files in `~/.config/drift/agents`, which Settings writes and removes.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use utoipa::ToSchema;

use super::AgentKind;

/// A prompt longer than this is refused; it is sent with every turn the agent runs.
const MAX_PROMPT_BYTES: usize = 64 * 1024;
const MAX_NAME_CHARS: usize = 64;

#[derive(Debug, thiserror::Error)]
pub enum AgentFileError {
    #[error("an agent name is lowercase letters, digits, dashes and underscores, starting with a letter or digit")]
    InvalidName,
    #[error("an agent runs conversations (primary), takes tasks (subagent), or both (all)")]
    InvalidKind,
    #[error("an agent prompt holds at most {} KB", MAX_PROMPT_BYTES / 1024)]
    TooLong,
    #[error("agent {0} already exists")]
    Exists(String),
    #[error("Drift needs agent {0} for {0}s; it cannot be turned off")]
    Required(String),
    #[error("there is no file for agent {0} in ~/.config/drift/agents")]
    Missing(String),
    #[error("no home directory")]
    NoHome,
    #[error("could not {operation} {}: {source}", path.display())]
    Io {
        operation: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct NewAgent {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub kind: AgentKind,
    #[serde(default)]
    pub prompt: String,
}

fn agents_dir() -> Result<PathBuf, AgentFileError> {
    super::home()
        .map(|home| home.join(".config/drift/agents"))
        .ok_or(AgentFileError::NoHome)
}

/// Writes a new agent's file; a name already taken by a file of the user's or a built-in agent is refused.
pub fn create(agent: &NewAgent) -> Result<PathBuf, AgentFileError> {
    create_in(&agents_dir()?, agent)
}

/// Turns a built-in or bundle agent off with a file of `disable: true`; delete that file to turn it on again.
pub fn disable(name: &str) -> Result<PathBuf, AgentFileError> {
    disable_in(&agents_dir()?, name)
}

/// Removes the user's file for `name`: their own agent, their replacement of another, or a file turning one off.
pub fn delete(name: &str) -> Result<(), AgentFileError> {
    delete_in(&agents_dir()?, name)
}

fn create_in(dir: &Path, agent: &NewAgent) -> Result<PathBuf, AgentFileError> {
    let name = valid_name(&agent.name)?;
    let mode = match agent.kind {
        AgentKind::Primary => "primary",
        AgentKind::Subagent => "subagent",
        AgentKind::All => "all",
        AgentKind::Action => return Err(AgentFileError::InvalidKind),
    };
    if agent.prompt.len() > MAX_PROMPT_BYTES {
        return Err(AgentFileError::TooLong);
    }
    if super::builtin_agents().iter().any(|builtin| builtin.name == name) {
        return Err(AgentFileError::Exists(name.into()));
    }

    let description = agent.description.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = format!(
        "---\ndescription: {description}\nmode: {mode}\n---\n\n{}\n",
        agent.prompt.trim()
    );
    write_new(dir, name, &text)
}

fn disable_in(dir: &Path, name: &str) -> Result<PathBuf, AgentFileError> {
    let name = valid_name(name)?;
    let action = super::builtin_agents()
        .iter()
        .any(|builtin| builtin.name == name && builtin.kind == AgentKind::Action);
    if action {
        return Err(AgentFileError::Required(name.into()));
    }

    write_new(dir, name, "---\ndisable: true\n---\n")
}

fn delete_in(dir: &Path, name: &str) -> Result<(), AgentFileError> {
    let path = dir.join(format!("{}.md", valid_name(name)?));
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(AgentFileError::Missing(name.into())),
        Err(source) => Err(AgentFileError::Io {
            operation: "remove",
            path,
            source,
        }),
    }
}

fn valid_name(name: &str) -> Result<&str, AgentFileError> {
    let mut chars = name.chars();
    let first = chars
        .next()
        .is_some_and(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit());
    let rest = chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_');
    if first && rest && name.len() <= MAX_NAME_CHARS {
        Ok(name)
    } else {
        Err(AgentFileError::InvalidName)
    }
}

/// Creates `<name>.md` only when no file has that name, so a file of the user's is never overwritten.
fn write_new(dir: &Path, name: &str, text: &str) -> Result<PathBuf, AgentFileError> {
    use std::io::Write;

    let io = |operation, path: &Path| {
        let path = path.to_path_buf();
        move |source| AgentFileError::Io {
            operation,
            path,
            source,
        }
    };
    std::fs::create_dir_all(dir).map_err(io("create", dir))?;
    let path = dir.join(format!("{name}.md"));
    let mut file = match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(AgentFileError::Exists(name.into()));
        }
        Err(source) => return Err(io("create", &path)(source)),
    };
    file.write_all(text.as_bytes()).map_err(io("write", &path))?;

    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AgentSource, Config, DisabledAgent};

    fn new_agent(name: &str, kind: AgentKind) -> NewAgent {
        NewAgent {
            name: name.into(),
            description: "Checks\nthings: carefully".into(),
            kind,
            prompt: "- Read first.\n".into(),
        }
    }

    #[test]
    fn settings_writes_agents_the_loader_reads_and_turns_built_ins_off_and_on() {
        let root = crate::platform::temp::test_run().join(format!("drift-agent-files-{}", crate::random_hex(4)));
        let workspace = root.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let dir = root.join(".config/drift/agents");
        let load = || Config::load_with_home(&workspace, Some(&root));

        create_in(&dir, &new_agent("checker", AgentKind::Subagent)).unwrap();
        let config = load();
        let checker = config.agent("checker").unwrap();
        assert_eq!(
            (
                checker.kind,
                checker.source,
                checker.description.as_str(),
                checker.prompt.as_str()
            ),
            (
                AgentKind::Subagent,
                AgentSource::User,
                "Checks things: carefully",
                "- Read first."
            )
        );

        disable_in(&dir, "explore").unwrap();
        let config = load();
        assert!(config.agent("explore").is_none());
        assert_eq!(
            config.disabled_agents,
            [DisabledAgent {
                name: "explore".into(),
                source: AgentSource::User
            }]
        );

        delete_in(&dir, "explore").unwrap();
        delete_in(&dir, "checker").unwrap();
        let config = load();
        assert_eq!(config.agent("explore").unwrap().source, AgentSource::Builtin);
        assert!(config.agent("checker").is_none() && config.disabled_agents.is_empty());

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn taken_names_bad_names_actions_and_missing_files_are_refused() {
        let dir = crate::platform::temp::test_run().join(format!("drift-agent-refused-{}", crate::random_hex(4)));
        create_in(&dir, &new_agent("checker", AgentKind::Subagent)).unwrap();
        let created = |name: &str, kind| create_in(&dir, &new_agent(name, kind));

        assert!(matches!(
            created("checker", AgentKind::All),
            Err(AgentFileError::Exists(_))
        ));
        assert!(matches!(
            created("plan", AgentKind::All),
            Err(AgentFileError::Exists(_))
        ));
        assert!(matches!(
            created("../x", AgentKind::All),
            Err(AgentFileError::InvalidName)
        ));
        assert!(matches!(
            created("x", AgentKind::Action),
            Err(AgentFileError::InvalidKind)
        ));
        assert!(matches!(disable_in(&dir, "title"), Err(AgentFileError::Required(_))));
        assert!(matches!(disable_in(&dir, "checker"), Err(AgentFileError::Exists(_))));
        assert!(matches!(delete_in(&dir, "gone"), Err(AgentFileError::Missing(_))));

        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_workspace_agent_after_a_users_disable_brings_it_back() {
        let root = crate::platform::temp::test_run().join(format!("drift-agent-redefine-{}", crate::random_hex(4)));
        let workspace = root.join("ws");
        disable_in(&root.join(".config/drift/agents"), "general").unwrap();
        std::fs::create_dir_all(workspace.join(".drift/agents")).unwrap();
        std::fs::write(
            workspace.join(".drift/agents/general.md"),
            "---\nmode: subagent\n---\nMine.",
        )
        .unwrap();

        let config = Config::load_with_home(&workspace, Some(&root));
        assert_eq!(config.agent("general").unwrap().source, AgentSource::Workspace);
        assert!(config.disabled_agents.is_empty());

        std::fs::remove_dir_all(root).ok();
    }
}
