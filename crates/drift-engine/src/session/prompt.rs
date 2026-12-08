//! The system prompt: who the model is, how to work here, and what the workspace says about itself.

use std::path::Path;

use super::types::{MessageWithParts, Part, PartRow, Role};
use crate::config::{Agent, Config};
use crate::llm::catalog::PromptFamily;

/// Shared tool, system-reminder, worktree and answer rules retained by every prompt family.
const SHARED: &str = include_str!("prompts/shared.txt");

const LEFT_ORCHESTRATOR: &str = "<system-reminder>\n\
    The conversation has switched from the orchestrator agent to the {agent} agent. \
    The orchestrator's protocol no longer applies: do not end replies with an <orchestrator_status> block, \
    even though earlier replies did.\n</system-reminder>";
const LEFT_READ_ONLY: &str = "<system-reminder>\n\
    The conversation has switched from the {from} agent to the {agent} agent. \
    The {from} agent's read-only limits no longer apply: \
    you may now change files and run commands with the tools you have. \
    Carry out the plan agreed above.\n</system-reminder>";

pub fn shared_rules() -> &'static str {
    SHARED.trim()
}

/// The id of the user's replacement for every model's base prompt; a family's own replacement wins over it.
pub const ALL_MODELS: &str = "all";

/// Where the user's replacement for base prompt `id` (`all` or a family) is kept.
pub fn custom_key(id: &str) -> String {
    format!("basePrompt:{id}")
}

/// Chooses the family's replacement, then the all-model replacement, then the bundled family prompt.
pub fn base_for(store: &crate::store::Store, family: PromptFamily) -> std::borrow::Cow<'static, str> {
    let custom = |id: &str| {
        store
            .setting::<String>(&custom_key(id))
            .ok()
            .flatten()
            .filter(|text| !text.trim().is_empty())
    };
    custom(family.as_str())
        .or_else(|| custom(ALL_MODELS))
        .map_or(family_prompt(family).into(), Into::into)
}

/// Who the model is and how it works, written for its family (`Model::prompt`).
pub fn family_prompt(family: PromptFamily) -> &'static str {
    match family {
        PromptFamily::Codex => include_str!("prompts/codex.txt"),
        PromptFamily::Claude => include_str!("prompts/claude.txt"),
        PromptFamily::Gemini => include_str!("prompts/gemini.txt"),
        PromptFamily::Default => include_str!("prompts/default.txt"),
    }
}

/// What a turn's system prompt is built from.
pub struct Setting<'a> {
    /// The model family's prompt, or the user's replacement for it; the shared rules follow it either way.
    pub base: &'a str,
    /// The family `base` was chosen for: a switch to another family starts a new instruction baseline.
    pub family: PromptFamily,
    pub workspace: &'a Path,
    /// A subagent's own folder inside the workspace: the environment names it, and its instruction files are added.
    pub workdir: Option<&'a Path>,
    pub config: &'a Config,
    pub agent: Option<&'a Agent>,
    /// Whether the `task` tool is offered; only then are the subagents listed.
    pub delegates: bool,
    /// Whether the `skill` tool is offered; only then are the skills listed.
    pub loads_skills: bool,
    /// The conversation is in Ultra; it is told so only while it can delegate.
    pub ultra: bool,
    /// Whether a rule denies a permission (`skill`, `task`) for a name; a denied skill or subagent is not listed.
    pub denied: &'a dyn Fn(&str, &str) -> bool,
    /// The model's name as the catalog gives it.
    pub model: &'a str,
    /// Instructions from the MCP servers whose tools are offered, by server.
    pub servers: &'a [(String, String)],
    /// The references the turn's config names, where they are and why one cannot be read freely.
    pub references: &'a [crate::session::references::Listed],
    /// The workspace's plans folder, which the environment names.
    pub plans: Option<&'a Path>,
    /// The conversation's own scratch folder, which the environment names.
    pub scratch: &'a Path,
    /// The MCP tools `tool_search` loads on request, by server.
    pub deferred: &'a [(String, Vec<String>)],
}

/// One part of the system prompt, keyed so a session can tell which part changed.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// Stable across turns: `base:<family>`, `agent`, `skills`, `subagents`, `mcp:<server>`, `file:<name>`,
    /// `references`, `environment`, `model`, `date`.
    pub key: String,
    /// How the user and the model hear it named.
    pub title: String,
    pub text: String,
}

impl Source {
    fn new(key: impl Into<String>, title: impl Into<String>, text: String) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            text,
        }
    }
}

/// The deferred tools by server, with how to load them.
fn deferred_text(deferred: &[(String, Vec<String>)]) -> String {
    let lines: Vec<String> = deferred
        .iter()
        .map(|(server, names)| format!("- {server}: {}", names.join(", ")))
        .collect();

    format!(
        "# Tools loaded on request\n\nThese MCP tools are offered but not loaded yet. Load the ones you need with `tool_search`, by a few words or by `select:name,name`, before you call them.\n\n{}",
        lines.join("\n")
    )
}

/// The workspace's instruction files, then those between it and a subagent's own folder.
fn instruction_files(config: &Config, workspace: &Path, workdir: Option<&Path>) -> Vec<Source> {
    let mut found: Vec<Source> = config
        .instructions
        .iter()
        .map(|instruction| {
            let text = format!("# Instructions from {}\n\n{}", instruction.name, instruction.text);
            Source::new(format!("file:{}", instruction.name), instruction.name.clone(), text)
        })
        .collect();
    let nested = workdir.map(|dir| crate::config::nested_instructions(workspace, &dir.join("AGENTS.md")));
    for (file, text) in nested.unwrap_or_default() {
        let name = crate::tool::display(&file, workspace);
        let text = format!("# Instructions from {name}\n\n{text}");
        found.push(Source::new(format!("file:{name}"), name, text));
    }

    found
}

fn environment(here: &Path, plans: Option<&Path>, scratch: &Path) -> Source {
    let git = if crate::config::in_repository(here) {
        "yes"
    } else {
        "no"
    };
    let plans = plans
        .map(|plans| {
            format!(
                "\nPlans directory: {} (Markdown plans written in planning; read them without asking)",
                plans.display()
            )
        })
        .unwrap_or_default();
    let environment = format!(
        "# Environment\n\nWorking directory: {}\nGit repository: {git}\nPlatform: {}\nScratch directory: {} (read and write there without asking; put temporary files there, not in the workspace){plans}",
        here.display(),
        std::env::consts::OS,
        scratch.display()
    );

    Source::new("environment", "the environment", environment)
}

/// The parts of the system prompt, most shared first: what every session of a model family has, then
/// what this workspace and agent add, the date last.
pub fn sources(setting: &Setting) -> Vec<Source> {
    let Setting {
        base,
        family,
        workspace,
        workdir,
        config,
        agent,
        model,
        servers,
        references,
        plans,
        scratch,
        deferred,
        ..
    } = *setting;
    let mut found = vec![Source::new(
        format!("base:{}", family.as_str()),
        "the base prompt",
        format!("{}\n\n{}", base.trim(), SHARED.trim()),
    )];

    // Primary-agent reminders belong on user prompts, keeping the system prompt cache stable across switches.
    if let Some(agent) = agent.filter(|agent| !agent.prompt.is_empty() && !agent.kind.runs_conversations()) {
        found.push(Source::new(
            "agent",
            format!("the {} agent's prompt", agent.name),
            agent.prompt.clone(),
        ));
    }
    found.extend(listings(setting));
    for (server, text) in servers {
        let heading = format!("# Instructions from the {server} MCP server\n\n{text}");
        found.push(Source::new(
            format!("mcp:{server}"),
            format!("the {server} MCP server"),
            heading,
        ));
    }
    if !deferred.is_empty() {
        found.push(Source::new(
            "deferred",
            "the tools loaded on request",
            deferred_text(deferred),
        ));
    }
    found.extend(instruction_files(config, workspace, workdir));
    if let Some(listed) = references_text(references) {
        found.push(Source::new("references", "the references", listed));
    }
    found.push(environment(workdir.unwrap_or(workspace), plans, scratch));
    found.push(Source::new("model", "the model", format!("Model: {model}")));
    found.push(Source::new(
        "date",
        "the date",
        format!("Date: {}", crate::platform::clock::local_date()),
    ));

    found
}

/// Folders and repositories outside the workspace the model may consult, each with where it is.
fn references_text(references: &[crate::session::references::Listed]) -> Option<String> {
    if references.is_empty() {
        return None;
    }
    let lines: Vec<String> = references
        .iter()
        .map(|reference| {
            let described = match reference.description.as_str() {
                "" => String::new(),
                description => format!(": {description}"),
            };
            let note = reference.note.map(|note| format!(" ({note})")).unwrap_or_default();
            format!(
                "- {}{described}
  {}{note}",
                reference.name,
                reference.path.display()
            )
        })
        .collect();

    Some(format!(
        "# References

Folders outside the workspace to consult when the task needs them. Read and search in them without asking; writing there asks.

{}",
        lines.join("
")
    ))
}

/// The skills and subagents this agent may use; a denied skill or subagent is not listed.
fn listings(setting: &Setting) -> Vec<Source> {
    let Setting {
        config,
        delegates,
        loads_skills,
        denied,
        ultra,
        ..
    } = *setting;
    let mut found = Vec::new();

    let skills: Vec<String> = config
        .skills
        .iter()
        .filter(|skill| loads_skills && skill.invocation.model && !denied("skill", &skill.name))
        .map(|skill| format!("- {}: {}", skill.name, skill.description))
        .collect();
    if !skills.is_empty() {
        let text = format!(
            "# Skills\n\nLoad one with the `skill` tool when its description matches the task.\n\n{}",
            skills.join("\n")
        );
        found.push(Source::new("skills", "the skills list", text));
    }

    // A broken subagent would only fail when picked, so it is not offered.
    let subagents: Vec<String> = config
        .agents
        .iter()
        .filter(|agent| agent.kind.delegated_to() && agent.problem.is_none() && !denied("task", &agent.name))
        .map(|agent| format!("- {}: {}", agent.name, agent.description))
        .collect();
    if delegates && !subagents.is_empty() {
        let text = format!(
            "# Subagents\n\nPass one as `subagent_type` to the `task` tool.\n\n{}",
            subagents.join("\n")
        );
        found.push(Source::new("subagents", "the subagents list", text));
    }
    if delegates && ultra {
        found.push(Source::new(
            "ultra",
            "Ultra",
            include_str!("prompts/ultra.txt").trim().into(),
        ));
    }

    found
}

/// The system prompt `sources` make, in their order.
pub fn render(sources: &[Source]) -> String {
    let texts: Vec<&str> = sources.iter().map(|source| source.text.trim_end()).collect();
    let mut prompt = texts.join("\n\n");
    prompt.push('\n');

    prompt
}

pub fn system(setting: &Setting) -> String {
    render(&sources(setting))
}

/// Adds request-only agent reminders where an agent's run begins, retaining the same cached prefix.
/// Switching from a read-only agent or orchestrator adds a reminder that its earlier protocol no longer applies.
/// If compaction removed the original prompt, returned reminders belong beside the summary.
pub(super) fn remind_agents(config: &Config, current: &str, transcript: &mut [MessageWithParts]) -> Vec<String> {
    let (summarised, shown) = shown_messages(transcript);
    let agent_of = |message: &MessageWithParts| message.info.agent.clone();
    for (position, &index) in shown.iter().enumerate() {
        if transcript[index].info.role != Role::User {
            continue;
        }

        let reply = || {
            shown[position + 1..]
                .iter()
                .map(|index| &transcript[*index])
                .find(|message| message.info.role == Role::Assistant)
                .and_then(agent_of)
        };
        let ran_as = agent_of(&transcript[index])
            .or_else(reply)
            .unwrap_or_else(|| current.to_string());
        let before = shown[..position]
            .iter()
            .rev()
            .map(|index| &transcript[*index])
            .find(|message| message.info.role == Role::Assistant)
            .and_then(agent_of);
        let reminders = reminders(config, &ran_as, before.as_deref());

        prepend_reminders(&mut transcript[index], reminders);
    }

    let opens_with_prompt = shown
        .first()
        .is_some_and(|index| transcript[*index].info.role == Role::User);
    if !summarised || opens_with_prompt {
        return Vec::new();
    }

    let running = shown
        .first()
        .and_then(|index| agent_of(&transcript[*index]))
        .unwrap_or_else(|| current.to_string());
    agent_prompt(config, &running).into_iter().collect()
}

/// Returns transcript positions visible in the compaction view, without retaining transcript references.
fn shown_messages(transcript: &[MessageWithParts]) -> (bool, Vec<usize>) {
    let view = super::compaction::view(transcript);
    let ids: std::collections::HashSet<&str> = view.messages.iter().map(|message| message.info.id.as_str()).collect();
    let shown = (0..transcript.len())
        .filter(|index| ids.contains(transcript[*index].info.id.as_str()))
        .collect();

    (view.summary.is_some(), shown)
}

/// Prepends reminders to the request's prompt in order, without changing stored history.
/// Each inserted part refers to the same message and session as the prompt it accompanies.
fn prepend_reminders(message: &mut MessageWithParts, reminders: Vec<String>) {
    for (offset, text) in reminders.into_iter().enumerate() {
        let part = PartRow {
            id: String::new(),
            message_id: message.info.id.clone(),
            session_id: message.info.session_id.clone(),
            provider_signature: None,
            part: Part::Text { text },
        };
        message.parts.insert(offset, part);
    }
}

/// What a prompt run as `agent`, after a reply by `before`, is reminded of.
fn reminders(config: &Config, agent: &str, before: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let read_only = |name: &str| config.agent(name).is_some_and(|found| found.read_only);
    if let Some(from) = before.filter(|from| *from != agent && read_only(from) && !read_only(agent)) {
        out.push(LEFT_READ_ONLY.replace("{from}", from).replace("{agent}", agent));
    }
    if before.is_some_and(|from| from == super::drive::AGENT && agent != super::drive::AGENT) {
        out.push(LEFT_ORCHESTRATOR.replace("{agent}", agent));
    }
    if before != Some(agent) {
        out.extend(agent_prompt(config, agent));
    }

    out
}

/// A primary agent's prompt as a reminder; subagents carry theirs in the system prompt.
fn agent_prompt(config: &Config, agent: &str) -> Option<String> {
    let found = config
        .agent(agent)
        .filter(|found| found.kind.runs_conversations() && !found.prompt.is_empty())?;

    Some(format!("<system-reminder>\n{}\n</system-reminder>", found.prompt))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE_DENIED: fn(&str, &str) -> bool = |_, _| false;

    #[test]
    fn includes_identity_environment_and_agents_file() {
        let workspace = crate::platform::temp::test_run().join(format!("drift-prompt-{}", crate::random_hex(4)));
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("CLAUDE.md"), "claude rules").unwrap();
        std::fs::write(workspace.join("AGENTS.md"), "agent rules").unwrap();

        let config = Config::load_with_home(&workspace, None);
        let servers = [("web-test".to_string(), "Start a session first.".to_string())];
        let setting = |agent: &str, delegates: bool| Setting {
            base: family_prompt(PromptFamily::Claude),
            family: PromptFamily::Default,
            workspace: &workspace,
            workdir: None,
            config: &config,
            agent: config.agent(agent),
            delegates,
            loads_skills: true,
            ultra: false,
            denied: &NONE_DENIED,
            model: "Claude Opus",
            servers: &servers,
            references: &[],
            plans: None,
            scratch: Path::new("scratch"),
            deferred: &[],
        };

        let prompt = system(&setting("plan", false));
        assert!(prompt.starts_with("You are Drift"));
        assert!(
            !prompt.contains("# Plan mode"),
            "a primary agent's prompt rides on its prompts, not here"
        );
        assert_eq!(
            prompt,
            system(&setting("build", false)),
            "plan and build share one system prompt, so a switch keeps the cache"
        );
        assert!(
            prompt.contains("Working directory: ")
                && prompt.contains("Git repository: no\n")
                && prompt.contains("Model: Claude Opus\n")
        );
        assert!(prompt.contains("# Instructions from the web-test MCP server\n\nStart a session first."));
        assert!(prompt.contains("# Instructions from AGENTS.md\n\nagent rules"));
        assert!(!prompt.contains("claude rules"));
        assert!(!prompt.contains("# Subagents"), "no task tool, no subagent list");

        std::fs::create_dir_all(workspace.join(".git")).unwrap();

        assert!(system(&setting("plan", false)).contains("Git repository: yes\n"));

        let delegating = system(&setting("build", true));
        assert!(
            delegating.contains("# Subagents")
                && delegating.contains("- general: ")
                && delegating.contains("- explore: ")
        );
        assert!(!delegating.contains("- title: "), "actions are not subagents");

        let mut broken = config.clone();
        broken.agents.iter_mut().find(|a| a.name == "explore").unwrap().problem =
            Some("uses unsupported controls (temperature)".into());
        let offered = system(&Setting {
            config: &broken,
            agent: broken.agent("build"),
            ..setting("build", true)
        });

        assert!(
            offered.contains("- general: ") && !offered.contains("- explore: "),
            "a broken subagent is not offered"
        );

        std::fs::remove_dir_all(workspace).ok();
    }

    #[test]
    fn only_skills_and_subagents_the_agent_can_use_are_listed() {
        let mut config = Config::load_with_home(&crate::platform::temp::test_run().join("drift-no-such-ws"), None);
        let skill = |name: &str| crate::config::Skill {
            name: name.into(),
            description: format!("{name} skill"),
            path: String::new(),
            instructions: String::new(),
            argument_hint: None,
            builtin: None,
            invocation: crate::config::Invocation::default(),
        };

        let mut manual = skill("release");
        manual.invocation.model = false;
        config.skills = vec![skill("review"), skill("deploy"), manual];

        let workspace = crate::platform::temp::test_run();
        let deny = |kind: &str, name: &str| (kind, name) == ("skill", "deploy") || (kind, name) == ("task", "explore");
        let built = |loads_skills: bool, denied: &dyn Fn(&str, &str) -> bool| {
            system(&Setting {
                base: "b",
                family: PromptFamily::Default,
                workspace: &workspace,
                workdir: None,
                config: &config,
                agent: None,
                delegates: true,
                loads_skills,
                ultra: false,
                denied,
                model: "m",
                servers: &[],
                references: &[],
                plans: None,
                scratch: Path::new("scratch"),
                deferred: &[],
            })
        };

        let all = built(true, &NONE_DENIED);
        assert!(all.contains("- review: ") && all.contains("- deploy: ") && all.contains("- explore: "));
        assert!(
            !all.contains("- release: "),
            "a skill only the user invokes is not listed"
        );

        let ruled = built(true, &deny);
        assert!(
            ruled.contains("- review: ") && !ruled.contains("- deploy: "),
            "a denied skill is not offered"
        );
        assert!(
            ruled.contains("- general: ") && !ruled.contains("- explore: "),
            "nor a subagent a task rule denies"
        );
        assert!(
            !built(false, &NONE_DENIED).contains("# Skills"),
            "no skill tool, no skill list"
        );
    }

    #[test]
    fn every_family_has_its_own_prompt_and_all_keep_the_shared_rules() {
        let config = Config::default();
        let workspace = crate::platform::temp::test_run();
        let built = |family| {
            system(&Setting {
                base: family_prompt(family),
                family: PromptFamily::Default,
                workspace: &workspace,
                workdir: None,
                config: &config,
                agent: None,
                delegates: false,
                loads_skills: true,
                ultra: false,
                denied: &NONE_DENIED,
                model: "m",
                servers: &[],
                references: &[],
                plans: None,
                scratch: Path::new("scratch"),
                deferred: &[],
            })
        };
        let prompts: Vec<String> = PromptFamily::ALL.into_iter().map(built).collect();

        for (family, prompt) in PromptFamily::ALL.into_iter().zip(&prompts) {
            assert!(prompt.starts_with("You are Drift"), "{family:?}");
            for rule in [
                "`<system-reminder>` blocks",
                "Never revert them unless asked",
                "Reference code as `path:line`",
                "Do not paste large files you wrote",
            ] {
                assert!(prompt.contains(rule), "{family:?} keeps `{rule}`");
            }
        }

        assert_eq!(
            prompts.iter().collect::<std::collections::HashSet<_>>().len(),
            4,
            "each family reads differently"
        );
        assert!(
            prompts[0].contains("`apply_patch`") && !prompts[0].contains("`edit` requires"),
            "Codex edits with the tool it is offered"
        );

        let replaced = system(&Setting {
            base: "You are my agent.",
            family: PromptFamily::Default,
            workspace: &workspace,
            workdir: None,
            config: &config,
            agent: None,
            delegates: false,
            loads_skills: true,
            ultra: false,
            denied: &NONE_DENIED,
            model: "m",
            servers: &[],
            references: &[],
            plans: None,
            scratch: Path::new("scratch"),
            deferred: &[],
        });
        assert!(
            replaced.starts_with("You are my agent.\n\n# Tools") && replaced.contains("`<system-reminder>` blocks"),
            "a replacement keeps the shared rules"
        );
    }

    #[test]
    fn bundled_prompts_hold_only_their_own_text() {
        assert!(
            SHARED
                .trim_end()
                .ends_with("Do not paste large files you wrote; name their paths."),
            "the shared rules end with the Output section"
        );

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut checked = 0;
        for dir in ["session/prompts", "tool/prompts", "config/prompts"] {
            for entry in std::fs::read_dir(root.join(dir)).unwrap().flatten() {
                let text = std::fs::read_to_string(entry.path()).unwrap();
                for stray in [
                    "<invoke",
                    "</invoke>",
                    "<parameter",
                    "</parameter>",
                    "</content>",
                    "antml:",
                ] {
                    assert!(
                        !text.contains(stray),
                        "{} holds `{stray}`, which is not prompt text",
                        entry.path().display()
                    );
                }
                checked += 1;
            }
        }

        assert!(checked > 10, "every prompt directory was read");
    }

    #[test]
    fn each_prompt_keeps_the_reminder_of_the_agent_its_turn_ran_as() {
        let config = Config::load_with_home(&crate::platform::temp::test_run().join("drift-prompt-none"), None);
        let mut transcript = numbered(vec![
            message(Role::User, None),
            message(Role::Assistant, Some("plan")),
            message(Role::User, None),
            message(Role::Assistant, Some("build")),
            message(Role::User, None),
        ]);
        assert!(
            remind_agents(&config, "build", &mut transcript).is_empty(),
            "nothing summarised, nothing to lead with"
        );
        assert!(
            texts(&transcript[0]).contains("# Plan mode"),
            "the planning turn's prompt keeps plan's reminder"
        );
        assert!(
            texts(&transcript[2]).contains("switched from the plan agent to the build agent")
                && !texts(&transcript[2]).contains("# Plan mode")
        );
        assert!(texts(&transcript[4]).is_empty(), "build after build: nothing");

        let mut left = numbered(vec![
            message(Role::User, Some("orchestrator")),
            message(Role::Assistant, Some("orchestrator")),
            message(Role::User, Some("plan")),
            message(Role::Assistant, Some("plan")),
            message(Role::User, Some("build")),
        ]);
        remind_agents(&config, "build", &mut left);

        assert!(
            texts(&left[2]).contains("<orchestrator_status> block"),
            "leaving the orchestrator ends its protocol"
        );
        assert!(
            !texts(&left[4]).contains("orchestrator"),
            "said once, where it was left"
        );

        let mut run = numbered(vec![
            message(Role::User, Some("plan")),
            message(Role::Assistant, Some("plan")),
            message(Role::User, Some("plan")),
            message(Role::Assistant, Some("plan")),
        ]);
        remind_agents(&config, "plan", &mut run);

        assert!(
            texts(&run[0]).contains("# Plan mode") && texts(&run[2]).is_empty(),
            "a run of plan turns carries plan's prompt once"
        );
    }

    #[test]
    fn a_compacted_prompt_keeps_its_agent_reminder() {
        let config = Config::load_with_home(&crate::platform::temp::test_run().join("drift-prompt-none"), None);
        let mut boundary = message(Role::User, None);
        boundary.parts.push(PartRow {
            id: String::new(),
            message_id: String::new(),
            session_id: String::new(),
            provider_signature: None,
            part: Part::Compaction {
                auto: true,
                tail_from: None,
            },
        });

        let mut summary = message(Role::Assistant, None);
        summary.info.summary = true;
        summary.parts.push(PartRow {
            id: String::new(),
            message_id: String::new(),
            session_id: String::new(),
            provider_signature: None,
            part: Part::Text {
                text: "what happened".into(),
            },
        });

        let mut compacted = numbered(vec![
            message(Role::User, Some("plan")),
            message(Role::Assistant, Some("plan")),
            boundary,
            summary,
            message(Role::Assistant, Some("plan")),
        ]);

        let lead = remind_agents(&config, "plan", &mut compacted);
        assert!(
            lead.len() == 1 && lead[0].contains("# Plan mode"),
            "the prompt was summarised away, so the summary's turn carries plan's reminder: {lead:?}"
        );

        let target = super::super::types::ModelRef {
            provider: "anthropic".into(),
            model: "claude".into(),
        };
        let sent = format!(
            "{:?}",
            super::super::compaction::request_messages(&compacted, &target, &lead)[0]
        );
        assert!(sent.contains("what happened") && sent.contains("# Plan mode"), "{sent}");
    }

    fn message(role: Role, agent: Option<&str>) -> MessageWithParts {
        MessageWithParts {
            info: crate::session::types::Message {
                id: String::new(),
                session_id: String::new(),
                role,
                status: crate::session::types::MessageStatus::Done,
                model: None,
                agent: agent.map(str::to_string),
                usage: Default::default(),
                cost: 0.0,
                error: None,
                created_at: 0,
                finished_at: None,
                generation_ms: None,
                account: None,
                summary: false,
                ending: None,
                refusal: None,
                cache_miss: None,
                from_agent: false,
            },
            parts: Vec::new(),
        }
    }

    fn texts(message: &MessageWithParts) -> String {
        message
            .parts
            .iter()
            .filter_map(|row| match &row.part {
                Part::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    fn numbered(mut messages: Vec<MessageWithParts>) -> Vec<MessageWithParts> {
        for (index, message) in messages.iter_mut().enumerate() {
            message.info.id = format!("msg_{index:02}");
        }

        messages
    }
}
