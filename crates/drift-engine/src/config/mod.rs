//! What a workspace tells the engine: drift.json, agents, commands, skills and instruction files.

mod agent;
mod archive;
mod arguments;
pub mod bundles;
mod command;
mod discovery;
mod engine;
mod file;
mod frontmatter;
pub mod jsonc;
mod overrides;
pub mod plugins;
mod project_commands;
pub mod references;
pub mod skills;
pub mod sources;
mod user;

#[cfg(test)]
mod errors_tests;
#[cfg(test)]
mod tests;

pub use agent::{Agent, AgentError, AgentKind, CacheTtl};
pub use command::{Command, highest_placeholder, split_arguments};
pub(crate) use discovery::{HOME_SKILL_DIRS, skill_files, skill_folders};
pub use discovery::{body, clip, home, in_repository, is_instruction_file, nested_instructions};
pub use engine::RegistryError;
pub use file::{
    CheckConfig, File, FormatterConfig, Limits, LimitsFile, LspConfig, ProviderConfig, ProviderModel, RouteTimeouts,
    WorktreeFile,
};
pub use overrides::{AgentOverride, ModelPin};
pub use user::{
    custom_providers, remove_custom_provider, set_custom_provider, set_local_server, set_lsp_enabled, user_lsp,
    user_plugins, user_providers,
};

use crate::permission::{Decision, Policy, Rule};
use crate::session::types::ModelRef;
use discovery::{
    ancestors_to_repo_root, confined, instruction_file, instruction_files, markdown_files, relative_entry,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use utoipa::ToSchema;

pub const FILE: &str = "drift.json";
const DIR: &str = ".drift";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// Directory holding SKILL.md and whatever it references.
    pub path: String,
    /// SKILL.md's body as it was when the config was read, so a turn loads the skill it was offered.
    #[serde(skip)]
    pub instructions: String,
    /// Front matter `argument-hint`.
    #[serde(skip)]
    pub argument_hint: Option<String>,
    /// Set for a skill the engine ships, whose instructions it renders per call rather than reading a folder.
    #[serde(skip)]
    pub builtin: Option<Builtin>,
    /// Who may invoke it, from front matter `disable-model-invocation` and `user-invocable`.
    #[serde(skip)]
    pub invocation: Invocation,
}

/// Claude Code's invocation control: a skill only the user runs, or only the model loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invocation {
    /// Listed to the model and loadable by it; `disable-model-invocation: true` clears it.
    pub model: bool,
    /// A slash command of its own; `user-invocable: false` clears it.
    pub user: bool,
}

impl Default for Invocation {
    fn default() -> Self {
        Self {
            model: true,
            user: true,
        }
    }
}

/// The engine's own skills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    /// `/review`, rendered by [`crate::code_review`].
    Review,
    /// `/audit`, rendered by [`crate::code_review::audit`].
    Audit,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Instruction {
    pub name: String,
    pub text: String,
}

/// Everything resolved for one workspace: home config first, project config over it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub model: Option<ModelRef>,
    /// What drift.json names as `defaultAgent`; [`Config::default_agent`] checks it can run a conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_agent: Option<String>,
    pub permissions: Vec<Rule>,
    /// The project drift.json's allow rules, which rank below every rule of the user's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_allows: Vec<Rule>,
    pub agents: Vec<Agent>,
    pub commands: Vec<Command>,
    pub skills: Vec<Skill>,
    pub instructions: Vec<Instruction>,
    pub formatters: BTreeMap<String, FormatterConfig>,
    pub checks: BTreeMap<String, CheckConfig>,
    pub lsp: BTreeMap<String, LspConfig>,
    /// Formatters and checks whose command the project's own drift.json sets, as `formatter:<name>` or `check:<name>`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    pub project_commands: std::collections::BTreeSet<String>,
    pub limits: Limits,
    pub timeouts: BTreeMap<String, RouteTimeouts>,
    /// Named folders and repositories outside the workspace, the user's before the project's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<references::Reference>,
    /// `browser`: the project's engine, address, sign-in and notes for the browser tool.
    #[serde(default)]
    pub browser: crate::browser::BrowserProject,
    /// `worktree.setup`: commands run in a new worktree, each asking like `bash`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worktree_setup: Vec<String>,
    /// Config files that could not be read; a turn refuses to start rather than run without their rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    /// Settings read but not applied (an agent's sampling fields); nothing is refused for them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The `skillPaths` the files list, resolved, each with the project folder it must stay inside; read once the
    /// files are applied.
    #[serde(skip)]
    skill_paths: Vec<(PathBuf, Option<PathBuf>)>,
    /// Folders of programs the shell finds after its own PATH: the `bin/` of each bundle whose programs are on.
    #[serde(skip)]
    pub programs: Vec<PathBuf>,
}

impl Config {
    /// A route's time limits: its defaults with whatever drift.json sets for it.
    pub fn route_timeouts(&self, provider: &str) -> crate::llm::http::Timeouts {
        let mut timeouts = crate::llm::http::Timeouts::for_route(provider);
        if let Some(configured) = self.timeouts.get(provider) {
            if let Some(seconds) = configured.headers_seconds.filter(|seconds| *seconds > 0) {
                timeouts.headers = std::time::Duration::from_secs(seconds);
            }
            if let Some(seconds) = configured.idle_seconds.filter(|seconds| *seconds > 0) {
                timeouts.idle = std::time::Duration::from_secs(seconds);
            }
        }

        timeouts
    }

    pub fn load(workspace: &Path) -> Self {
        Self::load_with_home(workspace, home().as_deref())
    }

    /// As [`Self::load`], leaving out the skills in folders the user switched off.
    pub fn load_skipping(workspace: &Path, off: &[PathBuf]) -> Self {
        Self::load_from(workspace, home().as_deref(), off, &[], &[])
    }

    /// As [`Self::load_skipping`], with the bundles that are on: their agents and commands under the user's
    /// and the workspace's own, their skills after every other skill folder.
    pub fn load_with(workspace: &Path, off: &[PathBuf], bundles: &[bundles::Active]) -> Self {
        Self::load_from(workspace, home().as_deref(), off, bundles, &[])
    }

    /// As [`Self::load_with`], also keeping autonomous skill invocation opt-in by folder.
    pub fn load_with_skill_modes(
        workspace: &Path,
        off: &[PathBuf],
        bundles: &[bundles::Active],
        explicit: &[PathBuf],
    ) -> Self {
        Self::load_from(workspace, home().as_deref(), off, bundles, explicit)
    }

    pub fn load_with_home(workspace: &Path, home: Option<&Path>) -> Self {
        Self::load_from(workspace, home, &[], &[], &[])
    }

    fn load_from(
        workspace: &Path,
        home: Option<&Path>,
        off: &[PathBuf],
        bundles: &[bundles::Active],
        explicit_skills: &[PathBuf],
    ) -> Self {
        let mut config = Self {
            agents: builtin_agents(),
            programs: bundles.iter().filter_map(bundles::Active::programs).collect(),
            ..Self::default()
        };
        for bundle in bundles {
            config.apply_bundle(bundle);
        }
        let mut roots = Vec::new();
        if let Some(home) = home {
            roots.push(home.join(".config").join("drift"));
        }
        roots.push(workspace.to_path_buf());

        for root in &roots {
            let project = root == workspace;
            config.apply_file(root, project, home);
            // Workspace definitions live under .drift, kept inside it; home ones sit beside the user's drift.json.
            if project {
                config.apply_dir(&root.join(DIR), Some(root));
            } else {
                config.apply_dir(root, None);
            }
        }

        let listed = std::mem::take(&mut config.skill_paths);
        for (directory, within) in skill_folders(workspace, home, listed) {
            config.add_skills(&directory, within.as_deref(), off);
        }
        for bundle in bundles {
            config.add_bundle_skills(bundle);
        }
        for skill in &mut config.skills {
            if explicit_skills.contains(&crate::tool::canonical(Path::new(&skill.path))) {
                skill.invocation.model = false;
            }
        }
        config.add_builtin_skills();
        config.add_skill_commands();
        config.add_instructions(workspace, home);

        config
    }

    /// The engine's skills, each unless a skill or command of the user's, the project's or a bundle's has its name.
    fn add_builtin_skills(&mut self) {
        for builtin in [crate::code_review::skill(), crate::code_review::audit::skill()] {
            let taken = self.skills.iter().any(|skill| skill.name == builtin.name)
                || self.commands.iter().any(|command| command.name == builtin.name);
            if !taken {
                self.skills.push(builtin);
            }
        }
    }

    /// Each skill is a command unless one already has its name. A command that calls exactly one skill
    /// (`skill({ name: "design" })`, under any name) offers that skill's choices with its own template.
    fn add_skill_commands(&mut self) {
        for command in self.commands.iter_mut().filter(|command| command.server.is_none()) {
            let referenced = arguments::referenced_skill(&command.template);
            if let Some(skill) = referenced.and_then(|name| self.skills.iter().find(|skill| skill.name == name)) {
                command.document(skill);
            }
        }

        for skill in self.skills.iter().filter(|skill| skill.invocation.user) {
            if self.commands.iter().any(|command| command.name == skill.name) {
                continue;
            }

            let mut command = Command::new(
                skill.name.clone(),
                skill.description.clone(),
                skill.instructions.clone(),
            );
            command.skill = Some(skill.name.clone());
            command.document(skill);
            self.commands.push(command);
        }
    }

    pub fn policy(&self) -> Policy {
        Policy {
            rules: self.permissions.clone(),
            after_global: self.project_allows.clone(),
        }
    }

    /// An agent's rules, from its file or Settings, are kept as written and resolve as in opencode: the last match wins.
    pub fn agent_policy(&self, agent: &str) -> Policy {
        let rules = self
            .agent(agent)
            .map(|agent| agent.permissions.iter().rev().cloned().collect())
            .unwrap_or_default();

        Policy {
            rules,
            ..Policy::default()
        }
    }

    pub fn agent(&self, name: &str) -> Option<&Agent> {
        self.agents.iter().find(|agent| agent.name == name)
    }

    /// The agent a new session runs as: drift.json's `defaultAgent` when it names one that runs
    /// conversations, else `build`, else (`build` disabled) the first visible one that does, as opencode falls back.
    pub fn default_agent(&self) -> &str {
        let runs = |agent: &&Agent| agent.kind.runs_conversations() && agent.problem.is_none();
        let named = self
            .default_agent
            .as_deref()
            .and_then(|name| self.agent(name))
            .filter(runs);
        let fallback = || {
            self.agent("build")
                .filter(runs)
                .or_else(|| self.agents.iter().filter(|agent| !agent.hidden).find(runs))
        };

        named.or_else(fallback).map_or("build", |agent| agent.name.as_str())
    }

    /// The model an agent is pinned to, if any; unpinned agents inherit from whatever runs them.
    pub fn agent_model(&self, name: &str) -> Option<ModelRef> {
        self.agent(name).and_then(|agent| agent.model.clone())
    }

    pub fn skill(&self, name: &str) -> Option<&Skill> {
        self.skills.iter().find(|skill| skill.name == name)
    }

    fn apply_file(&mut self, root: &Path, project: bool, home: Option<&Path>) {
        let path = root.join(FILE);
        if project && !confined(root, &path) {
            return self.unreadable(&path, "it links outside the project");
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => return self.unreadable(&path, &error.to_string()),
        };
        let file = match serde_json::from_str::<File>(&jsonc::strip(&text)) {
            Ok(file) => file,
            Err(error) => return self.unreadable(&path, &error.to_string()),
        };

        let resolve = |listed: &String| match (listed.strip_prefix("~/"), home) {
            (Some(relative), Some(home)) => home.join(relative),
            _ => root.join(listed),
        };
        self.apply_references(&file.references, |listed| resolve(&listed.to_string()), project);
        self.apply_listed(root, project, &file, resolve);
        if file.model.is_some() {
            self.model = file.model;
        }
        if file.default_agent.is_some() {
            self.default_agent = file.default_agent;
        }
        // Project deny and ask rules precede the user's so they win; its allows never overrule the user.
        let (allows, mut rules): (Vec<Rule>, Vec<Rule>) = file
            .permissions
            .into_iter()
            .partition(|rule| project && rule.decision == Decision::Allow);
        rules.append(&mut self.permissions);
        self.permissions = rules;
        self.project_allows.extend(allows);

        if project {
            self.note_project_commands(&file.formatters, &file.checks);
        }
        self.formatters.extend(file.formatters);
        self.checks.extend(file.checks);
        self.apply_lsp(file.lsp, project);
        self.timeouts = merge_timeouts(std::mem::take(&mut self.timeouts), file.timeouts);
        if let Some(setup) = file.worktree.setup {
            self.worktree_setup = setup;
        }
        if let Some(browser) = file.browser {
            self.browser = browser;
        }
        self.limits.repeats = file.limits.repeats.unwrap_or(self.limits.repeats).max(2);
        self.limits.polls = file.limits.polls.unwrap_or(self.limits.polls).max(2);
    }

    /// The `instructions` and `skillPaths` a file lists. A project's file (committed by others) may only name files
    /// inside its own folder, by relative paths checked before anything is opened, and never secrets.
    fn apply_listed(&mut self, root: &Path, project: bool, file: &File, resolve: impl Fn(&String) -> PathBuf) {
        let allowed = |kind: &str, listed: Option<&str>, path: &Path| {
            let relative = listed.is_none_or(|listed| relative_entry(Path::new(listed)));
            let kept = !project || (relative && confined(root, path));
            if !kept {
                eprintln!(
                    "drift.json {kind}: {} is outside the project or a secret; ignored",
                    path.display()
                );
            }
            kept
        };
        for listed in &file.instructions {
            let resolved = resolve(listed);
            if allowed("instructions", Some(listed), &resolved) {
                self.add_listed_instructions(listed, &resolved, |path| allowed("instructions", None, path));
            }
        }
        for listed in &file.skill_paths {
            let path = resolve(listed);
            if allowed("skillPaths", Some(listed), &path) {
                self.skill_paths.push((path, project.then(|| root.to_path_buf())));
            }
        }
    }

    /// The files an `instructions` entry names that `allowed` lets in, each checked again once a glob is expanded.
    fn add_listed_instructions(&mut self, listed: &str, resolved: &Path, allowed: impl Fn(&Path) -> bool) {
        for (name, path) in instruction_files(listed, resolved) {
            if !allowed(&path) {
                continue;
            }
            if let Ok(text) = crate::tool::encoding::read_to_string(&path) {
                self.instructions.push(Instruction {
                    name,
                    text: clip(&text),
                });
            }
        }
    }

    fn unreadable(&mut self, path: &Path, error: &str) {
        self.problems.push(format!(
            "{} could not be read ({error}), so none of its settings or permission rules apply; fix it to carry on",
            path.display()
        ));
    }

    /// A language server starts on its own when a file it handles is written, so a project's file
    /// (committed by others) may turn one off but never name a program to run; that is noted, not applied.
    fn apply_lsp(&mut self, servers: BTreeMap<String, LspConfig>, project: bool) {
        for (name, server) in servers {
            match server {
                LspConfig::Custom { .. } if project => {
                    let warning = format!(
                        concat!(
                            "lsp {}: a project's drift.json can only turn a language server off; ",
                            "set its command in ~/.config/drift/drift.json"
                        ),
                        name
                    );
                    self.warnings.push(warning);
                }
                server => {
                    self.lsp.insert(name, server);
                }
            }
        }
    }

    /// A file named after an action customises that action; otherwise `mode` decides, then the agent it
    /// replaces, then `all`, as opencode reads a user's agent.
    fn workspace_kind(&self, name: &str, mode: Option<&str>) -> AgentKind {
        match self.agent(name).map(|existing| existing.kind) {
            Some(AgentKind::Action) => AgentKind::Action,
            Some(existing) if mode.is_none() => existing,
            _ => AgentKind::from_mode(mode),
        }
    }

    fn apply_dir(&mut self, dir: &Path, within: Option<&Path>) {
        for (name, document) in markdown_files(&dir.join("agents"), within) {
            self.apply_agent(name, document);
        }

        for (name, document) in markdown_files(&dir.join("commands"), within) {
            self.apply_command(name, document);
        }
    }

    fn apply_command(&mut self, name: String, document: frontmatter::Document) {
        self.commands.retain(|command| command.name != name);
        let mut command = Command::new(
            name,
            document.field("description").unwrap_or_default(),
            document.body.trim().into(),
        );
        command.agent = document.field("agent");
        command.model = document.field("model").and_then(|model| parse_model(&model));
        command.subtask = document.field("subtask").and_then(|value| value.parse().ok());
        command.arguments = (1..=highest_placeholder(&command.template))
            .filter(|number| command.template.contains(&format!("${number}")))
            .map(|number| format!("arg{number}"))
            .collect();
        self.commands.push(command);
    }

    /// A bundle's agents and commands that are on, before the user's and the workspace's own replace any of them.
    fn apply_bundle(&mut self, bundle: &bundles::Active) {
        for item in bundle.agents() {
            if let Some(text) = bundle.text(&item.path) {
                self.apply_agent(item.name.clone(), frontmatter::parse(&text));
            }
        }
        for item in bundle.commands() {
            if let Some(text) = bundle.text(&item.path) {
                self.apply_command(item.name.clone(), frontmatter::parse(&text));
            }
        }
    }

    /// A bundle's skills that are on, unless a skill nearer the workspace or the user's own has the name.
    fn add_bundle_skills(&mut self, bundle: &bundles::Active) {
        for item in bundle.skills() {
            let Some(text) = bundle.text(&item.path.join("SKILL.md")) else {
                continue;
            };
            if self.skills.iter().any(|skill| skill.name == item.name) {
                continue;
            }

            let document = frontmatter::parse(&text);
            let argument_hint = document.field("argument-hint").filter(|hint| !hint.trim().is_empty());
            let described = skills::described(&document);
            self.skills.push(Skill {
                name: item.name.clone(),
                description: if described.is_empty() {
                    item.description.clone()
                } else {
                    described
                },
                path: item.path.to_string_lossy().into_owned(),
                instructions: body(&text),
                argument_hint,
                builtin: None,
                invocation: skills::invocation(&document),
            });
        }
    }

    fn apply_agent(&mut self, name: String, document: frontmatter::Document) {
        // Engine actions cannot be disabled because title generation and compaction depend on them.
        if document.field("disable").is_some_and(|value| value.trim() == "true") {
            if self.agent(&name).is_some_and(|agent| agent.kind == AgentKind::Action) {
                self.warnings
                    .push(format!("agent {name}: disable ignored; Drift needs it for {name}s"));
            } else {
                self.agents.retain(|agent| agent.name != name);
            }
            return;
        }

        let ignored: Vec<&str> = ["temperature", "top_p", "topP", "options", "provider_options"]
            .into_iter()
            .filter(|key| document.fields.contains_key(*key))
            .collect();
        if !ignored.is_empty() {
            self.warnings.push(format!(
                "agent {name}: {} ignored; Drift uses the model's own sampling",
                ignored.join(", ")
            ));
        }

        let (permissions, problem) = match document.permissions() {
            Ok(rules) => (rules, None),
            Err(error) => (Vec::new(), Some(error.to_string())),
        };
        let agent = Agent {
            description: document.field("description").unwrap_or_default(),
            prompt: document.body.trim().into(),
            model: document.field("model").and_then(|model| parse_model(&model)),
            tools: agent_tools(&document),
            builtin: false,
            kind: self.workspace_kind(&name, document.field("mode").as_deref()),
            background: document.field("background").and_then(|value| value.trim().parse().ok()),
            read_only: document.field("read_only").is_some_and(|value| value.trim() == "true"),
            name: name.clone(),
            permissions,
            variant: document.field("variant"),
            cache_ttl: self.agent_cache_ttl(&name, &document),
            problem,
            hidden: document.field("hidden").is_some_and(|value| value.trim() == "true"),
        };

        self.agents.retain(|agent| agent.name != name);
        self.agents.push(agent);
    }

    fn agent_cache_ttl(&mut self, name: &str, document: &frontmatter::Document) -> Option<CacheTtl> {
        let text = document.field("cacheTtl")?;
        let ttl = CacheTtl::parse(&text);
        if ttl.is_none() {
            self.warnings
                .push(format!("agent {name}: cacheTtl is 5m, 1h or auto, not `{text}`"));
        }

        ttl
    }

    /// Every `SKILL.md` under `dir`, at any depth up to [`discovery::SKILL_DEPTH`], kept inside `within` for a
    /// project's folder; a name already found nearer wins.
    fn add_skills(&mut self, dir: &Path, within: Option<&Path>, off: &[PathBuf]) {
        for path in skill_files(dir, within) {
            let folder = path.parent().unwrap_or(dir);
            if off.contains(&crate::tool::canonical(folder)) {
                continue;
            }
            let Ok(text) = crate::tool::encoding::read_to_string(&path) else {
                continue;
            };
            let document = frontmatter::parse(&text);
            let name = document
                .field("name")
                .unwrap_or_else(|| folder.file_name().unwrap_or_default().to_string_lossy().into_owned());
            if self.skills.iter().any(|skill| skill.name == name) {
                continue;
            }

            let instructions = body(&text);
            let argument_hint = document.field("argument-hint").filter(|hint| !hint.trim().is_empty());
            self.skills.push(Skill {
                name,
                description: skills::described(&document),
                path: folder.to_string_lossy().into_owned(),
                instructions,
                argument_hint,
                builtin: None,
                invocation: skills::invocation(&document),
            });
        }
    }

    /// The user's own file, then each directory's from the repository root down to the workspace,
    /// before what drift.json lists: general rules first, the most specific last.
    fn add_instructions(&mut self, workspace: &Path, home: Option<&Path>) {
        let mut found = Vec::new();
        if let Some(home) = home {
            let global = [
                (home.join(".config/drift/AGENTS.md"), "~/.config/drift/AGENTS.md"),
                (home.join(".claude/CLAUDE.md"), "~/.claude/CLAUDE.md"),
            ];
            if let Some((text, name)) = global.iter().find_map(|(path, name)| {
                crate::tool::encoding::read_to_string(path)
                    .ok()
                    .map(|text| (text, *name))
            }) {
                found.push(Instruction {
                    name: name.into(),
                    text: clip(&text),
                });
            }
        }

        let chain = ancestors_to_repo_root(workspace);
        let top = chain.last().map_or(workspace, PathBuf::as_path);
        for (depth, dir) in chain.iter().enumerate().rev() {
            if let Some((name, text)) = instruction_file(dir, top) {
                let shown = format!("{}{name}", "../".repeat(depth));
                found.push(Instruction {
                    name: shown,
                    text: clip(&text),
                });
            }
        }

        found.append(&mut self.instructions);
        self.instructions = found;
    }
}

/// An agent file's tools. An explicit empty list (`tools: []`) means none, written `!*`; leaving
/// the field out, or an empty map (`tools: {}`), means every tool.
fn agent_tools(document: &frontmatter::Document) -> Vec<String> {
    let tools = document.list("tools").unwrap_or_default();
    let empty_list = document.field("tools").is_some_and(|raw| raw.replace(' ', "") == "[]");
    if tools.is_empty() && empty_list {
        return vec!["!*".into()];
    }

    tools
}

fn builtin_agents() -> Vec<Agent> {
    let agent = |name: &str, description: &str, prompt: &str, tools: &[&str], kind| Agent {
        name: name.into(),
        description: description.into(),
        prompt: prompt.trim().into(),
        model: None,
        tools: tools.iter().map(ToString::to_string).collect(),
        builtin: true,
        kind,
        background: None,
        read_only: false,
        permissions: Vec::new(),
        variant: None,
        cache_ttl: None,
        problem: None,
        hidden: false,
    };
    let read_only = |agent: Agent| Agent {
        read_only: true,
        ..agent
    };

    vec![
        agent("build", "Reads, edits and runs code.", "", &[], AgentKind::Primary),
        // Plan keeps build's tools to preserve the cached prefix, but refuses mutating calls.
        read_only(agent(
            "plan",
            "Explores and proposes; changes nothing.",
            include_str!("prompts/plan.txt"),
            &[],
            AgentKind::Primary,
        )),
        agent(
            "general",
            "General-purpose subagent for multi-step work: researching, and making changes. The default for task.",
            include_str!("prompts/general.txt"),
            &[],
            AgentKind::Subagent,
        ),
        read_only(agent(
            "explore",
            "Fast read-only subagent for finding files and code and answering questions about a codebase. Say how thorough to be: quick, medium or very thorough.",
            include_str!("prompts/explore.txt"),
            &["read", "glob", "grep", "bash", "webfetch", "websearch", "skill"],
            AgentKind::Subagent,
        )),
        // Orchestrator delegates mutations and therefore receives no tools that write or run code directly.
        agent(
            "orchestrator",
            "Drives a goal to completion by delegating to subagents, verifying results, and correcting course",
            include_str!("prompts/orchestrator.txt"),
            &[
                "read",
                "glob",
                "grep",
                "webfetch",
                "websearch",
                "todowrite",
                "skill",
                "report_findings",
                "question",
                "task",
                "task_output",
                "task_stop",
                "read_thread",
            ],
            AgentKind::Primary,
        ),
        agent(
            "title",
            "Names new conversations. Default model: a small one from the conversation's provider.",
            include_str!("prompts/title.txt"),
            &[],
            AgentKind::Action,
        ),
        agent(
            "compaction",
            "Summarises long conversations to free context. Default model: the conversation's.",
            include_str!("prompts/compaction.txt"),
            &[],
            AgentKind::Action,
        ),
    ]
}

/// A later file replaces only the fields it sets, so an unset idle limit keeps the one from home.
fn merge_timeouts(
    mut current: BTreeMap<String, RouteTimeouts>,
    incoming: BTreeMap<String, RouteTimeouts>,
) -> BTreeMap<String, RouteTimeouts> {
    for (route, next) in incoming {
        let entry = current.entry(route).or_default();
        if next.headers_seconds.is_some() {
            entry.headers_seconds = next.headers_seconds;
        }
        if next.idle_seconds.is_some() {
            entry.idle_seconds = next.idle_seconds;
        }
    }

    current
}

pub(crate) fn parse_model(text: &str) -> Option<ModelRef> {
    let (provider, model) = text.trim().split_once('/')?;

    Some(ModelRef {
        provider: provider.into(),
        model: model.into(),
    })
}
