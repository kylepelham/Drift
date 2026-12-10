//! Workers waiting on a command they started with `wake`, holding no slot until it ends, and conversations
//! that keep a number of their workers busy.

use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::{Hold, Mode, STOPPED, TaskRecord, TaskState};
use crate::Engine;
use crate::background::{Handle, Waited};
use crate::session::processes::exit_part;
use crate::session::turn::{Admission, Plan, Prompt};
use crate::session::types::{Part, Session};

/// How long one wait on a command lasts before it starts over; the wait itself has no limit.
const WAIT_ROUND: Duration = Duration::from_secs(60 * 60);

/// How often a conversation below the count it keeps busy is told so; each worker's end would be too often.
const BUSY_EVERY: Duration = Duration::from_secs(10 * 60);

/// How a worker ends: its state, its result and the outcome its launching call reports.
type End = (TaskState, String, &'static str);

impl Engine {
    /// The commands a worker started with `wake` whose end it has not read: still running, or ended unread.
    pub(super) fn waits_on(&self, session_id: &str) -> Vec<Arc<Handle>> {
        self.processes
            .of(session_id)
            .into_iter()
            .filter(|handle| handle.wake && (handle.exit().is_none() || !handle.reported()))
            .collect()
    }

    /// What runs a worker again after a turn that replied: a message it was sent, a result of a worker it launched in
    /// the background, or the end of a command it waits on, holding no slot meanwhile; `Ok(None)` when it has none
    /// of these coming and is done, `Err` how it ends instead.
    pub(super) async fn next_turn<'a>(
        self: &'a Arc<Self>,
        task: &TaskRecord,
        hold: Hold<'a>,
        token: &CancellationToken,
    ) -> Result<Option<(Prompt, Plan, Hold<'a>)>, End> {
        let waits_on = self.waits_on(&task.session_id);
        if !waits_on.is_empty() || self.owed_workers(&task.session_id) {
            drop(hold);
            return self.wait_on(task, &waits_on, token).await.map(Some);
        }
        if !self.workers.mail_or_close(&task.id) {
            return Ok(None);
        }
        // The mail joins the prompt as the turn starts.
        let prompt = Prompt::default();
        match self.plan(&task.session_id, &prompt).await {
            Ok(plan) => Ok(Some((prompt, plan, hold))),
            Err(error) => Err(super::unstarted(error)),
        }
    }

    /// Whether workers `session_id` launched in the background still run or have results it has not read.
    pub(super) fn owed_workers(&self, session_id: &str) -> bool {
        self.store
            .tasks_of(session_id)
            .unwrap_or_default()
            .iter()
            .any(|task| task.mode == Mode::Background && (!task.state.is_terminal() || !task.delivered))
    }

    /// Returns once the worker has a message or a held result of its own worker to read.
    async fn news(&self, task: &TaskRecord) {
        loop {
            // Made before the check, so news arriving between the check and the wait still wakes it.
            let came = self.workers.mail_came.notified();
            let held = self
                .store
                .held_tasks(&task.session_id)
                .is_ok_and(|held| !held.is_empty());
            if held || self.workers.has_mail(&task.id) {
                return;
            }
            came.await;
        }
    }

    /// Gives the worker's slots back until one of `commands` ends, it is sent a message or one of its workers'
    /// results comes, then takes them again and plans the turn that reads it; `Err` is how the worker ends instead.
    async fn wait_on<'a>(
        self: &'a Arc<Self>,
        task: &TaskRecord,
        commands: &[Arc<Handle>],
        token: &CancellationToken,
    ) -> Result<(Prompt, Plan, Hold<'a>), End> {
        let stopped = || (TaskState::Stopped, STOPPED.to_string(), "stopped");
        // Only what it waits on outlives its turn.
        for handle in self.processes.of(&task.session_id) {
            if !handle.wake {
                handle.stop();
            }
        }
        self.browsers.stop_session(&task.session_id);
        self.mark_waiting(task, true);
        self.nudge_busy(&task.parent_session_id, task.generation);

        let told = tokio::select! {
            ended = first_end(commands, token), if !commands.is_empty() => if ended { false } else { return Err(stopped()) },
            () = self.news(task) => true,
            () = token.cancelled() => return Err(stopped()),
        };
        let hold = self.take_hold(task, token).await.ok_or_else(stopped)?;
        self.mark_waiting(task, false);
        let prompt = Prompt {
            parts: exits(commands, told),
            ..Prompt::default()
        };

        match self.plan(&task.session_id, &prompt).await {
            Ok(plan) => Ok((prompt, plan, hold)),
            Err(error) => Err(super::unstarted(error)),
        }
    }

    fn mark_waiting(&self, task: &TaskRecord, waiting: bool) {
        if self.store.set_task_waiting(&task.id, waiting).unwrap_or(false) {
            self.publish_task(&task.id);
        }
    }

    /// Sets how many workers the conversation keeps busy and, when fewer are working now, tells it at once.
    pub fn set_keep_busy(self: &Arc<Self>, id: &str, count: u8) -> rusqlite::Result<Option<Session>> {
        let session = self.store.set_session_keep_busy(id, count)?;
        if session.is_some() {
            self.workers.forget_busy(id);
            let (_, generation) = self.worker_scope(id);
            self.nudge_busy(id, generation);
        }

        Ok(session)
    }

    /// Tells an idle `parent` to start more workers when fewer are working than it keeps busy, unless it was
    /// stopped since `generation`. A busy one hears it with its next worker's result.
    pub(super) fn nudge_busy(self: &Arc<Self>, parent: &str, generation: i64) {
        if self.turns.is_running(parent) {
            return;
        }
        let Some(scope) = self.scope_at(parent, generation) else {
            return;
        };
        let Some(text) = self.busy_note(parent) else {
            return;
        };

        let (engine, parent) = (self.clone(), parent.to_string());
        tokio::spawn(async move {
            let prompt = Prompt {
                parts: vec![Part::Nudge { text }],
                model: None,
                variant: None,
                agent: None,
                submission_id: None,
                worktree: false,
            };
            let how = Admission {
                parent: Some(&scope),
                ..Admission::default()
            };
            let _ = engine.admit(&parent, prompt, how).await;
        });
    }

    /// What `parent` is told when fewer of its background workers are running or queued than it keeps busy, at most
    /// once per [`BUSY_EVERY`].
    pub(super) fn busy_note(&self, parent: &str) -> Option<String> {
        let session = self.store.session(parent).ok().flatten()?;
        let want = usize::from(session.keep_busy);
        if want == 0 || session.archived_at.is_some() {
            return None;
        }
        let tasks = self.store.tasks_of(parent).ok()?;
        let count = |state| {
            tasks
                .iter()
                .filter(|task| task.mode == Mode::Background && task.state == state)
                .count()
        };
        let (running, queued, waiting) = (
            count(TaskState::Running),
            count(TaskState::Queued),
            count(TaskState::Waiting),
        );

        (running + queued < want && self.workers.tell_busy(parent, BUSY_EVERY)).then(|| {
            format!(
                "Keep busy: {running} of the {want} subagents this conversation keeps working are running \
                 ({waiting} waiting on commands they started, {queued} queued). Start more from the backlog now, \
                 each with `run_in_background: true`. If nothing else can start yet, say why in one line and end \
                 your turn."
            )
        })
    }
}

/// Waits until one of `commands` has ended; `false` if `token` stops it first.
async fn first_end(commands: &[Arc<Handle>], token: &CancellationToken) -> bool {
    loop {
        let waits = commands
            .iter()
            .map(|handle| Box::pin(handle.wait(None, WAIT_ROUND, token)));
        match futures_util::future::select_all(waits).await.0 {
            Waited::Ended => return true,
            Waited::Aborted => return false,
            Waited::Matched | Waited::TimedOut => {}
        }
    }
}

/// How the commands that ended did, as the prompt that runs the worker again; one woken by a message or a result
/// may have none.
fn exits(commands: &[Arc<Handle>], told: bool) -> Vec<Part> {
    let parts: Vec<Part> = commands
        .iter()
        .filter(|handle| handle.exit().is_some() && handle.claim_report())
        .map(|handle| exit_part(handle))
        .collect();
    if parts.is_empty() && !told {
        return vec![Part::Continuation {
            text: "The command you were waiting on ended.".into(),
        }];
    }

    parts
}
