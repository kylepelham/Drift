//! Model-launched workers: foreground tasks wait; background tasks continue while the parent works.
//! Results are delivered once, when the parent can accept them.
//! Permissions follow the parent link; cancellation follows the owner rather than the launching turn.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;

use super::turn::{Prompt, TurnEnd, TurnError};
use super::types::{Ending, MessageStatus, Part, PartRow, Role, ToolStatus};
use crate::Engine;
use crate::event::Event;

/// Background workers running at once across the engine unless Settings say otherwise; more wait their turn.
pub const DEFAULT_BACKGROUND_LIMIT: usize = 4;
/// The most background workers Settings may allow at once; the engine streamed 48 agents with every read unslowed.
pub const MAX_BACKGROUND_LIMIT: usize = 64;
pub const BACKGROUND_TASKS_KEY: &str = "backgroundTasks";
pub const BACKGROUND_LIMIT_KEY: &str = "backgroundTaskLimit";
/// How many levels of subagents a conversation may have: 1, its own only, up to [`MAX_DELEGATION_DEPTH`].
pub const DELEGATION_DEPTH_KEY: &str = "delegationDepth";
pub const MAX_DELEGATION_DEPTH: u8 = 3;
/// How many subagents with each tag run at once, by tag; a tag not named has no limit of its own.
pub const TAG_LIMITS_KEY: &str = "taskTagLimits";
/// How much of a worker's final reply comes back verbatim.
const RESULT_CHARS: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Foreground,
    Background,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Foreground => "foreground",
            Self::Background => "background",
        }
    }

    pub fn parse(text: &str) -> Self {
        if text == "background" {
            Self::Background
        } else {
            Self::Foreground
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// Launched in the background and waiting for a free slot.
    Queued,
    Running,
    /// Waiting on a command it started with `wake`; it holds no slot until the command ends and it runs again.
    Waiting,
    Replied,
    Failed,
    Stopped,
    /// The engine stopped while it ran; it is never rerun by itself.
    Interrupted,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Replied => "replied",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
            Self::Interrupted => "interrupted",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "waiting" => Self::Waiting,
            "replied" => Self::Replied,
            "stopped" => Self::Stopped,
            "interrupted" => Self::Interrupted,
            _ => Self::Failed,
        }
    }

    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Queued | Self::Running | Self::Waiting)
    }
}

/// One worker: who launched it, how it runs and why, how it ended, and whether its parent has it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecord {
    pub id: String,
    pub parent_session_id: String,
    /// The worker's own transcript.
    pub session_id: String,
    /// The `task` call that launched it.
    pub call_id: String,
    pub description: String,
    pub agent: String,
    pub mode: Mode,
    /// Why this mode: `requested`, `agent default`, `default`, `background turned off`, or `user` when the user started it.
    pub reason: String,
    pub state: TaskState,
    /// Left out of a session's task list, which no screen reads it from; `GET /tasks/{id}` and `task.updated` carry it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// Once it has ended, the files its transcript changed, so a turn lists them without loading that transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<Vec<WorkerEdit>>,
    /// The result reached the parent (as the call's own result, or delivered later).
    pub delivered: bool,
    /// Kept from waking a stopped parent; it goes along with the parent's next prompt instead.
    pub held: bool,
    /// Why this owed result has not been handed over yet; it is retried when that may have changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_error: Option<String>,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    /// The owner's Stop count when it was launched.
    #[serde(skip)]
    pub generation: i64,
    /// What it uses that Settings may cap, such as `gpu`; it waits while a tag's subagents are at its limit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ModeError {
    #[error("background tasks are turned off in Settings; run this task in the foreground")]
    BackgroundDisabled,
}

/// A worker run in front of the call that launched it: that call's stop, and the user's move to the background when
/// it may go on there.
pub(crate) struct InFront<'a> {
    pub stop: &'a CancellationToken,
    pub moved: Option<&'a CancellationToken>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum WorkerAdmissionError {
    #[error("The subagent was stopped before it finished.")]
    Stopped,
    #[error("The subagent could not start: {0}")]
    Plan(TurnError),
}

/// Chooses how a worker runs and why: an explicit choice, then the agent's default, then foreground.
/// The prompt's wording never decides the mode.
pub fn resolve_mode(
    explicit: Option<bool>,
    agent_default: Option<bool>,
    enabled: bool,
) -> Result<(Mode, &'static str), ModeError> {
    match (explicit, agent_default) {
        (Some(true), _) if !enabled => Err(ModeError::BackgroundDisabled),
        (Some(true), _) => Ok((Mode::Background, "requested")),
        (Some(false), _) => Ok((Mode::Foreground, "requested")),
        (None, Some(true)) if enabled => Ok((Mode::Background, "agent default")),
        (None, Some(true)) => Ok((Mode::Foreground, "background turned off")),
        (None, Some(false)) => Ok((Mode::Foreground, "agent default")),
        (None, None) => Ok((Mode::Foreground, "default")),
    }
}

/// Shared slots, owners' stop scopes, each worker's own stop, and who is handing each result over.
pub struct Workers {
    slots: tokio::sync::Semaphore,
    limit: Mutex<SlotLimit>,
    /// Also the fence: a Stop and the last check before a prompt is admitted both hold it.
    owners: Mutex<HashMap<String, Owner>>,
    tokens: Mutex<HashMap<String, CancellationToken>>,
    claims: Mutex<HashMap<String, Claim>>,
    /// How many workers hold each tag, and the wake for those waiting when one lets go or the limits change.
    tagged: Mutex<HashMap<String, usize>>,
    tag_freed: tokio::sync::Notify,
    /// When each conversation that keeps workers busy was last told it has too few.
    busy_told: Mutex<HashMap<String, std::time::Instant>>,
    /// Messages each worker was sent that no turn of its own has read; absent once it can read no more.
    mail: Mutex<HashMap<String, Vec<String>>>,
    mail_came: tokio::sync::Notify,
}

/// A worker's hold on its tags, given back when it is dropped.
pub(crate) struct TagSlots<'a> {
    workers: &'a Workers,
    tags: Vec<String>,
}

impl Drop for TagSlots<'_> {
    fn drop(&mut self) {
        let mut tagged = self.workers.tagged.lock().unwrap();
        for tag in &self.tags {
            if let Some(count) = tagged.get_mut(tag) {
                *count -= 1;
                if *count == 0 {
                    tagged.remove(tag);
                }
            }
        }
        drop(tagged);
        self.workers.tag_freed.notify_waiters();
    }
}

/// What a running worker holds: its tags' slots, and a shared slot when it runs in the background.
/// A worker waiting on a command gives it all back.
pub(crate) struct Hold<'a> {
    workers: &'a Workers,
    permit: Option<tokio::sync::SemaphorePermit<'a>>,
    _tags: TagSlots<'a>,
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        if let Some(permit) = self.permit.take() {
            self.workers.release(permit);
        }
    }
}

/// What an owner's background workers run under: a token its Stop cancels, and its durable Stop count.
pub(crate) struct Owner {
    token: CancellationToken,
    generation: i64,
}

pub(crate) type Owners = HashMap<String, Owner>;

/// The slot count Settings ask for, and how many slots still held by running workers must be retired to reach it.
struct SlotLimit {
    size: usize,
    owed: usize,
}

/// Why a new background limit was not applied.
#[derive(Debug, thiserror::Error)]
pub enum LimitError {
    #[error("the background task limit must be from 1 to {MAX_BACKGROUND_LIMIT}")]
    OutOfRange,
    #[error("each tag needs its own name, ignoring case and spaces, and a limit from 1 to {MAX_BACKGROUND_LIMIT}")]
    TagOutOfRange,
    #[error(transparent)]
    Store(#[from] rusqlite::Error),
}

/// Who is handing a finished result to its parent. One at a time, so it lands once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Claimant {
    /// The engine, as a prompt to the parent.
    Automatic,
    /// A call of the parent's, as its result (`task_output`, or the foreground `task` call itself).
    Call { session_id: String, call_id: String },
}

impl Claimant {
    pub(crate) fn call(session_id: &str, call_id: &str) -> Self {
        Self::Call {
            session_id: session_id.into(),
            call_id: call_id.into(),
        }
    }
}

impl Workers {
    /// Workers with `limit` slots; [`Workers::resize`] changes it later.
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            slots: tokio::sync::Semaphore::new(limit),
            limit: Mutex::new(SlotLimit { size: limit, owed: 0 }),
            owners: Mutex::default(),
            tokens: Mutex::default(),
            claims: Mutex::default(),
            tagged: Mutex::default(),
            tag_freed: tokio::sync::Notify::new(),
            busy_told: Mutex::default(),
            mail: Mutex::default(),
            mail_came: tokio::sync::Notify::new(),
        }
    }

    /// Whether `parent` may be told it has too few workers now, at most once per `every`; telling it is recorded.
    pub(crate) fn tell_busy(&self, parent: &str, every: std::time::Duration) -> bool {
        let mut told = self.busy_told.lock().unwrap();
        let now = std::time::Instant::now();
        if told.get(parent).is_some_and(|at| now.duration_since(*at) < every) {
            return false;
        }
        told.insert(parent.to_string(), now);
        true
    }

    /// Lets `parent` be told again at once, as when its count was just set.
    pub(crate) fn forget_busy(&self, parent: &str) {
        self.busy_told.lock().unwrap().remove(parent);
    }

    /// Waits until each of `tags` is under its limit, then holds them all; `None` if `token` stops it first.
    pub(crate) async fn take_tags(
        &self,
        tags: &[String],
        limits: impl Fn() -> BTreeMap<String, usize>,
        token: &CancellationToken,
    ) -> Option<TagSlots<'_>> {
        loop {
            // Made before the check, so a slot freed between the check and the wait still wakes it.
            let freed = self.tag_freed.notified();
            if self.try_tags(tags, &limits()) {
                return Some(TagSlots {
                    workers: self,
                    tags: tags.to_vec(),
                });
            }
            tokio::select! {
                () = freed => {}
                () = token.cancelled() => return None,
            }
        }
    }

    fn try_tags(&self, tags: &[String], limits: &BTreeMap<String, usize>) -> bool {
        let mut tagged = self.tagged.lock().unwrap();
        let full = |tag: &String| {
            limits
                .get(tag)
                .is_some_and(|limit| tagged.get(tag).copied().unwrap_or(0) >= *limit)
        };
        if tags.iter().any(full) {
            return false;
        }
        for tag in tags {
            *tagged.entry(tag.clone()).or_default() += 1;
        }

        true
    }

    /// Changes how many workers run at once. Running workers are never stopped: a smaller limit takes
    /// its slots back as they finish, and a larger one starts queued workers at once.
    pub(crate) fn resize(&self, size: usize) {
        let mut limit = self.limit.lock().unwrap();
        let current = limit.size;
        limit.size = size;

        // Growing first cancels slots still owed from an earlier shrink, then adds the rest.
        if size > current {
            let extra = size - current;
            let repaid = extra.min(limit.owed);
            limit.owed -= repaid;
            self.slots.add_permits(extra - repaid);
            return;
        }

        // Shrinking takes free slots now and the rest from workers as they finish.
        let surplus = current - size;
        let taken = self.slots.forget_permits(surplus);
        limit.owed += surplus - taken;
    }

    /// Gives a finished worker's slot back, or retires it while a smaller limit is still owed slots.
    fn release(&self, permit: tokio::sync::SemaphorePermit<'_>) {
        let mut limit = self.limit.lock().unwrap();
        if limit.owed > 0 {
            limit.owed -= 1;
            permit.forget();
        }
    }

    pub(crate) fn fence(&self) -> std::sync::MutexGuard<'_, Owners> {
        self.owners.lock().unwrap()
    }

    /// Gives a worker its own stop before it is queued. A Stop that came first leaves it stopped.
    pub(crate) fn register(&self, task_id: &str, token: &CancellationToken) {
        let mut tokens = self.tokens.lock().unwrap();
        if tokens.get(task_id).is_some_and(CancellationToken::is_cancelled) {
            token.cancel();
        }

        tokens.insert(task_id.into(), token.clone());
        drop(tokens);
        self.open_mail(task_id);
    }

    /// Stops one worker wherever it is; a Stop for one not yet registered waits for it.
    pub(crate) fn cancel(&self, task_id: &str) -> bool {
        let mut tokens = self.tokens.lock().unwrap();
        let token = tokens.entry(task_id.into()).or_default();
        let live = !token.is_cancelled();

        token.cancel();
        live
    }

    pub(crate) fn forget(&self, task_id: &str) {
        self.tokens.lock().unwrap().remove(task_id);
        self.close_mail(task_id);
    }

    /// Takes the right to hand `task_id`'s result over; `false` if someone else has it, who is then asked to try again.
    pub(crate) fn claim(&self, task_id: &str, claimant: Claimant) -> bool {
        let mut claims = self.claims.lock().unwrap();

        match claims.get_mut(task_id) {
            // A call may claim what it already holds; two automatic attempts never run at once.
            Some(claim) if claim.holder == claimant && claimant != Claimant::Automatic => true,
            Some(claim) => {
                claim.again = true;
                false
            }
            None => {
                claims.insert(
                    task_id.into(),
                    Claim {
                        holder: claimant,
                        again: false,
                    },
                );
                true
            }
        }
    }

    pub(crate) fn holds(&self, task_id: &str, claimant: &Claimant) -> bool {
        self.claims
            .lock()
            .unwrap()
            .get(task_id)
            .is_some_and(|claim| claim.holder == *claimant)
    }

    /// Gives up `claimant`'s claim; `true` if someone found it taken meanwhile and wants another try.
    pub(crate) fn release_where_task(&self, task_id: &str, claimant: &Claimant) -> bool {
        let mut claims = self.claims.lock().unwrap();
        match claims.get(task_id) {
            Some(claim) if claim.holder == *claimant => claims.remove(task_id).is_some_and(|claim| claim.again),
            _ => false,
        }
    }

    /// Gives up every claim `matches` selects; returns the tasks given up.
    fn release_where(&self, matches: impl Fn(&Claimant) -> bool) -> Vec<String> {
        let mut claims = self.claims.lock().unwrap();
        let released: Vec<String> = claims
            .iter()
            .filter(|(_, claim)| matches(&claim.holder))
            .map(|(task, _)| task.clone())
            .collect();
        for task in &released {
            claims.remove(task);
        }

        released
    }
}

/// Who holds a result, and whether anyone asked for it while it was held.
struct Claim {
    holder: Claimant,
    again: bool,
}

/// The owner's entry, its Stop count read from the store the first time it is needed.
fn owner_entry<'a>(owners: &'a mut Owners, store: &crate::store::Store, owner: &str) -> &'a mut Owner {
    owners.entry(owner.into()).or_insert_with(|| Owner {
        token: CancellationToken::new(),
        generation: store.stop_generation(owner).unwrap_or(0),
    })
}

/// Whether every tag has a name no other tag shares once trimmed and lowercased, and a limit Settings allows.
pub(crate) fn valid_tag_limits(limits: &BTreeMap<String, usize>) -> bool {
    let named = limits
        .iter()
        .all(|(tag, limit)| !tag.trim().is_empty() && (1..=MAX_BACKGROUND_LIMIT).contains(limit));
    let distinct = limits
        .keys()
        .map(|tag| task_tag(tag))
        .collect::<std::collections::BTreeSet<_>>();

    named && distinct.len() == limits.len()
}

/// A tag as it is kept and compared: trimmed and lowercased.
pub(crate) fn task_tag(tag: &str) -> String {
    tag.trim().to_lowercase()
}

/// The background limit saved in Settings, or the default when none is saved or it is out of range.
pub(crate) fn stored_background_limit(store: &crate::store::Store) -> usize {
    let saved: Option<usize> = store.setting(BACKGROUND_LIMIT_KEY).ok().flatten();
    saved
        .filter(|limit| (1..=MAX_BACKGROUND_LIMIT).contains(limit))
        .unwrap_or(DEFAULT_BACKGROUND_LIMIT)
}

impl Engine {
    pub fn background_enabled(&self) -> bool {
        self.store.setting(BACKGROUND_TASKS_KEY).ok().flatten().unwrap_or(true)
    }

    /// How many background workers run at once.
    pub fn background_limit(&self) -> usize {
        stored_background_limit(&self.store)
    }

    /// How many levels of subagents a conversation may have, all three unless set; 1 keeps delegation to the conversation itself.
    pub fn delegation_depth(&self) -> u8 {
        let saved: Option<u8> = self.store.setting(DELEGATION_DEPTH_KEY).ok().flatten();
        saved
            .filter(|depth| (1..=MAX_DELEGATION_DEPTH).contains(depth))
            .unwrap_or(MAX_DELEGATION_DEPTH)
    }

    /// Whether `session` may hand work on: a conversation always, a subagent while the depth setting allows.
    pub fn may_delegate(&self, session: &super::types::Session) -> bool {
        self.worker_depth(session) < self.delegation_depth()
    }

    /// How many subagent levels down `session` is: 0 for a conversation, 1 for its subagent, and so on.
    fn worker_depth(&self, session: &super::types::Session) -> u8 {
        let mut depth = 0;
        let mut current = Some(session.clone());
        while let Some(worker) = current.filter(|worker| worker.visibility == super::types::Visibility::Hidden) {
            depth += 1;
            if depth > MAX_DELEGATION_DEPTH {
                break;
            }
            current = worker
                .parent_id
                .and_then(|parent| self.store.session(&parent).ok().flatten());
        }

        depth
    }

    /// How many subagents with each tag run at once, by tag.
    pub fn task_tag_limits(&self) -> BTreeMap<String, usize> {
        self.store.setting(TAG_LIMITS_KEY).ok().flatten().unwrap_or_default()
    }

    /// Saves the per-tag limits, tags trimmed and lowercased, and starts any worker they now let through.
    pub fn set_task_tag_limits(&self, limits: &BTreeMap<String, usize>) -> Result<(), LimitError> {
        if !valid_tag_limits(limits) {
            return Err(LimitError::TagOutOfRange);
        }
        let limits: BTreeMap<String, usize> = limits.iter().map(|(tag, limit)| (task_tag(tag), *limit)).collect();

        self.store.set_setting(TAG_LIMITS_KEY, &limits)?;
        self.workers.tag_freed.notify_waiters();
        Ok(())
    }

    /// Saves a new background limit and applies it to the slots straight away.
    pub fn set_background_limit(&self, limit: usize) -> Result<(), LimitError> {
        if !(1..=MAX_BACKGROUND_LIMIT).contains(&limit) {
            return Err(LimitError::OutOfRange);
        }

        self.store.set_setting(BACKGROUND_LIMIT_KEY, &limit)?;
        self.workers.resize(limit);
        Ok(())
    }

    /// The token a new background worker of `owner` descends from, and the owner's Stop count now.
    pub(crate) fn worker_scope(&self, owner: &str) -> (CancellationToken, i64) {
        let mut owners = self.workers.fence();
        let entry = owner_entry(&mut owners, &self.store, owner);

        (entry.token.clone(), entry.generation)
    }

    /// The owner's scope if it has not been stopped since `generation`, which a restart does not reset.
    pub(super) fn scope_at(&self, owner: &str, generation: i64) -> Option<CancellationToken> {
        let mut owners = self.workers.fence();
        let entry = owner_entry(&mut owners, &self.store, owner);

        (entry.generation == generation).then(|| entry.token.clone())
    }

    /// Plans a worker under its own token, then queues it or runs it to the end in front of `front`; `Err` is why it
    /// could not start.
    pub(crate) async fn admit_worker(
        self: &Arc<Self>,
        task: &TaskRecord,
        prompt: Prompt,
        token: CancellationToken,
        front: Option<InFront<'_>>,
    ) -> Result<Option<&'static str>, WorkerAdmissionError> {
        self.workers.register(&task.id, &token);

        let planned = tokio::select! {
            planned = self.plan(&task.session_id, &prompt) => planned,
            () = token.cancelled() => Err(TurnError::Stopped),
        };
        let plan = match planned {
            Ok(plan) => plan,
            Err(error) => {
                let (state, failure) = if error == TurnError::Stopped {
                    (TaskState::Stopped, WorkerAdmissionError::Stopped)
                } else {
                    (TaskState::Failed, WorkerAdmissionError::Plan(error))
                };
                let text = failure.to_string();
                self.end_task(&task.id, state, &text);
                self.workers.forget(&task.id);
                return Err(failure);
            }
        };

        if let (Mode::Foreground, Some(front)) = (task.mode, front) {
            return Ok(Some(self.in_front(task, (prompt, plan), token, front).await));
        }

        let (engine, task) = (self.clone(), task.clone());
        tokio::spawn(async move { engine.work(task, prompt, plan, token).await });

        Ok(None)
    }

    /// The tags `task` waits for: those no running worker above it already holds, whose slot it runs under.
    fn tags_to_take(&self, task: &TaskRecord) -> Vec<String> {
        let mut held = Vec::new();
        let mut parent = task.parent_session_id.clone();
        for _ in 0..=MAX_DELEGATION_DEPTH {
            let Some(ancestor) = self.store.task_for_session(&parent).ok().flatten() else {
                break;
            };
            if ancestor.state == TaskState::Running {
                held.extend(ancestor.tags);
            }
            parent = ancestor.parent_session_id;
        }

        task.tags.iter().filter(|tag| !held.contains(tag)).cloned().collect()
    }

    /// Runs a worker in front of the call that launched it, whose stop reaches it there. Moved to the background first,
    /// the call returns [`super::front::MOVED`] and the worker goes on, handing its result over as a background one's.
    async fn in_front(
        self: &Arc<Self>,
        task: &TaskRecord,
        (prompt, plan): (Prompt, super::turn::Plan),
        token: CancellationToken,
        front: InFront<'_>,
    ) -> &'static str {
        let (engine, record, working) = (self.clone(), task.clone(), token.clone());
        let mut running = tokio::spawn(async move {
            let outcome = engine.drive(&record, prompt, plan, &working).await;
            if engine.moved_to_background(&record.id) {
                engine.deliver(&record.id).await;
            }
            outcome
        });
        let never = CancellationToken::new();
        let moved = front.moved.unwrap_or(&never);

        loop {
            tokio::select! {
                outcome = &mut running => {
                    let outcome = outcome.unwrap_or("failed");
                    return if self.moved_to_background(&task.id) { super::front::MOVED } else { outcome };
                }
                () = moved.cancelled() => return super::front::MOVED,
                () = front.stop.cancelled(), if !token.is_cancelled() => token.cancel(),
            }
        }
    }

    fn moved_to_background(&self, task_id: &str) -> bool {
        self.store
            .task(task_id)
            .ok()
            .flatten()
            .is_some_and(|task| task.mode == Mode::Background)
    }

    /// A queued worker: runs once it has its slots, then hands its result to its parent.
    async fn work(
        self: Arc<Self>,
        task: TaskRecord,
        prompt: Prompt,
        plan: super::turn::Plan,
        token: CancellationToken,
    ) {
        self.drive(&task, prompt, plan, &token).await;
        self.deliver(&task.id).await;
    }

    /// Waits for the worker's slots, then runs it unless it was stopped meanwhile, however the wait ended.
    async fn drive(
        self: &Arc<Self>,
        task: &TaskRecord,
        prompt: Prompt,
        plan: super::turn::Plan,
        token: &CancellationToken,
    ) -> &'static str {
        let hold = self.take_hold(task, token).await.filter(|_| !token.is_cancelled());
        // A foreground worker without tags is recorded running from its launch; any other starts here.
        let started = hold.is_some() && self.store.start_task(&task.id).unwrap_or(false);
        if started {
            self.publish_task(&task.id);
        }
        match hold {
            Some(hold) if started || task.mode == Mode::Foreground => {
                self.run_worker(task, (prompt, plan, hold), token).await
            }
            _ => {
                self.end_task(&task.id, TaskState::Stopped, STOPPED);
                self.workers.forget(&task.id);
                "stopped"
            }
        }
    }

    /// Waits for the worker's tags and, in the background, a shared slot; `None` if it is stopped first.
    async fn take_hold(&self, task: &TaskRecord, token: &CancellationToken) -> Option<Hold<'_>> {
        // Tags first, so a worker waiting on its tag never sits on a shared slot another could use.
        let tags = self
            .workers
            .take_tags(&self.tags_to_take(task), || self.task_tag_limits(), token)
            .await?;
        let permit = match task.mode {
            Mode::Foreground => None,
            Mode::Background => tokio::select! {
                permit = self.workers.slots.acquire() => Some(permit.ok()?),
                () = token.cancelled() => return None,
            },
        };

        Some(Hold {
            workers: &self.workers,
            permit,
            _tags: tags,
        })
    }

    /// Runs an admitted worker's turns to the end under its token, records how it ended, and returns the outcome.
    /// Between turns it may wait on commands it started with `wake`, holding no slot until one ends.
    async fn run_worker(
        self: &Arc<Self>,
        task: &TaskRecord,
        next: (Prompt, super::turn::Plan, Hold<'_>),
        token: &CancellationToken,
    ) -> &'static str {
        let (mut prompt, mut plan, mut hold) = next;
        // The brief is the launching agent's words unless the user typed it; a message it was sent always is.
        let mut from_agent = task.reason != super::command::subagent::USER_REASON;
        let (state, text, outcome) = loop {
            let mail = self.workers.take_mail(&task.id);
            from_agent |= !mail.is_empty();
            prompt.parts.extend(mail);
            let submitted = self
                .submit_planned(&task.session_id, (prompt, plan), token, from_agent)
                .await;
            from_agent = false;
            if let Err(error) = submitted {
                break unstarted(error);
            }
            self.turns.wait_idle(&task.session_id, &CancellationToken::new()).await;
            if token.is_cancelled() || !self.turns.replied(&task.session_id) {
                break self.worker_result(&task.session_id);
            }
            match self.next_turn(task, hold, token).await {
                Ok(Some(next)) => (prompt, plan, hold) = next,
                Ok(None) => break self.worker_result(&task.session_id),
                Err(end) => break end,
            }
        };
        // A subagent's background processes are its own tools; they end with its run, as do workers it left running.
        self.processes.stop_session(&task.session_id);
        self.browsers.stop_session(&task.session_id);
        if self.owed_workers(&task.session_id) {
            self.stop_workers(&mut self.workers.fence(), &task.session_id);
        }
        self.end_task(&task.id, state, &text);
        self.workers.forget(&task.id);

        outcome
    }

    /// Classifies how a worker's turn ended, returning its state, result text and reported outcome.
    /// A stop wins however late it arrives; otherwise the last attempt decides.
    /// An earlier reply never stands in for a later failure, and a reply cut off at its limit is not an answer.
    pub fn worker_result(&self, session_id: &str) -> (TaskState, String, &'static str) {
        let attempt = match (self.turns.take_end(session_id), last_attempt(&self.store, session_id)) {
            (Some(TurnEnd::Stopped), _) => Attempt::Stopped,
            (Some(TurnEnd::Failed), Attempt::Replied(_)) => Attempt::Failed("its turn ended without finishing".into()),
            (_, attempt) => attempt,
        };

        match attempt {
            Attempt::Replied(reply) => (TaskState::Replied, clip(&reply, RESULT_CHARS), "replied"),
            Attempt::Incomplete(partial) => {
                let text = format!(
                    "The subagent stopped at its output limit before finishing; this is not a complete answer. \
                     What it had written:\n\n{}",
                    clip(&partial, RESULT_CHARS)
                );
                (TaskState::Failed, text, "incomplete")
            }
            Attempt::Limited(write_up) => {
                let text = format!(
                    "The subagent kept repeating the same calls with the same results; \
                     this is its account of where it got to, not a complete answer:\n\n{}",
                    clip(&write_up, RESULT_CHARS)
                );
                (TaskState::Failed, text, "incomplete")
            }
            Attempt::Refused => (TaskState::Failed, STOPPED_EARLY.into(), "refused"),
            Attempt::Failed(error) => (TaskState::Failed, format!("The subagent failed: {error}"), "failed"),
            Attempt::Stopped => (TaskState::Stopped, STOPPED.into(), "stopped"),
            Attempt::None => (
                TaskState::Failed,
                "The subagent finished without a reply.".into(),
                "failed",
            ),
        }
    }

    /// Records how a worker ended, once; a later ending (a stop racing a reply) changes nothing.
    pub fn end_task(&self, task_id: &str, state: TaskState, text: &str) {
        let mut tries = 0;
        let ended = loop {
            tries += 1;
            match self.store.finish_task(task_id, state, text) {
                Ok(ended) => break ended,
                Err(error) if tries == 3 => {
                    eprintln!("drift: task {task_id} could not be recorded as ended: {error}");
                    break false;
                }
                Err(_) => {}
            }
        };
        if ended {
            self.publish_task(task_id);
        }
    }

    pub fn publish_task(&self, task_id: &str) {
        if let Ok(Some(task)) = self.store.task(task_id)
            && let Ok(task) = self.with_edits(task)
        {
            self.hub.publish(Event::TaskUpdated { task });
        }
    }

    /// Hands a finished background result to its parent as a prompt, once, unless a call of the parent's is taking it.
    pub async fn deliver(self: &Arc<Self>, task_id: &str) {
        while self.workers.claim(task_id, Claimant::Automatic) {
            // Read after claiming because another call may just have delivered the result.
            if let Ok(Some(task)) = self.store.task(task_id)
                && !task.delivered
                && !task.held
                && task.state.is_terminal()
                && task.mode == Mode::Background
            {
                self.deliver_claimed(&task).await;
            }
            // Retry readiness notifications that arrived while a failed delivery still held its claim.
            if !self.workers.release_where_task(task_id, &Claimant::Automatic) {
                return;
            }
        }
    }

    /// Tries owed background results of `parent`, or of every session, again; each is one attempt, never a loop.
    pub fn retry_deliveries(self: &Arc<Self>, parent: Option<&str>) {
        let Some(runtime) = tokio::runtime::Handle::try_current()
            .ok()
            .or_else(|| self.runtime.get().cloned())
        else {
            return;
        };

        for task in self.store.owed_background(parent).unwrap_or_default() {
            let engine = self.clone();
            runtime.spawn(async move { engine.deliver(&task.id).await });
        }
    }

    async fn deliver_claimed(self: &Arc<Self>, task: &TaskRecord) {
        let owner = &task.parent_session_id;
        // This token cancels both admission and any preceding wait when the owner stops.
        let Some(scope) = self.scope_at(owner, task.generation) else {
            return self.hold(&task.id);
        };

        let to_worker = self
            .store
            .session(owner)
            .ok()
            .flatten()
            .is_some_and(|session| session.visibility == super::types::Visibility::Hidden);
        // A subagent reads its own workers' results in its running turn, else as its next turn starts; never a new one.
        let wakes = !to_worker && matches!(task.state, TaskState::Replied | TaskState::Failed);
        let mut parts = vec![result_part(task)];
        if wakes && let Some(text) = self.busy_note(owner) {
            parts.push(Part::Nudge { text });
        }
        let prompt = Prompt {
            parts,
            model: None,
            variant: None,
            agent: None,
            submission_id: Some(format!("task:{}", task.id)),
            worktree: false,
        };
        let how = super::turn::Admission {
            parent: Some(&scope),
            delivery: Some(&task.id),
            steer_only: !wakes,
            ..super::turn::Admission::default()
        };

        match self.admit(owner, prompt, how).await {
            Ok(_) | Err(TurnError::SubmissionReused) => self.publish_task(&task.id),
            Err(_) if to_worker => self.hold(&task.id),
            Err(TurnError::Stopped) => self.hold(&task.id),
            // The result stays owed with its reason; the parent's next job end or a repair retries it.
            Err(error) => {
                let reason = if error == TurnError::Busy {
                    "the conversation is busy with another job; it goes in when that ends".to_string()
                } else {
                    error.to_string()
                };
                if self.store.set_delivery_error(&task.id, &reason).is_ok() {
                    self.publish_task(&task.id);
                }
            }
        }
    }

    /// Keeps a result from waking its parent; it rides along with the parent's next prompt instead.
    fn hold(&self, task_id: &str) {
        if self.store.hold_task(task_id).unwrap_or(false) {
            self.publish_task(task_id);
        }
        // A subagent waiting between turns takes it now.
        self.workers.mail_came.notify_waiters();
    }

    /// Gives up the claims `claimant` holds. A finished background result left owed goes out by itself.
    pub(super) fn release_claims(self: &Arc<Self>, claimant: &Claimant) {
        for task in self.workers.release_where(|holder| holder == claimant) {
            self.redeliver(&task);
        }
    }

    /// Gives up every claim held by a call of `session_id`.
    pub(super) fn release_claims_of(self: &Arc<Self>, session_id: &str) {
        for task in self
            .workers
            .release_where(|holder| matches!(holder, Claimant::Call { session_id: s, .. } if s == session_id))
        {
            self.redeliver(&task);
        }
    }

    fn redeliver(self: &Arc<Self>, task_id: &str) {
        let owed = self.store.task(task_id).ok().flatten().is_some_and(|task| {
            task.mode == Mode::Background && task.state.is_terminal() && !task.delivered && !task.held
        });

        if owed {
            let (engine, task_id) = (self.clone(), task_id.to_string());
            tokio::spawn(async move { engine.deliver(&task_id).await });
        }
    }

    /// Stops one worker and nothing else, wherever it is: queued, starting, planning or running.
    pub fn stop_task(&self, task_id: &str) -> Result<TaskRecord, TurnError> {
        let task = self.store.task(task_id)?.ok_or(TurnError::NoSession)?;
        if !task.state.is_terminal() {
            self.workers.cancel(task_id);
            if task.state == TaskState::Queued {
                self.end_task(task_id, TaskState::Stopped, STOPPED);
            }
        }

        Ok(self.store.task(task_id)?.unwrap_or(task))
    }

    /// Stops the owner's background workers and counts the Stop durably, so nothing launched before it wakes the owner.
    pub(super) fn stop_workers(&self, owners: &mut Owners, owner: &str) -> bool {
        let running = self
            .store
            .tasks_of(owner)
            .unwrap_or_default()
            .iter()
            .any(|task| task.mode == Mode::Background && !task.state.is_terminal());
        let entry = owner_entry(owners, &self.store, owner);
        entry.generation = self.store.bump_stop_generation(owner).unwrap_or(entry.generation + 1);
        entry.token.cancel();
        entry.token = CancellationToken::new();

        running
    }

    /// Recovers owed results after restart: background results become prompts, foreground results update their call.
    pub async fn recover_tasks(self: &Arc<Self>) {
        for task in self.store.undelivered_tasks().unwrap_or_default() {
            match task.mode {
                Mode::Background => self.deliver(&task.id).await,
                Mode::Foreground => self.recover_foreground(&task),
            }
        }
    }

    /// Writes a foreground result into its launching call if that call's own result never landed.
    fn recover_foreground(&self, task: &TaskRecord) {
        let Ok(call) = self.store.call_part(&task.parent_session_id, &task.call_id) else {
            return;
        };
        let unsettled = |row: &PartRow| {
            matches!(
                row.part,
                Part::ToolCall {
                    status: ToolStatus::Pending | ToolStatus::Running | ToolStatus::Error,
                    ..
                }
            )
        };
        let Some(mut row) = call.filter(unsettled) else {
            // A saved call result needs only its missing delivery acknowledgement repaired.
            let _ = self.store.mark_task_delivered(&task.id);
            return self.publish_task(&task.id);
        };

        let status = if task.state == TaskState::Replied {
            ToolStatus::Done
        } else {
            ToolStatus::Error
        };
        let metadata = super::types::ToolMetadata {
            session_id: Some(task.session_id.clone()),
            task_id: Some(task.id.clone()),
            agent: Some(task.agent.clone()),
            outcome: Some(task.state.as_str().into()),
            mode: Some("foreground".into()),
            ..Default::default()
        };

        self.settle_delivering(
            &mut row,
            super::turn::Settlement::new(
                status,
                Some(task.description.clone()),
                task.result.clone().unwrap_or_default(),
                Some(metadata),
            ),
            Some(&task.id),
        );
    }
}

const STOPPED: &str = "The subagent was stopped before it finished.";

/// How a worker ends when one of its turns could not start.
fn unstarted(error: TurnError) -> (TaskState, String, &'static str) {
    match error {
        TurnError::Stopped => (TaskState::Stopped, STOPPED.to_string(), "stopped"),
        error => (
            TaskState::Failed,
            format!("The subagent could not start: {error}"),
            "failed",
        ),
    }
}
/// Says nothing of a safety filter, so the parent's own reply is not refused in turn.
const STOPPED_EARLY: &str = "The subagent stopped early without finishing. Rephrase the request and try again.";

/// A finished worker's result as the part that carries it into its parent.
pub(super) fn result_part(task: &TaskRecord) -> Part {
    Part::TaskResult {
        task_id: task.id.clone(),
        worker_session_id: task.session_id.clone(),
        description: task.description.clone(),
        outcome: task.state.as_str().into(),
        text: task.result.clone().unwrap_or_default(),
    }
}

/// How a session's last model attempt ended, as its transcript shows it.
pub(crate) enum Attempt {
    Replied(String),
    /// It finished writing only because it hit the output limit; the text is partial.
    Incomplete(String),
    /// The repeat check stopped it; the text is its write-up of unfinished work.
    Limited(String),
    /// A provider's safety filter ended it or blocked the request; what it wrote is dropped, lest it trip the filter again.
    Refused,
    Failed(String),
    Stopped,
    None,
}

/// Judges by the last attempt alone, skipping finished summaries as bookkeeping.
/// A stopped or failed attempt is how the session last ended.
pub(crate) fn last_attempt(store: &crate::store::Store, session_id: &str) -> Attempt {
    let transcript = store.transcript(session_id).unwrap_or_default();
    let Some(last) = transcript.iter().rev().find(|message| {
        message.info.role == Role::Assistant && !(message.info.summary && message.info.status == MessageStatus::Done)
    }) else {
        return Attempt::None;
    };

    let text = || {
        last.parts
            .iter()
            .filter_map(|row| match &row.part {
                Part::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    match last.info.status {
        MessageStatus::Done if last.info.ending == Some(Ending::Refused) => Attempt::Refused,
        MessageStatus::Done if last.info.ending == Some(Ending::Limit) => Attempt::Limited(text()),
        // New replies carry a typed ending; older replies are recognised by their error text.
        MessageStatus::Done if last.info.ending == Some(Ending::Length) || last.info.error.is_some() => {
            Attempt::Incomplete(text())
        }
        MessageStatus::Done => Attempt::Replied(text()),
        MessageStatus::Error | MessageStatus::Paused => match last.info.error.clone() {
            Some(error) if crate::llm::mentions_safety_block(&error) => Attempt::Refused,
            error => Attempt::Failed(error.unwrap_or_else(|| "unknown error".into())),
        },
        MessageStatus::Aborted => Attempt::Stopped,
        MessageStatus::Streaming => Attempt::None,
    }
}

pub(crate) fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.into();
    }

    let kept: String = text.chars().take(max).collect();
    format!("{kept}\n\n(truncated)")
}

mod edits;
mod mail;
pub use mail::Told;
mod waiting;
pub use edits::WorkerEdit;

#[cfg(test)]
mod tests;
