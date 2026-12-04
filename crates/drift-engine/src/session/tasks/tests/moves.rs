use super::*;
use crate::session::front::Front;
use crate::session::turn::tests::{call, wait_for};

fn in_front(description: &str, child_prompt: &str) -> serde_json::Value {
    json!({ "description": description, "prompt": child_prompt, "run_in_background": false })
}

fn waits_for(flag: &std::path::Path) -> Vec<Chunk> {
    tool_call("bash", &json!({ "command": wait_for(flag) }).to_string())
}

fn requests(h: &Harness) -> usize {
    h.provider.requests.lock().unwrap().len()
}

#[tokio::test]
async fn a_subagent_moved_to_the_background_lets_its_conversation_carry_on_and_hands_its_result_over_later() {
    let h = harness().await;
    let flag = h._dir.join("ws").join("worker.flag");
    h.provider
        .push_for("PARENT", launches(&[in_front("Slow", "CHILD slow")]))
        .push_for("PARENT", text("carried on"))
        .push_for("PARENT", text("result noted"))
        .push_for("CHILD slow", waits_for(&flag))
        .push_for("CHILD slow", text("slow result"));
    h.engine.submit(&h.session.id, prompt("PARENT go")).await.unwrap();

    until_started("the worker runs in front and can move", || {
        tasks(&h).first().is_some_and(|task| task.state == TaskState::Running)
            && h.engine.to_background(&h.session.id, "launch_0").is_ok()
    })
    .await;
    until_started("the conversation carries on and ends its turn", || {
        !h.engine.turns.is_running(&h.session.id)
    })
    .await;
    let worker = tasks(&h).pop().unwrap();
    assert_eq!(worker.mode, Mode::Background);
    assert_eq!(worker.state, TaskState::Running, "moving it did not stop it");
    let launch = h
        .engine
        .store
        .transcript(&h.session.id)
        .unwrap()
        .into_iter()
        .flat_map(|message| message.parts)
        .find_map(|row| match row.part {
            Part::ToolCall { call_id, output, .. } if call_id == "launch_0" => output,
            _ => None,
        })
        .unwrap();
    assert!(launch.contains("The user moved Slow to the background"), "{launch}");

    std::fs::write(&flag, "").unwrap();
    until_started("its result reaches the conversation", || {
        delivered_results(&h.engine.store.transcript(&h.session.id).unwrap())
            == vec![("Slow".to_string(), "slow result".to_string())]
    })
    .await;
    until_idle(&h).await;
}

#[tokio::test]
async fn a_subagent_brought_to_the_front_holds_the_next_step_until_its_result_arrives() {
    let h = harness().await;
    let (worker_flag, own_flag) = (
        h._dir.join("ws").join("worker.flag"),
        h._dir.join("ws").join("own.flag"),
    );
    h.provider
        .push_for("PARENT", launches(&[background("Slow", "CHILD slow")]))
        .push_for(
            "PARENT",
            call("own", "bash", &json!({ "command": wait_for(&own_flag) })),
        )
        .push_for("PARENT", text("result read"))
        .push_for("CHILD slow", waits_for(&worker_flag))
        .push_for("CHILD slow", text("slow result"));
    h.engine.submit(&h.session.id, prompt("PARENT go")).await.unwrap();

    until_started("the parent runs its own command while the worker waits", || {
        let running = h
            .engine
            .store
            .transcript(&h.session.id)
            .unwrap()
            .into_iter()
            .flat_map(|message| message.parts)
            .any(|row| matches!(row.part, Part::ToolCall { ref call_id, status: ToolStatus::Running, .. } if call_id == "own"));
        running && requests(&h) == 3
    })
    .await;
    let worker = tasks(&h).pop().unwrap();
    h.engine
        .to_front(&h.session.id, Front::Task(worker.id.clone()))
        .unwrap();
    let before = requests(&h);
    std::fs::write(&own_flag, "").unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(h.engine.turns.is_running(&h.session.id), "the turn waits");
    let parent_requests = |h: &Harness| {
        h.provider
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|request| {
                request
                    .messages
                    .iter()
                    .flat_map(|message| &message.blocks)
                    .any(|block| matches!(block, crate::llm::Block::Text(text) if text.contains("PARENT go")))
            })
            .count()
    };
    let parent_before = parent_requests(&h);
    assert_eq!(requests(&h), before, "no step while the worker runs: {before}");

    std::fs::write(&worker_flag, "").unwrap();
    until_started("the result is read in the next step and the turn ends", || {
        !h.engine.turns.is_running(&h.session.id) && parent_requests(&h) == parent_before + 1
    })
    .await;
    let last = h.provider.requests.lock().unwrap().last().unwrap().messages.clone();
    assert!(
        last.iter()
            .flat_map(|message| &message.blocks)
            .any(|block| matches!(block, crate::llm::Block::Text(text) if text.contains("slow result"))),
        "{last:?}"
    );
}
