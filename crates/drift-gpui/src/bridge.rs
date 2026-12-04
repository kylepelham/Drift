//! The engine, linked in process and run on its own tokio runtime; GPUI owns the main thread.

use std::path::Path;
use std::sync::Arc;

use drift_engine::event::{Envelope, Event};
use drift_engine::session::turn::Prompt;
use drift_engine::session::types::{MessageWithParts, Part, Session, Visibility};
use drift_engine::store::{NewSession, SessionFilter, Workspace};
use drift_engine::{Engine, Options};
use tokio::runtime::Runtime;
use tokio::sync::broadcast;

/// How many of a conversation's newest messages open with it.
const PAGE: usize = 400;

#[derive(Clone)]
pub struct Bridge {
    pub engine: Arc<Engine>,
    runtime: Arc<Runtime>,
}

impl Bridge {
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("drift-engine")
            .build()
            .map_err(|error| error.to_string())?;
        let engine = Engine::open_with(data_dir, Options::default()).map_err(|error| error.to_string())?;
        {
            let _entered = runtime.enter();
            drift_engine::start(&engine);
        }
        Ok(Self {
            engine,
            runtime: Arc::new(runtime),
        })
    }

    pub fn events(&self) -> broadcast::Receiver<Envelope> {
        self.engine.hub.attach(None).rx
    }

    pub fn workspaces(&self) -> Vec<Workspace> {
        let mut workspaces = self.engine.store.workspaces().unwrap_or_default();
        workspaces.sort_by_key(|workspace| std::cmp::Reverse(workspace.last_used));
        workspaces
    }

    /// The conversations the sidebar lists: the user's own, newest first, not subagents' transcripts.
    pub fn sessions(&self, workspace_id: &str) -> Vec<Session> {
        let filter = SessionFilter {
            workspace_id: Some(workspace_id),
            limit: 60,
            active_subagents: true,
            ..Default::default()
        };
        let sessions = self.engine.store.sessions(filter).unwrap_or_default();
        sessions
            .into_iter()
            .filter(|session| session.visibility == Visibility::Sibling)
            .collect()
    }

    pub fn messages(&self, session_id: &str) -> Vec<MessageWithParts> {
        self.engine.store.messages(session_id, None, PAGE).unwrap_or_default()
    }

    pub fn is_running(&self, session_id: &str) -> bool {
        self.engine.turns.is_running(session_id)
    }

    pub fn new_session(&self, workspace_id: &str) -> Option<Session> {
        let session = self
            .engine
            .store
            .create_session(NewSession {
                workspace_id,
                parent_id: None,
                visibility: Visibility::Sibling,
                title: "",
                agent: "build",
                model: None,
            })
            .ok()?;
        self.engine.hub.publish(Event::SessionCreated {
            session: session.clone(),
        });
        Some(session)
    }

    /// Starts a turn, or steers the running one, with `text`; a refusal is printed, as the prototype has no notices.
    pub fn submit(&self, session_id: &str, text: String) {
        let engine = self.engine.clone();
        let id = session_id.to_string();
        let prompt = Prompt {
            parts: vec![Part::Text { text }],
            model: None,
            variant: None,
            agent: None,
            submission_id: None,
            worktree: false,
        };
        self.runtime.spawn(async move {
            if let Err(error) = engine.submit(&id, prompt).await {
                eprintln!("drift-gpui: could not send: {error}");
            }
        });
    }

    pub fn stop(&self, session_id: &str) {
        self.engine.processes.stop_session(session_id);
        self.engine.abort(session_id);
    }

    /// The catalog's name for a model, else its id.
    pub fn model_name(&self, provider: &str, model: &str) -> String {
        let catalog = self.engine.catalog_view();
        catalog
            .providers
            .get(provider)
            .and_then(|info| info.models.get(model))
            .map_or_else(|| model.to_string(), |found| found.name.clone())
    }
}
