use super::*;
use crate::tool::task::TaskMessage;

fn waits_for(flag: &std::path::Path) -> Vec<Chunk> {
    let input = json!({ "command": crate::session::turn::tests::wait_for(flag), "background": true, "wake": true, "description": "Wait for the flag" });
    tool_call("bash", &input.to_string())
}

async fn tell(h: &Harness, task: &TaskRecord, message: &str) -> Result<String, String> {
    let input = json!({ "task_id": task.id, "message": message });
    match TaskMessage.run(&context(h, &h.session.id, "call_tell"), input).await {
        Ok(output) => Ok(output.output),
        Err(error) => Err(error.0),
    }
}

/// The worker's requests that carried `text` anywhere in their conversation.
fn sent_with(h: &Harness, worker: &str, text: &str) -> usize {
    h.provider
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| opens_with(request, worker))
        .filter(|request| {
            request
                .messages
                .iter()
                .flat_map(|message| &message.blocks)
                .any(|block| matches!(block, crate::llm::Block::Text(said) if said.contains(text)))
        })
        .count()
}

fn told_prompt(h: &Harness, session_id: &str, text: &str) -> bool {
    h.engine.store.transcript(session_id).unwrap().iter().any(|message| {
        message.info.from_agent
            && message
                .parts
                .iter()
                .any(|row| matches!(&row.part, Part::Text { text: said } if said == text))
    })
}

#[tokio::test]
async fn a_message_steers_a_running_worker_and_one_to_an_ended_worker_is_refused() {
    let h = harness().await;
    h.provider
        .push_for("PARENT", launches(&[background("Works", "CHILD works")]))
        .push_for("PARENT", text("launched"))
        .push_for("PARENT", text("result noted"))
        .push_slow_for("CHILD works", Duration::from_millis(1500), text("still guessing"))
        .push_for("CHILD works", text("used the port"));
    h.engine.submit(&h.session.id, prompt("PARENT go")).await.unwrap();

    until("the worker runs", || {
        tasks(&h)
            .first()
            .is_some_and(|task| task.state == TaskState::Running && h.engine.turns.is_running(&task.session_id))
    })
    .await;
    let task = tasks(&h).remove(0);
    let sent = tell(&h, &task, "The port is 50657.").await.unwrap();
    assert!(sent.contains("at its next step"), "{sent}");

    until("it replies", || tasks(&h)[0].state == TaskState::Replied).await;
    assert_eq!(tasks(&h)[0].result.as_deref(), Some("used the port"));
    assert_eq!(
        sent_with(&h, "CHILD works", "The port is 50657."),
        1,
        "the turn read it once"
    );
    assert!(told_prompt(&h, &task.session_id, "The port is 50657."));

    let refused = tell(&h, &task, "Too late.").await.unwrap_err();
    assert!(refused.contains("already ended"), "{refused}");
}

#[tokio::test]
async fn a_worker_waiting_on_a_command_wakes_for_a_message_then_waits_again() {
    let h = harness().await;
    let flag = h._dir.join("ws").join("built.flag");
    h.provider
        .push_for("PARENT", launches(&[background("Builds", "CHILD builds")]))
        .push_for("PARENT", text("launched"))
        .push_for("PARENT", text("result noted"))
        .push_for("CHILD builds", waits_for(&flag))
        .push_for("CHILD builds", text("waiting for the build"))
        .push_for("CHILD builds", text("noted the new target"))
        .push_for("CHILD builds", text("built for arm64"));
    h.engine.submit(&h.session.id, prompt("PARENT go")).await.unwrap();

    until_started("the worker waits on its command", || {
        tasks(&h).first().is_some_and(|task| task.state == TaskState::Waiting)
    })
    .await;
    let task = tasks(&h).remove(0);
    let sent = tell(&h, &task, "Target arm64, not x86.").await.unwrap();
    assert!(sent.contains("as its next turn starts"), "{sent}");

    until_started("it read the message and waits again", || {
        tasks(&h)[0].state == TaskState::Waiting && sent_with(&h, "CHILD builds", "Target arm64") > 0
    })
    .await;
    assert!(told_prompt(&h, &task.session_id, "Target arm64, not x86."));
    assert!(
        !h.engine
            .store
            .transcript(&task.session_id)
            .unwrap()
            .iter()
            .any(|message| message
                .parts
                .iter()
                .any(|row| matches!(&row.part, Part::Continuation { .. }))),
        "a message is no command's end"
    );

    std::fs::write(&flag, "").unwrap();
    until_started("the build's end runs it to its result", || {
        tasks(&h)[0].state == TaskState::Replied
    })
    .await;
    assert_eq!(tasks(&h)[0].result.as_deref(), Some("built for arm64"));
}

#[tokio::test]
async fn a_subagent_runs_its_own_worker_in_the_background_and_reports_after_reading_its_result() {
    let h = harness().await;
    h.provider
        .push_for("PARENT", launches(&[background("Lead", "LEAD go")]))
        .push_for("PARENT", text("launched"))
        .push_for("PARENT", text("result noted"))
        .push_for("LEAD go", launches(&[background("Helper", "HELPER go")]))
        .push_for("LEAD go", text("helper started, carrying on"))
        .push_for("LEAD go", text("lead done with the helper's find"))
        .push_slow_for("HELPER go", Duration::from_millis(1500), text("helper found it"));
    h.engine.submit(&h.session.id, prompt("PARENT go")).await.unwrap();

    until_started("the lead waits for its helper", || {
        tasks(&h).first().is_some_and(|lead| lead.state == TaskState::Waiting)
    })
    .await;
    let lead = tasks(&h).remove(0);
    let helper = h.engine.store.tasks_of(&lead.session_id).unwrap().remove(0);
    assert_eq!(helper.mode, Mode::Background, "a subagent's run_in_background is kept");

    until_started("the lead reports", || tasks(&h)[0].state == TaskState::Replied).await;
    assert_eq!(tasks(&h)[0].result.as_deref(), Some("lead done with the helper's find"));
    assert!(h.engine.store.task(&helper.id).unwrap().unwrap().delivered);
    assert_eq!(
        sent_with(&h, "LEAD go", "helper found it"),
        1,
        "its next turn read the result once"
    );
}
