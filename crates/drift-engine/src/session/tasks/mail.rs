//! Messages a conversation sends one of its running workers: steered into its turn when one runs, else read before
//! its next one, which a worker waiting on a command wakes for.

use std::sync::Arc;

use super::{TaskRecord, Workers};
use crate::Engine;
use crate::session::turn::{Admission, Prompt, TurnError};
use crate::session::types::Part;

/// Where a message to a worker went.
#[derive(Debug, PartialEq)]
pub enum Told {
    /// Into the turn it is running.
    Steered,
    /// Kept for the turn it runs next.
    Kept,
    /// Nowhere: it had already ended.
    Ended,
}

impl Workers {
    /// Opens a worker's mailbox; one already open keeps what it holds.
    pub(super) fn open_mail(&self, task_id: &str) {
        self.mail.lock().unwrap().entry(task_id.into()).or_default();
    }

    /// Keeps `text` for the worker's next turn; `false` once its mailbox is closed.
    fn post(&self, task_id: &str, text: &str) -> bool {
        let posted = self
            .mail
            .lock()
            .unwrap()
            .get_mut(task_id)
            .map(|letters| letters.push(text.into()))
            .is_some();
        self.mail_came.notify_waiters();

        posted
    }

    /// What the worker has been sent and not yet read, as prompt parts.
    pub(super) fn take_mail(&self, task_id: &str) -> Vec<Part> {
        let letters = self
            .mail
            .lock()
            .unwrap()
            .get_mut(task_id)
            .map(std::mem::take)
            .unwrap_or_default();

        letters.into_iter().map(|text| Part::Text { text }).collect()
    }

    /// What the worker has not read yet is kept for its next turn: `true`. With nothing, its mailbox closes so
    /// later messages are refused: `false`.
    pub(super) fn mail_or_close(&self, task_id: &str) -> bool {
        let mut mail = self.mail.lock().unwrap();
        if mail.get(task_id).is_some_and(|letters| !letters.is_empty()) {
            return true;
        }
        mail.remove(task_id);

        false
    }

    pub(super) fn close_mail(&self, task_id: &str) {
        self.mail.lock().unwrap().remove(task_id);
    }

    /// Returns once the worker has a message waiting.
    pub(super) async fn mail_waiting(&self, task_id: &str) {
        loop {
            // Made before the check, so a message posted between the check and the wait still wakes it.
            let came = self.mail_came.notified();
            if self
                .mail
                .lock()
                .unwrap()
                .get(task_id)
                .is_some_and(|letters| !letters.is_empty())
            {
                return;
            }
            came.await;
        }
    }
}

impl Engine {
    /// Tells a worker something without stopping it: into its running turn, else kept for its next one.
    pub async fn tell_worker(self: &Arc<Self>, task: &TaskRecord, text: &str) -> Result<Told, TurnError> {
        let prompt = Prompt {
            parts: vec![Part::Text { text: text.into() }],
            ..Prompt::default()
        };
        let how = Admission {
            steer_only: true,
            from_agent: true,
            ..Admission::default()
        };
        match self.admit(&task.session_id, prompt, how).await {
            Ok(_) => return Ok(Told::Steered),
            Err(TurnError::Stopped) => {}
            Err(error) => return Err(error),
        }

        Ok(if self.workers.post(&task.id, text) {
            Told::Kept
        } else {
            Told::Ended
        })
    }
}
