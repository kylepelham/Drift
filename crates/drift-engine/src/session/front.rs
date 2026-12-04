//! The user's moves between the front and the background while a conversation works: a command or subagent its turn
//! is waiting for goes on in the background and the turn carries on, or the turn waits for one it left running in the
//! background before its next step, as if it had waited for it in the first place.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::tasks::Mode;
use super::turn::{Admission, Prompt};
use crate::Engine;
use crate::background::Watching;

/// How often a turn waiting for what the user brought to the front looks again.
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// Why a subagent moved runs in the background, as its task records it.
pub(crate) const MOVED_REASON: &str = "moved to the background by the user";
/// What a launching call returns for a worker the user moved, in place of its result.
pub(crate) const MOVED: &str = "moved";

/// A running call's `moved` token and the task a `task` call runs, by session and call.
type MovableCalls = HashMap<(String, String), (CancellationToken, Option<String>)>;

#[derive(Default)]
pub struct Fronts {
    /// Calls running in front of their turn that may go on in the background, by session and call, with the task a
    /// `task` call runs.
    movable: Mutex<MovableCalls>,
    /// What each session's running turn waits for before its next step.
    awaited: Mutex<HashMap<String, Vec<Awaited>>>,
}

/// What the user can bring to the front.
pub enum Front {
    Process(String),
    Task(String),
}

/// Something a turn waits for; a process is watched, so its end is told here and not also as a prompt of its own.
enum Awaited {
    Process(Watching),
    Task(String),
}

/// A call that may go on in the background while it runs; dropping it ends that.
pub(crate) struct Movable<'a> {
    fronts: &'a Fronts,
    key: (String, String),
    pub moved: CancellationToken,
}

#[derive(Debug, thiserror::Error)]
pub enum FrontError {
    #[error("no call of this conversation is running in front that can go on in the background")]
    NoCall,
    #[error("no command or subagent of this conversation by that id is running in the background")]
    NotRunning,
    #[error("the conversation is not working now, so nothing waits; it hears when this ends")]
    Idle,
    #[error("background work is turned off in Settings")]
    Off,
    #[error(transparent)]
    Store(#[from] rusqlite::Error),
}

impl Fronts {
    /// Lets the call go on in the background until the guard drops; `task` is the worker a `task` call runs.
    pub(crate) fn movable(&self, session_id: &str, call_id: &str, task: Option<&str>) -> Movable<'_> {
        let key = (session_id.to_string(), call_id.to_string());
        let moved = CancellationToken::new();
        self.movable
            .lock()
            .unwrap()
            .insert(key.clone(), (moved.clone(), task.map(str::to_string)));

        Movable {
            fronts: self,
            key,
            moved,
        }
    }

    /// A turn that ended waits for nothing; the ends it was waiting for are told as they would have been.
    pub(crate) fn forget(&self, session_id: &str) {
        self.awaited.lock().unwrap().remove(session_id);
    }
}

impl Drop for Movable<'_> {
    fn drop(&mut self) {
        self.fronts.movable.lock().unwrap().remove(&self.key);
    }
}

impl Awaited {
    fn same(&self, other: &Awaited) -> bool {
        match (self, other) {
            (Self::Process(one), Self::Process(two)) => one.id == two.id,
            (Self::Task(one), Self::Task(two)) => one == two,
            _ => false,
        }
    }
}

impl Engine {
    /// Lets a command or subagent its turn is waiting for go on in the background: the call returns now saying so,
    /// and the turn carries on, so the user can steer it or ask it something meanwhile.
    pub fn to_background(&self, session_id: &str, call_id: &str) -> Result<(), FrontError> {
        let key = (session_id.to_string(), call_id.to_string());
        let found = self.fronts.movable.lock().unwrap().get(&key).cloned();
        let (moved, task) = found.ok_or(FrontError::NoCall)?;
        match task {
            Some(task_id) => {
                if !self.background_enabled() {
                    return Err(FrontError::Off);
                }
                if !self.store.set_task_background(&task_id, MOVED_REASON)? {
                    return Err(FrontError::NoCall);
                }
                self.publish_task(&task_id);
            }
            None if !self.background_processes() => return Err(FrontError::Off),
            None => {}
        }

        moved.cancel();
        Ok(())
    }

    /// Makes the running turn wait, before its next step, for a command or subagent it left in the background.
    pub fn to_front(&self, session_id: &str, front: Front) -> Result<(), FrontError> {
        if !self.turns.is_running(session_id) {
            return Err(FrontError::Idle);
        }
        let awaited = match front {
            Front::Process(id) => {
                let handle = self
                    .processes
                    .get(&id)
                    .filter(|handle| handle.session_id == session_id && handle.exit().is_none())
                    .ok_or(FrontError::NotRunning)?;
                Awaited::Process(handle.watch())
            }
            Front::Task(id) => {
                let task = self
                    .store
                    .task(&id)?
                    .filter(|task| {
                        task.parent_session_id == session_id
                            && task.mode == Mode::Background
                            && !task.state.is_terminal()
                    })
                    .ok_or(FrontError::NotRunning)?;
                Awaited::Task(task.id)
            }
        };

        let mut awaited_by = self.fronts.awaited.lock().unwrap();
        let list = awaited_by.entry(session_id.to_string()).or_default();
        if !list.iter().any(|waiting| waiting.same(&awaited)) {
            list.push(awaited);
        }
        Ok(())
    }

    /// Before a step, waits until everything the user brought to the front has ended and its end reached the turn.
    pub(super) async fn wait_in_front(self: &Arc<Self>, session_id: &str, abort: &CancellationToken) {
        while self.settle_front(session_id).await {
            tokio::select! {
                () = tokio::time::sleep(LOOK_EVERY) => {}
                () = abort.cancelled() => {
                    self.fronts.forget(session_id);
                    return;
                }
            }
        }
    }

    /// Tells the turn how the awaited commands that ended went, and whether anything is still awaited.
    async fn settle_front(self: &Arc<Self>, session_id: &str) -> bool {
        let awaited = self
            .fronts
            .awaited
            .lock()
            .unwrap()
            .remove(session_id)
            .unwrap_or_default();
        if awaited.is_empty() {
            return false;
        }

        let (ended, waiting): (Vec<Awaited>, Vec<Awaited>) =
            awaited.into_iter().partition(|awaited| self.front_ended(awaited));
        let told: Vec<_> = ended
            .iter()
            .filter_map(|ended| match ended {
                Awaited::Process(handle) if handle.claim_report() => Some(super::processes::exit_part(handle)),
                _ => None,
            })
            .collect();
        let still = !waiting.is_empty();
        if still {
            self.fronts
                .awaited
                .lock()
                .unwrap()
                .entry(session_id.to_string())
                .or_default()
                .extend(waiting);
        }
        if !told.is_empty() {
            self.tell_turn(session_id, told).await;
        }
        drop(ended);

        still
    }

    /// A command has ended; a subagent has ended and its result reached the turn, or is held.
    fn front_ended(&self, awaited: &Awaited) -> bool {
        match awaited {
            Awaited::Process(handle) => handle.exit().is_some(),
            Awaited::Task(id) => self
                .store
                .task(id)
                .ok()
                .flatten()
                .is_none_or(|task| task.state.is_terminal() && (task.delivered || task.held)),
        }
    }

    /// Steers how awaited commands ended into the running turn, which reads them at its next step.
    async fn tell_turn(self: &Arc<Self>, session_id: &str, parts: Vec<super::types::Part>) {
        let prompt = Prompt {
            parts,
            model: None,
            variant: None,
            agent: None,
            submission_id: None,
            worktree: false,
        };
        let how = Admission {
            steer_only: true,
            ..Admission::default()
        };

        let _ = self.admit(session_id, prompt, how).await;
    }
}
