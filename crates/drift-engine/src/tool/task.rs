//! Delegation: `task` runs a subagent, waiting for it or leaving it in the background; `task_output`
//! and `task_stop` look after background ones; `read_thread` checks on a conversation branched from this one.

use std::fmt::Write as _;

use serde_json::{Value, json};

use super::ToolMetadata;
use super::{Ask, Context, Output, RunFuture, Tool, ToolError, required_str};
use crate::config::AgentKind;
use crate::event::Event;
use crate::llm::ToolSpec;
use crate::session::front::MOVED;
use crate::session::tasks::{
    Attempt, Claimant, InFront, Mode, TaskRecord, TaskState, Told, clip, last_attempt, resolve_mode,
};
use crate::session::turn::Prompt;
use crate::session::types::{Part, Visibility};
use crate::store::{Launch, NewSession, NewTask};

/// Tools a subagent is not offered: `task` only while the depth setting allows nesting, the rest never, as its own
/// subagents run in the foreground and branches belong to conversations.
pub const DELEGATION: [&str; 5] = ["task", "task_output", "task_message", "task_stop", "read_thread"];

const SUMMARY_CHARS: usize = 4_000;
const TAGS: &str = "What it uses that may be limited, such as gpu: Settings can cap how many subagents with a tag run at once, and past that cap this one waits for a slot by itself, so never sleep or poll for one. Default: none.";

pub struct Task;

impl Tool for Task {
    fn permissions(&self) -> &'static [&'static str] {
        &["task"]
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "task".into(),
            description: include_str!("prompts/task.txt").trim().into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "description": { "type": "string", "description": "Three to six words naming the job, shown to the user." },
                    "prompt": { "type": "string", "description": "Everything the subagent needs: the goal, what to return, constraints. It sees none of this conversation." },
                    "subagent_type": { "type": "string", "description": "A subagent from the list in the system prompt, such as explore for read-only searching. Default: general." },
                    "run_in_background": { "type": "boolean", "description": "Leave it running and carry on: this call returns at once with a task id, and the result arrives in this conversation when it finishes. For long work you do not need before your next step. Default: the subagent's own setting, else wait for it." },
                    "task_id": { "type": "string", "description": "Continue a finished subagent from this conversation instead of starting a new one: it keeps everything it saw and did, so `prompt` only needs the follow-up. Its agent stays as it was." },
                    "workdir": { "type": "string", "description": "A folder inside the workspace for it to work in: its commands, relative paths and searches start there, and that folder's AGENTS.md applies. Default: this conversation's working directory." },
                    "model": { "type": "string", "description": "`provider/model` to run it on, such as a cheaper one for a read-only search. Default: the subagent's own model, else this conversation's." },
                    "effort": { "type": "string", "description": "Its reasoning level, as the model names them (such as low, medium, high). Default: the subagent's own, else this conversation's; a level the model lacks runs at its default." },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": TAGS }
                },
                "required": ["description", "prompt"]
            }),
        }
    }

    /// The tags' description names the limits Settings has set, so the model knows which tags matter.
    fn spec_for(&self, engine: &crate::Engine) -> ToolSpec {
        let mut spec = self.spec();
        let limits = engine.task_tag_limits();
        if !limits.is_empty() {
            let named: Vec<String> = limits.iter().map(|(tag, limit)| format!("{tag} {limit}")).collect();
            spec.input_schema["properties"]["tags"]["description"] =
                Value::String(format!("{TAGS} Limits now: {}.", named.join(", ")));
        }

        spec
    }

    fn ask(&self, ctx: &Context, input: &Value) -> Option<Ask> {
        let resumed = input["task_id"]
            .as_str()
            .and_then(|id| ctx.engine.store.task(id).ok().flatten())
            .map(|task| task.agent);
        let agent = resumed.unwrap_or_else(|| input["subagent_type"].as_str().unwrap_or("general").to_string());
        Some(Ask::new("task", &agent, format!("Delegate to {agent}")).allow_by_default())
    }

    /// From a read-only agent, only a read-only subagent may take the job (a resumed one as it was).
    fn stays_read_only(&self, ctx: &Context, input: &Value) -> bool {
        let resumed = input["task_id"]
            .as_str()
            .and_then(|id| ctx.engine.store.task(id).ok().flatten())
            .map(|task| task.agent);
        let agent = resumed.unwrap_or_else(|| input["subagent_type"].as_str().unwrap_or("general").to_string());
        ctx.config.agent(&agent).is_some_and(|agent| agent.read_only)
    }

    /// Read-only and background subagents launch alongside a shell command in the same reply rather than waiting behind it.
    fn runs_alongside_write(&self, ctx: &Context, input: &Value) -> bool {
        if self.stays_read_only(ctx, input) {
            return true;
        }
        let Ok(parent) = delegating(ctx) else {
            return false;
        };
        let agent = resumable(ctx, input).ok().flatten().map_or_else(
            || input["subagent_type"].as_str().unwrap_or("general").to_string(),
            |earlier| earlier.agent,
        );
        matches!(launch_mode(ctx, input, &agent, &parent), Ok((Mode::Background, _)))
    }

    fn run<'a>(&'a self, ctx: &'a Context, input: Value) -> RunFuture<'a> {
        Box::pin(async move {
            let description = required_str(&input, "description")?;
            let text = required_str(&input, "prompt")?;
            let parent = delegating(ctx)?;
            let resumed = resumable(ctx, &input)?;
            // A resumed subagent stays the agent it was, whatever this call names.
            let agent = resumed.as_ref().map_or_else(
                || input["subagent_type"].as_str().unwrap_or("general"),
                |earlier| earlier.agent.as_str(),
            );
            let config = &ctx.config;
            let (mode, reason) = launch_mode(ctx, &input, agent, &parent)?;
            let model = worker_model(ctx, &input, agent, &parent)?;
            let workdir = asked_workdir(ctx, &input)?;
            let tags = asked_tags(&input);
            let title = format!("{description} (@{agent} subagent)");
            let (scope, generation) = ctx.engine.worker_scope(&parent.id);
            let new = NewTask {
                parent_session_id: &parent.id,
                call_id: &ctx.call_id,
                description,
                agent,
                mode,
                reason,
                generation,
                tags: &tags,
            };
            let Launch {
                task,
                mut child,
                created,
            } = match &resumed {
                Some(earlier) => ctx.engine.store.resume_task(new, &earlier.session_id, &title)?,
                None => {
                    let child = NewSession {
                        workspace_id: &parent.workspace_id,
                        parent_id: Some(&parent.id),
                        visibility: Visibility::Hidden,
                        title: &title,
                        agent,
                        model: model.as_ref(),
                    };
                    ctx.engine.store.launch_task(new, child)?
                }
            };
            if !created {
                return replay(ctx, task).await;
            }
            if let Some(workdir) = workdir {
                ctx.engine.store.set_session_workdir(&child.id, &workdir)?;
                child.workdir = Some(workdir);
            }
            ctx.engine.hub.publish(match resumed {
                None => Event::SessionCreated { session: child.clone() },
                Some(_) => Event::SessionUpdated { session: child.clone() },
            });
            ctx.engine.publish_task(&task.id);
            ctx.engine.permissions.inherit(&child.id, &parent.id);
            let prompt = Prompt {
                parts: vec![Part::Text { text: text.into() }],
                model,
                variant: effort(config, agent, &input, &parent.variant),
                agent: None,
                submission_id: None,
                worktree: false,
            };
            // Its own stop descends from its owner's scope; one in front also stops with this call while it is there.
            let token = scope.child_token();
            // Only a conversation's own subagents may go on in the background; a subagent's run in front of it.
            let movable = (mode == Mode::Foreground && parent.visibility == Visibility::Sibling)
                .then(|| ctx.engine.fronts.movable(&ctx.session_id, &ctx.call_id, Some(&task.id)));
            let front = InFront {
                stop: &ctx.abort,
                moved: movable.as_ref().map(|movable| &movable.moved),
            };
            match ctx.engine.admit_worker(&task, prompt, token, Some(front)).await {
                Ok(None) => Ok(receipt(&task)),
                Ok(Some(MOVED)) => Ok(moved_receipt(ctx, &task.id)?),
                Ok(Some(outcome)) => own_result(ctx, &task.id, outcome),
                // It could not start: this call's failed result is how the parent hears of it.
                Err(_) => own_result(ctx, &task.id, "failed"),
            }
        })
    }

    /// A foreground worker is waited for here even when Stop comes, so it ends, and is recorded, before the call does.
    fn stops_itself(&self) -> bool {
        true
    }

    /// Only a reply or a launch is a result; a failed or stopped subagent is a failed call that still links to its transcript.
    fn failed(&self, output: &Output) -> bool {
        !matches!(output.metadata.outcome.as_deref(), Some("replied" | "launched"))
    }
}

/// How the worker runs and why: a subagent's own run in front, and a command's calls are the user's doing.
fn launch_mode(
    ctx: &Context,
    input: &Value,
    agent: &str,
    parent: &crate::session::types::Session,
) -> Result<(Mode, &'static str), ToolError> {
    let (mode, reason) = match parent.visibility {
        Visibility::Hidden => (Mode::Foreground, "a subagent's own"),
        Visibility::Sibling => task_mode(ctx, input, agent)?,
    };

    Ok((
        mode,
        if ctx.by_command {
            crate::session::command::subagent::USER_REASON
        } else {
            reason
        },
    ))
}

fn task_mode(ctx: &Context, input: &Value, agent: &str) -> Result<(Mode, &'static str), ToolError> {
    let background_default = match ctx.config.agent(agent) {
        Some(found) if found.kind != AgentKind::Action => found.usable().map_err(ToolError::from)?.background,
        Some(_) => {
            return Err(ToolError(format!(
                "{agent} is an engine action, not an agent that can take a task"
            )));
        }
        None => return Err(ToolError(format!("no agent named {agent}"))),
    };

    resolve_mode(
        input["run_in_background"].as_bool(),
        background_default,
        ctx.engine.background_enabled(),
    )
    .map_err(|error| ToolError(error.to_string()))
}

/// The tags this call gives its worker, each once, as Settings names them.
fn asked_tags(input: &Value) -> Vec<String> {
    let mut tags: Vec<String> = input["tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(crate::session::tasks::task_tag)
        .filter(|tag| !tag.is_empty())
        .collect();
    tags.sort();
    tags.dedup();

    tags
}

/// The folder this call names for its worker, relative to where the conversation works; it must be a folder inside it.
fn asked_workdir(ctx: &Context, input: &Value) -> Result<Option<String>, ToolError> {
    let Some(asked) = input["workdir"].as_str().filter(|asked| !asked.trim().is_empty()) else {
        return Ok(None);
    };
    let folder = ctx.resolve(asked);
    let Ok(inside) = folder.strip_prefix(&ctx.workspace) else {
        return Err(ToolError(format!(
            "`workdir` must be inside the workspace, not {}",
            folder.display()
        )));
    };
    if !folder.is_dir() {
        return Err(ToolError(format!("`workdir` {} is not a folder", folder.display())));
    }

    let inside = inside.to_string_lossy().replace('\\', "/");

    Ok(Some(inside).filter(|inside| !inside.is_empty()))
}

/// The conversation or subagent making the call; a subagent only while Settings allows another level.
fn delegating(ctx: &Context) -> Result<crate::session::types::Session, ToolError> {
    let parent = ctx
        .engine
        .store
        .session(&ctx.session_id)?
        .ok_or(ToolError("parent session is gone".into()))?;
    if !ctx.engine.may_delegate(&parent) {
        return Err(ToolError(format!(
            "subagents cannot delegate this deep: Settings allows {} level(s) of subagents",
            ctx.engine.delegation_depth()
        )));
    }

    Ok(parent)
}

/// A user's command may choose the model; else this call's; else the agent's pin from Settings or its definition; else the parent's.
fn worker_model(
    ctx: &Context,
    input: &Value,
    agent: &str,
    parent: &crate::session::types::Session,
) -> Result<Option<crate::session::types::ModelRef>, ToolError> {
    let chosen = match ctx.command_model.clone() {
        Some(chosen) => Some(chosen),
        None => asked_model(ctx, input)?,
    };

    Ok(chosen
        .or_else(|| ctx.config.agent_model(agent))
        .or(parent.model.clone()))
}

/// The model this call names, which must be one the catalog has.
fn asked_model(ctx: &Context, input: &Value) -> Result<Option<crate::session::types::ModelRef>, ToolError> {
    let Some(text) = input["model"].as_str().filter(|text| !text.trim().is_empty()) else {
        return Ok(None);
    };
    let model = crate::config::parse_model(text).ok_or_else(|| {
        ToolError(format!(
            "`model` is `provider/model`, such as anthropic/claude-haiku-4-5, not `{text}`"
        ))
    })?;
    let known = ctx
        .engine
        .catalog_view()
        .providers
        .get(&model.provider)
        .is_some_and(|provider| provider.models.contains_key(&model.model));
    if !known {
        return Err(ToolError(format!("no model `{text}` among the connected providers")));
    }
    Ok(Some(model))
}

/// This call's level, else the agent's own (the session's planning applies it), else the parent's.
fn effort(
    config: &crate::config::Config,
    agent: &str,
    input: &Value,
    parent: &Option<String>,
) -> Option<Option<String>> {
    if let Some(asked) = input["effort"].as_str().filter(|asked| !asked.trim().is_empty()) {
        return Some(Some(asked.trim().to_string()));
    }
    let own = config.agent(agent).is_some_and(|agent| agent.variant.is_some());

    (!own).then(|| parent.clone())
}

/// The earlier task a call asks to continue: one of this conversation's, finished.
fn resumable(ctx: &Context, input: &Value) -> Result<Option<TaskRecord>, ToolError> {
    if input["task_id"].as_str().is_none() {
        return Ok(None);
    }
    let earlier = owned(ctx, input)?;
    if !earlier.state.is_terminal() {
        return Err(ToolError(format!(
            "{} is still running; wait for its result, or stop it, before continuing it",
            earlier.id
        )));
    }
    Ok(Some(earlier))
}

/// The same call again gets what it launched, in its own mode; nothing new is recorded or started.
async fn replay(ctx: &Context, task: TaskRecord) -> Result<Output, ToolError> {
    if task.mode == Mode::Background {
        return Ok(receipt(&task));
    }
    let mut task = task;
    while !task.state.is_terminal() {
        tokio::select! {
            () = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
            () = ctx.abort.cancelled() => return Err(ToolError("aborted".into())),
        }
        task = ctx
            .engine
            .store
            .task(&task.id)?
            .ok_or_else(|| ToolError("the task is gone".into()))?;
    }
    let outcome = match task.state {
        TaskState::Replied => "replied",
        TaskState::Stopped => "stopped",
        TaskState::Interrupted => "interrupted",
        _ => "failed",
    };
    own_result(ctx, &task.id, outcome)
}

/// A finished worker's result as this launching call's own, claimed for the write that saves it, stopped or not.
fn own_result(ctx: &Context, task_id: &str, outcome: &str) -> Result<Output, ToolError> {
    let engine = &ctx.engine;
    let task = engine
        .store
        .task(task_id)?
        .ok_or_else(|| ToolError("the task is gone".into()))?;
    let claimed = !task.delivered
        && engine
            .workers
            .claim(&task.id, Claimant::call(&ctx.session_id, &ctx.call_id));
    let said = if task.delivered {
        "This subagent's result was already handed over.".to_string()
    } else {
        task.result.clone().unwrap_or_default()
    };
    let output = format!(
        "{said}\n\n(task_id: {}; pass it to task to continue this subagent's conversation)",
        task.id
    );
    let mut metadata = ToolMetadata {
        session_id: Some(task.session_id.clone()),
        task_id: Some(task.id.clone()),
        agent: Some(task.agent.clone()),
        outcome: Some(outcome.into()),
        mode: Some(task.mode.as_str().into()),
        ..Default::default()
    };
    if claimed {
        metadata.delivers = Some(task.id.clone());
    }
    Ok(Output {
        title: task.description.clone(),
        output,
        metadata,
    })
}

/// What a background launch returns at once: the task, never its result.
fn receipt(task: &TaskRecord) -> Output {
    let output = format!(
        "Started {} in the background as {} (@{}). Carry on with other work: its result will arrive in this conversation when it finishes. Use task_output only if you cannot continue without it.",
        task.description, task.id, task.agent
    );
    let metadata = ToolMetadata {
        session_id: Some(task.session_id.clone()),
        task_id: Some(task.id.clone()),
        agent: Some(task.agent.clone()),
        outcome: Some("launched".into()),
        mode: Some(task.mode.as_str().into()),
        reason: Some(task.reason.clone()),
        ..Default::default()
    };
    Output {
        title: task.description.clone(),
        output,
        metadata,
    }
}

/// What the launching call returns once the user moved its worker to the background, which hands its result over later.
fn moved_receipt(ctx: &Context, task_id: &str) -> Result<Output, ToolError> {
    let task = ctx
        .engine
        .store
        .task(task_id)?
        .ok_or_else(|| ToolError("the task is gone".into()))?;
    let mut output = receipt(&task);
    output.output = format!(
        "The user moved {} to the background while it ran, so you can carry on; it goes on as {} (@{}). Its result          will arrive in this conversation when it finishes. Use task_output only if you cannot continue without it.",
        task.description, task.id, task.agent
    );

    Ok(output)
}

/// A task this conversation launched, or a refusal naming why not.
fn owned(ctx: &Context, input: &Value) -> Result<TaskRecord, ToolError> {
    owned_id(ctx, required_str(input, "task_id")?)
}

fn owned_id(ctx: &Context, id: &str) -> Result<TaskRecord, ToolError> {
    let task = ctx
        .engine
        .store
        .task(id)?
        .ok_or_else(|| ToolError(format!("no task {id}")))?;
    if task.parent_session_id != ctx.session_id {
        return Err(ToolError(format!("{id} was not launched from this conversation")));
    }
    Ok(task)
}

/// A background task of this conversation; a foreground result belongs to the call that launched it.
fn owned_background(ctx: &Context, id: &str) -> Result<TaskRecord, ToolError> {
    let task = owned_id(ctx, id)?;
    if task.mode == Mode::Foreground {
        return Err(ToolError(format!(
            "{} ran in the foreground; its result is the result of the task call that launched it",
            task.id
        )));
    }
    Ok(task)
}

/// The tasks a `task_output` call asks about: `task_ids`, else `task_id`.
fn asked_ids(input: &Value) -> Result<Vec<String>, ToolError> {
    let listed: Vec<String> = input["task_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    if !listed.is_empty() {
        return Ok(listed);
    }

    Ok(vec![required_str(input, "task_id")?.to_string()])
}

/// The task's state, and its result only when this call is the one handing it over.
fn describe(task: &TaskRecord, hands_over: bool) -> String {
    let head = format!(
        "{} (@{}, {}): {}",
        task.id,
        task.agent,
        task.description,
        task.state.as_str()
    );
    match &task.result {
        Some(result) if hands_over => format!("{head}\n\n{result}"),
        _ if !task.state.is_terminal() => head,
        _ if task.delivered => format!("{head}\n\nIts result was already handed to this conversation."),
        _ => format!("{head}\n\nIts result is arriving in this conversation as a message."),
    }
}

pub struct TaskOutput;

impl Tool for TaskOutput {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "task_output".into(),
            description: "Checks on background tasks this conversation started: whether they are still running, and a result once one has it. Results arrive by themselves when a task finishes, even after your turn ends, so if you have nothing else to do, end your turn instead of waiting. When you cannot go on without a result, wait once with a long `wait_seconds`; to wait for the first of several tasks, pass their ids as `task_ids`. Never poll in a loop.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "The id the task call returned." },
                    "task_ids": { "type": "array", "items": { "type": "string" }, "description": "Several task ids; the call returns when the first of them finishes. Use instead of task_id." },
                    "wait_seconds": { "type": "integer", "description": "Wait up to this long for a task to finish, at most 600. Default 0: answer at once." }
                }
            }),
        }
    }

    fn ask(&self, _ctx: &Context, _input: &Value) -> Option<Ask> {
        None
    }

    fn run<'a>(&'a self, ctx: &'a Context, input: Value) -> RunFuture<'a> {
        Box::pin(async move {
            let mut tasks = asked_ids(&input)?
                .iter()
                .map(|id| owned_background(ctx, id))
                .collect::<Result<Vec<_>, _>>()?;

            // Claimed while it waits, so a result finishing meanwhile comes here and not also as a message.
            let claimant = Claimant::call(&ctx.session_id, &ctx.call_id);
            let claimed: Vec<String> = tasks
                .iter()
                .filter(|task| !task.delivered && ctx.engine.workers.claim(&task.id, claimant.clone()))
                .map(|task| task.id.clone())
                .collect();

            let wait = std::time::Duration::from_secs(input["wait_seconds"].as_u64().unwrap_or(0)).min(ctx.wait_cap());
            let until = tokio::time::Instant::now() + wait;
            let mut arrivals = ctx.engine.arrivals(&ctx.session_id);
            let mut interrupted = false;
            while !tasks.iter().any(|task| task.state.is_terminal())
                && tokio::time::Instant::now() < until
                && !ctx.abort.is_cancelled()
            {
                // A message arriving meanwhile is read now, not when the wait runs out.
                tokio::select! {
                    () = tokio::time::sleep(std::time::Duration::from_millis(200)) => {}
                    () = arrivals.next() => interrupted = true,
                }
                tasks = tasks
                    .iter()
                    .map(|task| owned_id(ctx, &task.id))
                    .collect::<Result<_, _>>()?;
                if interrupted {
                    break;
                }
            }

            let mut output = answer(&tasks, &claimed);
            if interrupted && !tasks.iter().any(|task| task.state.is_terminal()) {
                output.output.push_str(ARRIVED);
            }
            Ok(output)
        })
    }
}

const ARRIVED: &str = "

A new message arrived in this conversation, so the wait stopped early.";

/// The first finished task, its result when this call hands it over, and how the others stand.
fn answer(tasks: &[TaskRecord], claimed: &[String]) -> Output {
    let task = tasks.iter().find(|task| task.state.is_terminal()).unwrap_or(&tasks[0]);
    let hands_over = claimed.contains(&task.id) && task.state.is_terminal() && !task.delivered;

    let mut text = describe(task, hands_over);
    let others: Vec<String> = tasks
        .iter()
        .filter(|other| other.id != task.id)
        .map(|other| format!("{} ({}): {}", other.id, other.description, other.state.as_str()))
        .collect();
    if !others.is_empty() {
        let _ = write!(text, "\n\nThe others:\n{}", others.join("\n"));
    }

    let mut metadata = ToolMetadata {
        task_id: Some(task.id.clone()),
        state: Some(task.state.as_str().into()),
        session_id: Some(task.session_id.clone()),
        ..Default::default()
    };
    if hands_over {
        metadata.delivers = Some(task.id.clone());
    }

    Output {
        title: task.description.clone(),
        output: text,
        metadata,
    }
}

pub struct TaskMessage;

impl Tool for TaskMessage {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "task_message".into(),
            description: "Sends a running subagent this conversation started a message without stopping it: a correction, a fact it lacks, a change of plan. It reads the message at its next step and carries on, and one waiting on a command it started wakes for it; its result still arrives as before. To give a finished subagent more work, call `task` with its `task_id` instead.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "The id the task call returned." },
                    "message": { "type": "string", "description": "What to tell it, complete in itself: it sees none of this conversation." }
                },
                "required": ["task_id", "message"]
            }),
        }
    }

    fn ask(&self, _ctx: &Context, _input: &Value) -> Option<Ask> {
        None
    }

    fn run<'a>(&'a self, ctx: &'a Context, input: Value) -> RunFuture<'a> {
        Box::pin(async move {
            let message = required_str(&input, "message")?;
            let task = owned(ctx, &input)?;
            let ended = || {
                ToolError(format!(
                    "{} has already ended ({}), so it did not get this. Once its result arrives, call task with its task_id to give it more.",
                    task.id,
                    task.state.as_str()
                ))
            };
            if task.state.is_terminal() {
                return Err(ended());
            }
            let told = ctx
                .engine
                .tell_worker(&task, message)
                .await
                .map_err(|error| ToolError(error.to_string()))?;
            let when = match told {
                Told::Steered => "it reads it at its next step",
                Told::Kept => "it reads it as its next turn starts",
                Told::Ended => return Err(ended()),
            };
            let mut output = Output::new(
                task.description.clone(),
                format!(
                    "Sent to {} (@{}): {when}. Its result still arrives as before.",
                    task.id, task.agent
                ),
            );
            output.metadata.session_id = Some(task.session_id.clone());
            output.metadata.task_id = Some(task.id.clone());

            Ok(output)
        })
    }
}

pub struct TaskStop;

impl Tool for TaskStop {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "task_stop".into(),
            description: "Stops a background task this conversation started, and only that one.".into(),
            input_schema: json!({
                "type": "object",
                "properties": { "task_id": { "type": "string", "description": "The id the task call returned." } },
                "required": ["task_id"]
            }),
        }
    }

    fn ask(&self, _ctx: &Context, _input: &Value) -> Option<Ask> {
        None
    }

    fn run<'a>(&'a self, ctx: &'a Context, input: Value) -> RunFuture<'a> {
        Box::pin(async move {
            let task = owned(ctx, &input)?;
            if task.state.is_terminal() {
                return Ok(Output::new(
                    task.description.clone(),
                    format!("{} had already ended: {}.", task.id, task.state.as_str()),
                ));
            }
            let task = ctx
                .engine
                .stop_task(&task.id)
                .map_err(|error| ToolError(error.to_string()))?;
            Ok(Output::new(task.description.clone(), format!("Stopping {}.", task.id)))
        })
    }
}

pub struct ReadThread;

impl Tool for ReadThread {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_thread".into(),
            description: "Reads a conversation the user branched off this one: whether it is still running, what it is waiting on, and its latest reply. Use it only when the user asks about that conversation.".into(),
            input_schema: json!({
                "type": "object",
                "properties": { "id": { "type": "string", "description": "The branched conversation's session id." } },
                "required": ["id"]
            }),
        }
    }

    fn ask(&self, _ctx: &Context, _input: &Value) -> Option<Ask> {
        None
    }

    fn run<'a>(&'a self, ctx: &'a Context, input: Value) -> RunFuture<'a> {
        Box::pin(async move {
            let id = required_str(&input, "id")?;
            let child = ctx
                .engine
                .store
                .session(id)?
                .ok_or_else(|| ToolError(format!("no thread {id}")))?;
            if child.parent_id.as_deref() != Some(ctx.session_id.as_str()) {
                return Err(ToolError("that conversation was not branched from this one".into()));
            }
            let running = ctx.engine.turns.is_running(id);
            let asks = ctx
                .engine
                .permissions
                .pending()
                .into_iter()
                .filter(|permission| permission.session_id == id)
                .count()
                + ctx
                    .engine
                    .questions
                    .pending()
                    .into_iter()
                    .filter(|question| question.session_id == id)
                    .count();
            let mut lines = vec![
                format!("Thread: {}", child.title),
                format!("Status: {}", if running { "running" } else { "idle" }),
            ];
            if asks > 0 {
                lines.push(format!("Waiting on the user: {asks} pending request(s)"));
            }
            let todos = ctx.engine.store.todos(id)?;
            if !todos.is_empty() {
                lines.push(format!("Todos: {}", serde_json::to_string(&todos).unwrap()));
            }
            match last_attempt(&ctx.engine.store, id) {
                Attempt::Replied(reply) if !reply.is_empty() => {
                    lines.push(format!("Latest reply:\n{}", clip(&reply, SUMMARY_CHARS)));
                }
                Attempt::Failed(error) => lines.push(format!("Its last attempt failed: {error}")),
                Attempt::Incomplete(partial) => lines.push(format!(
                    "Its latest reply stopped at the output limit, unfinished:\n{}",
                    clip(&partial, SUMMARY_CHARS)
                )),
                Attempt::Limited(write_up) => lines.push(format!(
                    "It kept repeating the same calls with the same results and wrote up where it got to:\n{}",
                    clip(&write_up, SUMMARY_CHARS)
                )),
                Attempt::Refused => lines.push(
                    "Its latest reply stopped early without finishing; rephrase the request and try again.".into(),
                ),
                Attempt::Stopped => lines.push("Its last attempt was stopped.".into()),
                Attempt::Replied(_) | Attempt::None => {}
            }
            Ok(Output {
                title: child.title.clone(),
                output: lines.join("\n"),
                metadata: ToolMetadata {
                    session_id: Some(id.into()),
                    running: Some(running),
                    ..Default::default()
                },
            })
        })
    }
}
