use crate::config::AgentKind;
use crate::session::changes::Capture;
use crate::tool::{Output, Tool, ToolError};
use serde_json::Value;

use super::*;

struct PreparedCall {
    context: Context,
    name: String,
    tool: Arc<dyn Tool>,
    input: Value,
    rewritten: bool,
}

struct CallResult {
    status: ToolStatus,
    title: Option<String>,
    text: String,
    metadata: ToolMetadata,
    /// The most of the text the model gets, by the tool's own limit.
    limit: usize,
}

/// Which calls may share the current concurrent wave.
#[derive(Default)]
enum Wave {
    #[default]
    Empty,
    Reads,
    NamedWrites(Vec<PathBuf>),
    ExclusiveWrite,
}

/// Calls waiting to run together: reads, writes to separate named files, or an unnamed write with calls allowed beside it.
#[derive(Default)]
struct Waiting {
    calls: Vec<(PartRow, PreparedCall)>,
    wave: Wave,
}

impl Engine {
    /// Calls run in the model's order. Consecutive reads run together, as do consecutive writes to separate
    /// named files; any other write waits for what came before it.
    pub(super) async fn run_calls(
        self: &Arc<Self>,
        plan: &Plan,
        message: &Message,
        batch: CallBatch,
        abort: &CancellationToken,
    ) -> Outcome {
        let CallBatch { rows, early } = batch;
        let files = self.turns.files_for(&self.store, &plan.session.id);
        let scope = CallScope {
            plan,
            message,
            files: &files,
            abort,
            wrote: Mutex::default(),
            tree: Mutex::default(),
            early: Mutex::new(early),
        };

        let mut waiting = Waiting::default();
        for mut row in rows {
            let call = match self.prepare_call(&scope, &mut row).await {
                Ok(call) => call,
                Err(Outcome::Aborted) => return Outcome::Aborted,
                Err(_) => continue,
            };
            if self.queue(&scope, &mut waiting, row, call).await == Outcome::Aborted {
                return Outcome::Aborted;
            }
        }

        let outcome = self.run_waiting(&scope, &mut waiting).await;
        if outcome == Outcome::Allowed {
            self.report_diagnostics(&scope).await;
            self.check_step(&scope).await;
        }

        outcome
    }

    /// Adds a call to the ones waiting when it may run beside them, else runs those first.
    async fn queue(
        self: &Arc<Self>,
        scope: &CallScope<'_>,
        waiting: &mut Waiting,
        row: PartRow,
        call: PreparedCall,
    ) -> Outcome {
        // Judged on the input that runs, so a plugin's rewrite into a write is never run beside reads.
        let writes = call.tool.call_mutates(&call.input);
        let named = writes.then(|| named_files(&call)).flatten();
        let joins = match (&waiting.wave, &named) {
            (Wave::Empty, _) => true,
            (Wave::Reads, None) => !writes,
            (Wave::NamedWrites(files), Some(named)) => !named.iter().any(|file| files.contains(file)),
            (Wave::ExclusiveWrite, None) => !writes && call.tool.runs_alongside_write(&call.context, &call.input),
            _ => false,
        };
        if !joins && self.run_waiting(scope, waiting).await == Outcome::Aborted {
            return Outcome::Aborted;
        }
        match (&mut waiting.wave, writes, named) {
            (Wave::Empty, false, _) => waiting.wave = Wave::Reads,
            (Wave::Empty, true, Some(named)) => waiting.wave = Wave::NamedWrites(named),
            (Wave::Empty, true, None) => waiting.wave = Wave::ExclusiveWrite,
            (Wave::NamedWrites(files), true, Some(named)) => files.extend(named),
            _ => {}
        }
        waiting.calls.push((row, call));
        Outcome::Allowed
    }

    async fn run_waiting(self: &Arc<Self>, scope: &CallScope<'_>, waiting: &mut Waiting) -> Outcome {
        let calls = std::mem::take(&mut waiting.calls);
        waiting.wave = Wave::Empty;
        if calls.is_empty() {
            return Outcome::Allowed;
        }
        let outcomes =
            futures_util::future::join_all(calls.into_iter().map(|(row, call)| self.run_call(scope, row, call))).await;

        if outcomes.contains(&Outcome::Aborted) {
            Outcome::Aborted
        } else {
            Outcome::Allowed
        }
    }

    async fn run_call(self: &Arc<Self>, scope: &CallScope<'_>, mut row: PartRow, mut call: PreparedCall) -> Outcome {
        let hooked = (!self.hooks.is_empty()).then(|| call.input.clone());
        let writes = call.tool.call_mutates(&call.input);
        let touches = writes.then(|| call.tool.touches(&call.context, &call.input));

        let paths = touches.as_ref().and_then(Option::as_deref);
        let _turn = match self.lock_call(scope, &mut row, paths).await {
            Ok(turn) => turn,
            Err(outcome) => return outcome,
        };
        for ask in call.tool.asks(&call.context, &call.input) {
            if let Some(refused) = self
                .permit(
                    scope,
                    &mut row,
                    CallAsk {
                        call_id: &call.context.call_id,
                        name: &call.name,
                        ask,
                    },
                )
                .await
            {
                return refused;
            }
        }
        let capture = match self.before_write(scope, &mut row, touches).await {
            Ok(capture) => capture,
            Err(outcome) => return outcome,
        };

        if !self.record_running_call(&mut row, &mut call) {
            return Outcome::Allowed;
        }

        let result = self.invoke_call(scope, &call).await;
        let result = self.call_result(scope, &call, result, writes).await;
        let failed = result.status == ToolStatus::Error || result.metadata.exit.is_some_and(|code| code != 0);
        let (text, metadata) = self
            .hook_after(
                scope,
                AfterTool {
                    name: &call.name,
                    input: hooked,
                    failed,
                    text: result.text,
                    metadata: result.metadata,
                },
            )
            .await;
        let result = CallResult {
            text,
            metadata,
            ..result
        };
        self.finish_call(scope, &mut row, result, capture).await;

        if writes {
            scope.wrote.lock().unwrap().note(&row);
        }

        if scope.abort.is_cancelled() {
            Outcome::Aborted
        } else {
            Outcome::Allowed
        }
    }

    async fn prepare_call(self: &Arc<Self>, scope: &CallScope<'_>, row: &mut PartRow) -> Result<PreparedCall, Outcome> {
        let Part::ToolCall {
            call_id,
            name,
            input,
            metadata,
            ..
        } = row.part.clone()
        else {
            return Err(Outcome::Allowed);
        };

        let by_command = metadata
            .as_ref()
            .is_some_and(|metadata| metadata.engine_command.is_some());
        let command_model = metadata
            .as_ref()
            .filter(|_| by_command)
            .and_then(|metadata| metadata.command_model.as_deref())
            .and_then(crate::config::parse_model);
        let context = Context {
            workspace: scope.plan.workspace.clone(),
            workdir: scope.plan.workdir.clone(),
            session_id: scope.plan.session.id.clone(),
            agent: scope.plan.session.agent.clone(),
            message_id: scope.message.id.clone(),
            call_id,
            files: scope.files.clone(),
            abort: scope.abort.clone(),
            engine: self.clone(),
            config: scope.plan.config.clone(),
            progress: Default::default(),
            command_model,
            by_command,
        };

        // Only the tools offered to this turn may run; a unique case-insensitive name is accepted.
        let Some((name, tool)) = scope.plan.offer.tool_named(&name) else {
            let reason = format!("`{name}` is not available in this session; use only the tools you were given");
            self.settle(row, Settlement::error(reason));
            return Err(Outcome::Allowed);
        };
        if let Part::ToolCall { name: stored, .. } = &mut row.part {
            stored.clone_from(&name);
        }
        // Repaired where the schema leaves one reading; that input is what runs, what plugins see and what is kept.
        let input = crate::tool::repair::repair(&tool.spec().input_schema, &input);
        if let Part::ToolCall { input: stored, .. } = &mut row.part {
            stored.clone_from(&input);
        }
        if let Some(reason) = invalid_input(tool.as_ref(), &input) {
            self.settle(row, Settlement::error(reason));
            return Err(Outcome::Allowed);
        }

        // Read-only agents are checked before plugins rewrite arguments, as before permission asks.
        if let Some(reason) = read_only_refusal(scope.plan, &context, tool.as_ref(), &input) {
            self.settle(row, Settlement::error(reason));
            return Err(Outcome::Allowed);
        }

        let (input, rewritten) = self
            .hook_before(
                scope,
                row,
                BeforeTool {
                    name: &name,
                    schema: &tool.spec().input_schema,
                    input,
                },
            )
            .await?;

        Ok(PreparedCall {
            context,
            name,
            tool,
            input,
            rewritten,
        })
    }

    fn record_running_call(self: &Arc<Self>, row: &mut PartRow, call: &mut PreparedCall) -> bool {
        let running = call.tool.running_metadata(&call.context, &call.input);
        if let (Some(running), Part::ToolCall { metadata, .. }) = (running, &mut row.part) {
            let previous = metadata.take().map(|metadata| *metadata);
            *metadata = running.merged(previous).map(Box::new);
        }

        if let Err(error) = self.start_call(row) {
            let reason = format!("refused to run: could not record the call ({error})");
            self.settle(row, Settlement::error(reason));
            return false;
        }

        call.context.progress = self.progress_for(row);
        true
    }

    async fn invoke_call(&self, scope: &CallScope<'_>, call: &PreparedCall) -> Result<Output, ToolError> {
        // A streamed read used the original arguments, so a plugin rewrite cannot reuse it.
        let started = scope
            .early
            .lock()
            .unwrap()
            .take(&call.context.call_id)
            .filter(|_| !call.rewritten);

        match started {
            Some(started) => tokio::select! {
                result = started.finish(scope.files) => result,
                () = scope.abort.cancelled() => Err(ToolError("Aborted.".into())),
            },
            None if call.tool.stops_itself() => call.tool.run(&call.context, call.input.clone()).await,
            None => tokio::select! {
                result = call.tool.run(&call.context, call.input.clone()) => result,
                () = scope.abort.cancelled() => Err(ToolError("Aborted.".into())),
            },
        }
    }

    async fn call_result(
        &self,
        scope: &CallScope<'_>,
        call: &PreparedCall,
        result: Result<Output, ToolError>,
        writes: bool,
    ) -> CallResult {
        let limit = call.tool.result_bytes();
        let output = match result {
            Ok(output) => output,
            Err(error) => {
                return CallResult {
                    status: ToolStatus::Error,
                    title: None,
                    text: error.0,
                    metadata: ToolMetadata::null(),
                    limit,
                };
            }
        };
        let status = if call.tool.failed(&output) {
            ToolStatus::Error
        } else {
            ToolStatus::Done
        };
        let title = Some(output.title);
        let (text, metadata) = if writes {
            self.after_write(scope, &call.context.call_id, output.output, output.metadata)
                .await
        } else {
            (output.output, output.metadata)
        };

        CallResult {
            status,
            title,
            text,
            metadata,
            limit,
        }
    }

    async fn finish_call(
        self: &Arc<Self>,
        scope: &CallScope<'_>,
        row: &mut PartRow,
        result: CallResult,
        capture: Option<Capture>,
    ) {
        let call_id = call_id_of(row);
        let (mut metadata, text) = self.keep_images(&scope.message.id, result.metadata, result.text).await;
        let spill = self
            .data_dir
            .join("tool-output")
            .join(&scope.plan.session.id)
            .join(format!("{}.result.log", crate::tool::call_file_name(call_id)));
        let (text, spilled) = crate::tool::spool::bound(text, spill, result.limit);
        if let Some(file) = spilled {
            let spill_metadata = ToolMetadata {
                result_file: Some(file.to_string_lossy().into_owned()),
                ..Default::default()
            };
            metadata = metadata.merged(Some(spill_metadata)).unwrap_or_default();
        }

        // Failed and stopped calls may still have written, so history is recorded after formatting too.
        let (status, mut text, changes) = match capture {
            Some(capture) => self.history_of(scope, capture, result.status, text).await,
            None => (result.status, text, None),
        };
        if let Some(note) = changes.as_ref().and_then(|history| history.history_error.as_deref()) {
            crate::tool::add_note(&mut text, &mut metadata, note);
        }

        // Delivery is acknowledged in the same write as the result, only while this call holds its claim.
        let claimant = Claimant::call(&scope.plan.session.id, call_id);
        let delivers = metadata
            .delivers
            .as_deref()
            .filter(|task| self.workers.holds(task, &claimant))
            .map(str::to_owned);
        self.settle_delivering(
            row,
            Settlement::new(status, result.title, text, metadata.merged(changes)),
            delivers.as_deref(),
        );
        self.release_claims(&claimant);
    }
}

/// The files a write names up front, by their lock keys; `None` for one that may change anything, or nothing in
/// the workspace (a browser action), which keeps its place in the model's order.
fn named_files(call: &PreparedCall) -> Option<Vec<PathBuf>> {
    let touches = call.tool.touches(&call.context, &call.input)?;
    (!touches.is_empty()).then(|| touches.iter().map(|path| crate::tool::lock::path_key(path)).collect())
}

fn invalid_input(tool: &dyn Tool, input: &Value) -> Option<String> {
    if !input.is_object() {
        return Some(unparsed(input));
    }

    let problems = crate::tool::schema::problems(&tool.spec().input_schema, input);
    if problems.is_empty() {
        return None;
    }

    Some(format!(
        "The call did not run: {}. Send it again with arguments that fit the tool's schema.",
        problems.join("; ")
    ))
}

/// What the model hears for arguments that never parsed: the parser's own complaint, so it can fix the call.
fn unparsed(input: &Value) -> String {
    let raw = input.as_str().unwrap_or_default();
    let reason = serde_json::from_str::<Value>(raw)
        .err()
        .map_or_else(|| "they are not a JSON object".to_string(), |error| error.to_string());
    let shown: String = raw.chars().take(200).collect();

    format!(
        "The call did not run: its arguments were not valid JSON ({reason}). They began: {shown}\n\
         Send it again with one JSON object that fits the tool's schema."
    )
}

/// Why a read-only agent may not make this call, if it may not. A read-only primary agent (plan) may
/// still write Markdown plans in its workspace's plans folder, and nowhere else. A read-only subagent runs any
/// shell command, as opencode's explore does: an interpreter or script cannot be shown to only read, and its
/// prompt keeps it to reading.
pub(in crate::session) fn read_only_refusal(
    plan: &Plan,
    context: &crate::tool::Context,
    tool: &dyn Tool,
    input: &Value,
) -> Option<String> {
    let agent = &plan.session.agent;
    let found = plan.config.agent(agent).filter(|found| found.read_only)?;
    let trusted_shell = found.kind == AgentKind::Subagent && tool.permissions().contains(&"bash");
    if trusted_shell || tool.stays_read_only(context, input) {
        return None;
    }
    let plans = context.plans_dir().filter(|_| found.kind.runs_conversations());
    let touched = tool.touches(context, input).unwrap_or_default();
    let only_plans = plans.as_ref().is_some_and(|plans| {
        !touched.is_empty()
            && touched
                .iter()
                .all(|path| crate::session::plans::is_plan_file(plans, path))
    });

    (!only_plans).then(|| read_only_reason(agent, plans.as_deref()))
}

/// What a read-only agent is told about a call that would change something; `plans` is its own plans folder.
pub(in crate::session) fn read_only_reason(agent: &str, plans: Option<&std::path::Path>) -> String {
    match plans {
        None => format!(
            "The {agent} agent only reads, so this call was not run: it would change something. Use read-only commands and tools, or hand the work to a read-only subagent such as explore."
        ),
        Some(plans) => format!(
            "The {agent} agent only reads, so this call was not run: it would change something outside {}. It may write Markdown plans there (a `.md` file in that folder) and nowhere else.",
            plans.display()
        ),
    }
}
