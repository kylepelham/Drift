//! Speculative early starts while a reply streams; their ordering and cancellation contract is in docs/engine-rewrite.md.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::turn::Plan;
use super::types::{Message, Part, PartRow};
use crate::Engine;
use crate::tool::{Context, Output, SessionFiles, ToolError};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gate {
    /// Leading reads and read-only or background tasks may start early.
    Open,
    /// An unnamed write (such as `bash`) or background writer closed: reads wait, tasks may still start early.
    AfterShell,
    /// A named file edit or blocking call closed: nothing after it starts early.
    Closed,
}

pub(super) struct Early {
    started: HashMap<String, Started>,
    /// How many of the reply's calls have been considered.
    seen: usize,
    /// Cancelled when the step is done with them: a result nobody takes stops being worked out.
    stop: CancellationToken,
    gate: Gate,
}

pub(super) struct Started {
    run: JoinHandle<Result<Output, ToolError>>,
    files: Arc<SessionFiles>,
    /// Set for early-started tasks so an aborted or failed stream stops any background worker it launched.
    cancel_task: Option<(Arc<Engine>, String, String)>,
}

/// The session and read record used by a speculative call before its reply finishes.
pub(super) struct ReadScope<'a> {
    pub engine: &'a Arc<Engine>,
    pub plan: &'a Plan,
    pub message: &'a Message,
    pub files: &'a SessionFiles,
}

impl Started {
    /// The call's result; what it read now counts as read in the session.
    pub(super) async fn finish(mut self, files: &SessionFiles) -> Result<Output, ToolError> {
        self.cancel_task = None;
        let result = (&mut self.run)
            .await
            .unwrap_or_else(|failure| Err(ToolError(failure.to_string())));
        if result.is_ok() {
            files.absorb(&self.files);
        }

        result
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        self.run.abort();
        self.files.discard();
        if let Some((engine, session_id, call_id)) = self.cancel_task.take()
            && let Ok(Some(task)) = engine.store.task_for_call(&session_id, &call_id)
        {
            let _ = engine.store.mark_task_delivered(&task.id);
            let _ = engine.stop_task(&task.id);
        }
    }
}

impl Early {
    pub(super) fn new(abort: &CancellationToken) -> Self {
        Self {
            started: HashMap::new(),
            seen: 0,
            stop: abort.child_token(),
            gate: Gate::Open,
        }
    }

    pub(super) fn seen(&self) -> usize {
        self.seen
    }

    /// Starts `row` now if it may, else leaves it for the step.
    pub(super) fn consider(&mut self, scope: &ReadScope<'_>, row: &PartRow) {
        let ReadScope {
            engine,
            plan,
            message,
            files,
        } = *scope;
        self.seen += 1;
        let Part::ToolCall {
            call_id, name, input, ..
        } = &row.part
        else {
            return;
        };

        let Some(tool) = plan.offered(name).filter(|_| self.gate != Gate::Closed) else {
            self.gate = Gate::Closed;
            return;
        };
        // Started on the input the step will run, repaired the same way.
        let input = &crate::tool::repair::repair(&tool.spec().input_schema, input);
        let scratch = Arc::new(files.scratch());
        let ctx = Context {
            workspace: plan.workspace.clone(),
            workdir: plan.workdir.clone(),
            session_id: plan.session.id.clone(),
            agent: plan.session.agent.clone(),
            message_id: message.id.clone(),
            call_id: call_id.clone(),
            files: scratch.clone(),
            abort: self.stop.clone(),
            engine: engine.clone(),
            config: plan.config.clone(),
            progress: Default::default(),
            command_model: None,
            by_command: false,
        };

        let Some(early_task) = self.advance_gate(tool.as_ref(), &ctx, input) else {
            return;
        };
        // Tasks create durable sessions and workers, so let plugin hooks inspect them first when any are loaded.
        if early_task && !engine.hooks.is_empty() {
            return;
        }
        if !input.is_object() || !crate::tool::schema::problems(&tool.spec().input_schema, input).is_empty() {
            return;
        }
        if super::turn::read_only_refusal(plan, &ctx, tool.as_ref(), input).is_some() {
            return;
        }
        if !Self::all_allowed(engine, plan, &ctx, tool.as_ref(), input) {
            return;
        }

        let input = input.clone();
        let stop = self.stop.clone();
        let run = tokio::spawn(async move {
            tokio::select! {
                result = tool.run(&ctx, input) => result,
                () = stop.cancelled() => Err(ToolError("Aborted.".into())),
            }
        });
        let cancel_task = early_task.then(|| (engine.clone(), plan.session.id.clone(), call_id.clone()));
        self.started.insert(
            call_id.clone(),
            Started {
                run,
                files: scratch,
                cancel_task,
            },
        );
    }

    /// Updates `self.gate` for this call and returns `Some(is_task)` when it may start early.
    fn advance_gate(&mut self, tool: &dyn crate::tool::Tool, ctx: &Context, input: &serde_json::Value) -> Option<bool> {
        if tool.starts_early(input) {
            return (self.gate == Gate::Open).then_some(false);
        }
        if tool.runs_alongside_write(ctx, input) {
            if !tool.stays_read_only(ctx, input) && self.gate == Gate::Open {
                self.gate = Gate::AfterShell;
            }
            return (self.gate != Gate::Closed).then_some(true);
        }
        let unnamed_write = tool.call_mutates(input) && tool.touches(ctx, input).is_none();
        self.gate = if unnamed_write && self.gate != Gate::Closed {
            Gate::AfterShell
        } else {
            Gate::Closed
        };
        None
    }

    fn all_allowed(
        engine: &Engine,
        plan: &Plan,
        ctx: &Context,
        tool: &dyn crate::tool::Tool,
        input: &serde_json::Value,
    ) -> bool {
        let policy = plan.config.policy();
        let agent_policy = plan.config.agent_policy(&plan.session.agent);
        tool.asks(ctx, input).iter().all(|ask| {
            engine
                .permissions
                .decide_under(&plan.session.id, &policy, &agent_policy, ask)
                == crate::permission::Decision::Allow
        })
    }

    pub(super) fn take(&mut self, call_id: &str) -> Option<Started> {
        self.started.remove(call_id)
    }
}

impl Drop for Early {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
