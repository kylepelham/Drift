//! Named locks shared by every conversation and subagent, such as a merge or benchmark lock: the `lock` tool
//! takes one, waiting without spending turns while another session holds it, gives it back, or lists them.
//! A lock frees itself when its time runs out, when its holder is deleted, and when a subagent holding it ends.

wit_bindgen::generate!({ world: "tooling", path: "../../crates/drift-engine/wit" });

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use drift::plugin::store;
use drift::plugin::types::Pending;
use serde_json::{Map, Value, json};

struct Locks;

const KEY: &str = "locks";
const WAITERS_KEY: &str = "waiters";
const RETRY_MS: u32 = 250;
const HELD_WAITER_GRACE_MS: u64 = 30_000;
const FREE_HEAD_GRACE_MS: u64 = 3_000;
const DEFAULT_TTL_MINUTES: u64 = 60;
const MAX_TTL_MINUTES: u64 = 1_440;
const MAX_WAIT_SECONDS: u64 = 3_600;
const DESCRIPTION: &str = "Takes, gives back or lists named locks shared by every conversation and subagent in Drift, \
such as a merge or benchmark lock. `acquire` waits in FIFO order until the lock is free without spending your turns; \
do not sleep or poll for one yourself. Give a lock back with `release` as soon as the work it guards is done. A lock \
frees itself when its ttl runs out, and a subagent's locks free when it finishes.";

impl Guest for Locks {
    fn name() -> String {
        "locks".into()
    }

    fn settings() -> Vec<Setting> {
        Vec::new()
    }

    fn tools() -> Vec<ToolSpec> {
        let parameters = json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["acquire", "release", "list"] },
                "name": { "type": "string", "description": "The lock, such as merge or bench. Required for acquire and release." },
                "wait_seconds": { "type": "integer", "minimum": 0, "maximum": MAX_WAIT_SECONDS, "description": "For acquire: the longest to wait for it; 0 tries once. Default: as long as Drift lets a call wait." },
                "ttl_minutes": { "type": "integer", "minimum": 1, "maximum": MAX_TTL_MINUTES, "description": "For acquire: when it frees itself if never released. Default 60; acquiring it again starts this over." },
                "reason": { "type": "string", "description": "For acquire: what it guards, shown to whoever waits for it." },
                "force": { "type": "boolean", "description": "For release: free a lock another session holds. Only when that holder is gone, such as after Drift restarted." }
            },
            "required": ["action"]
        });

        vec![ToolSpec {
            name: "lock".into(),
            description: DESCRIPTION.into(),
            parameters: parameters.to_string(),
        }]
    }

    fn call_tool(request: ToolRequest) -> ToolAnswer {
        let input: Value = serde_json::from_str(&request.input).unwrap_or_default();
        let now = now_ms();
        let mut state = load_state(now);
        let before = state.clone();
        let answer = match input["action"].as_str() {
            Some("acquire") => acquire(&mut state, &request, &input, now),
            Some("release") => release(&mut state, &request, &input),
            Some("list") => ToolAnswer::Done(list(&state, now)),
            _ => ToolAnswer::Failed("`action` must be acquire, release or list".into()),
        };
        save_state(&state, &before);

        answer
    }

    fn before_tool(_call: ToolCall) -> BeforeTool {
        BeforeTool::Allow
    }

    fn after_tool(_outcome: ToolResult) -> AfterTool {
        AfterTool::Keep
    }

    fn prompt_submit(_prompt: Prompt) -> PromptSubmit {
        PromptSubmit::Keep
    }

    fn turn_end(_reply: Reply) -> TurnEnd {
        TurnEnd::Accept
    }

    fn permission(_ask: PermissionAsk) -> Permission {
        Permission::Pass
    }

    fn compaction(_compaction: Compaction) -> Compacting {
        Compacting::Instruct("Keep the names of the locks this conversation holds and has not released.".into())
    }

    /// A deleted session's locks and queue spots free, and so do a subagent's once it has finished.
    fn session(session: Session, kind: SessionKind) {
        let ends = |worker: bool| match kind {
            SessionKind::Deleted => true,
            SessionKind::Idle => worker,
            _ => false,
        };
        let mut state = load_state(now_ms());
        let before = state.clone();
        state
            .locks
            .retain(|_, lock| !(lock["holder"] == session.id.as_str() && ends(lock["worker"] == true)));
        for queue in state.waiters.values_mut() {
            queue.retain(|waiter| !(waiter["session"] == session.id.as_str() && ends(waiter["worker"] == true)));
        }
        state.waiters.retain(|_, queue| !queue.is_empty());
        save_state(&state, &before);
    }
}

#[derive(Clone, PartialEq)]
struct State {
    locks: Map<String, Value>,
    waiters: BTreeMap<String, Vec<Value>>,
}

fn acquire(state: &mut State, request: &ToolRequest, input: &Value, now: u64) -> ToolAnswer {
    let Some(name) = lock_name(input) else {
        return ToolAnswer::Failed("`name` is required to acquire a lock".into());
    };
    let ttl = input["ttl_minutes"]
        .as_u64()
        .unwrap_or(DEFAULT_TTL_MINUTES)
        .clamp(1, MAX_TTL_MINUTES);
    let expires = now.saturating_add(ttl.saturating_mul(60_000));
    let reason = input["reason"].as_str().unwrap_or_default();
    let limit = input["wait_seconds"]
        .as_u64()
        .map(|seconds| seconds.min(MAX_WAIT_SECONDS).saturating_mul(1_000));
    let try_once = limit == Some(0);
    let timed_out = limit.is_some_and(|limit| request.waited_ms >= limit);

    if let Some(lock) = state.locks.get(name)
        && lock["holder"] != request.session_id.as_str()
    {
        let info = holding(lock, now);
        if try_once {
            return ToolAnswer::Failed(format!("{name} is still held: {info}"));
        }
        let pos = enqueue(&mut state.waiters, name, request, now);
        if timed_out {
            return ToolAnswer::Failed(format!("{name} is still held (#{pos} in queue): {info}"));
        }
        return ToolAnswer::Wait(Pending {
            retry_ms: RETRY_MS,
            status: format!("Waiting for {name} (#{pos} in queue): {info}"),
        });
    }

    let holding_now = state
        .locks
        .get(name)
        .filter(|lock| lock["holder"] == request.session_id.as_str());
    if holding_now.is_none()
        && let Some(ahead) = first_other_waiter(&state.waiters, name, &request.session_id)
    {
        let next = format!("{} (session {})", ahead.0, ahead.1);
        if try_once {
            return ToolAnswer::Failed(format!("{name} is queued for {next} ahead of this session"));
        }
        let pos = enqueue(&mut state.waiters, name, request, now);
        if timed_out {
            return ToolAnswer::Failed(format!("{name} is queued for {next} (#{pos} in queue)"));
        }
        return ToolAnswer::Wait(Pending {
            retry_ms: RETRY_MS,
            status: format!("Waiting for {name} (#{pos} in queue, next up: {next})"),
        });
    }

    let (verb, since) = match holding_now.and_then(|lock| lock["since"].as_u64()) {
        Some(since) => ("Still hold", since),
        None => ("Acquired", now),
    };
    dequeue(&mut state.waiters, name, &request.session_id);
    state.locks.insert(
        name.into(),
        json!({
            "holder": request.session_id,
            "agent": request.agent,
            "worker": request.worker,
            "reason": reason,
            "since": since,
            "expires": expires,
        }),
    );
    ToolAnswer::Done(format!(
        "{verb} {name}. Release it when done; it frees itself in {ttl} minutes otherwise."
    ))
}

fn release(state: &mut State, request: &ToolRequest, input: &Value) -> ToolAnswer {
    let Some(name) = lock_name(input) else {
        return ToolAnswer::Failed("`name` is required to release a lock".into());
    };
    dequeue(&mut state.waiters, name, &request.session_id);
    let Some(lock) = state.locks.get(name) else {
        return ToolAnswer::Done(format!("{name} was not held."));
    };
    if lock["holder"] != request.session_id.as_str() && input["force"] != true {
        return ToolAnswer::Failed(format!(
            "{name} is held by another session, not this one; pass force only if that holder is gone"
        ));
    }

    state.locks.remove(name);
    ToolAnswer::Done(format!("Released {name}."))
}

fn list(state: &State, now: u64) -> String {
    if state.locks.is_empty() && state.waiters.is_empty() {
        return "No locks are held.".into();
    }

    let mut lines: Vec<String> = state
        .locks
        .iter()
        .map(|(name, lock)| {
            let queued = state.waiters.get(name).map_or(0, Vec::len);
            if queued > 0 {
                format!("{name}: {} ({queued} waiting)", holding(lock, now))
            } else {
                format!("{name}: {}", holding(lock, now))
            }
        })
        .collect();
    for (name, queue) in &state.waiters {
        if !state.locks.contains_key(name) && !queue.is_empty() {
            lines.push(format!("{name}: free ({} waiting to claim)", queue.len()));
        }
    }
    lines.join("\n")
}

fn enqueue(waiters: &mut BTreeMap<String, Vec<Value>>, name: &str, request: &ToolRequest, now: u64) -> usize {
    let queue = waiters.entry(name.to_string()).or_default();
    if let Some(index) = queue
        .iter()
        .position(|waiter| waiter["session"] == request.session_id.as_str())
    {
        queue[index]["seen"] = json!(now);
        queue[index]["agent"] = json!(request.agent);
        queue[index]["worker"] = json!(request.worker);
        return index + 1;
    }

    queue.push(json!({
        "session": request.session_id,
        "agent": request.agent,
        "worker": request.worker,
        "since": now,
        "seen": now,
    }));
    queue.len()
}

fn dequeue(waiters: &mut BTreeMap<String, Vec<Value>>, name: &str, session_id: &str) {
    if let Some(queue) = waiters.get_mut(name) {
        queue.retain(|waiter| waiter["session"] != session_id);
        if queue.is_empty() {
            waiters.remove(name);
        }
    }
}

fn first_other_waiter(
    waiters: &BTreeMap<String, Vec<Value>>,
    name: &str,
    session_id: &str,
) -> Option<(String, String)> {
    let head = waiters.get(name)?.first()?;
    let holder = head["session"].as_str()?;
    if holder == session_id {
        return None;
    }
    Some((
        head["agent"].as_str().unwrap_or("an agent").to_string(),
        holder.to_string(),
    ))
}

/// Who holds a lock, for how long so far and until when, and why.
fn holding(lock: &Value, now: u64) -> String {
    let minutes = |ms: u64| ms.div_ceil(60_000);
    let since = now.saturating_sub(lock["since"].as_u64().unwrap_or(now));
    let left = lock["expires"].as_u64().unwrap_or(now).saturating_sub(now);
    let reason = match lock["reason"].as_str() {
        Some(reason) if !reason.is_empty() => format!(", for {reason}"),
        _ => String::new(),
    };

    format!(
        "held by {} (session {}) for {} min{reason}; it frees itself in {} min",
        lock["agent"].as_str().unwrap_or("an agent"),
        lock["holder"].as_str().unwrap_or_default(),
        minutes(since),
        minutes(left)
    )
}

fn lock_name(input: &Value) -> Option<&str> {
    input["name"].as_str().map(str::trim).filter(|name| !name.is_empty())
}

/// Loads live locks and active FIFO wait queues, dropping expired locks and stale waiters.
fn load_state(now: u64) -> State {
    let mut locks = store::get(KEY)
        .and_then(|saved| serde_json::from_str::<Map<String, Value>>(&saved).ok())
        .unwrap_or_default();
    locks.retain(|_, lock| lock["expires"].as_u64().is_some_and(|expires| expires > now));

    let raw_waiters = store::get(WAITERS_KEY)
        .and_then(|saved| serde_json::from_str::<Map<String, Value>>(&saved).ok())
        .unwrap_or_default();
    let mut waiters = BTreeMap::new();
    for (name, value) in raw_waiters {
        let Some(entries) = value.as_array() else {
            continue;
        };
        let holder = locks.get(&name).and_then(|lock| lock["holder"].as_str());
        let mut queue: Vec<Value> = entries
            .iter()
            .filter(|waiter| {
                let Some(session) = waiter["session"].as_str() else {
                    return false;
                };
                if holder == Some(session) {
                    return false;
                }
                let seen = waiter["seen"].as_u64().unwrap_or(0);
                now.saturating_sub(seen) <= HELD_WAITER_GRACE_MS
            })
            .cloned()
            .collect();
        if holder.is_none() {
            while queue
                .first()
                .is_some_and(|head| now.saturating_sub(head["seen"].as_u64().unwrap_or(0)) > FREE_HEAD_GRACE_MS)
            {
                queue.remove(0);
            }
        }
        if !queue.is_empty() {
            waiters.insert(name, queue);
        }
    }

    State { locks, waiters }
}

fn save_state(state: &State, before: &State) {
    if state.locks != before.locks {
        store::set(KEY, &Value::Object(state.locks.clone()).to_string());
    }
    if state.waiters != before.waiters {
        let encoded: Map<String, Value> = state
            .waiters
            .iter()
            .map(|(name, queue)| (name.clone(), Value::Array(queue.clone())))
            .collect();
        store::set(WAITERS_KEY, &Value::Object(encoded).to_string());
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or_default()
}

export!(Locks);
