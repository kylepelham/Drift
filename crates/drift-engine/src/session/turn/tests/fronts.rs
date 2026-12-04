use super::*;
use crate::session::front::Front;

/// Waits up to 30 s, long enough for shells that start slowly on a loaded machine.
async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..3000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

fn shell(id: &str, line: &str, background: bool) -> Vec<Chunk> {
    call(id, "bash", &json!({ "command": line, "background": background }))
}

fn parts(h: &Harness) -> Vec<Part> {
    transcript(h)
        .into_iter()
        .flat_map(|message| message.parts)
        .map(|row| row.part)
        .collect()
}

fn output_of(h: &Harness, call_id: &str) -> Option<String> {
    parts(h).into_iter().find_map(|part| match part {
        Part::ToolCall {
            call_id: id,
            status: ToolStatus::Done,
            output,
            ..
        } if id == call_id => output,
        _ => None,
    })
}

fn requests(h: &Harness) -> usize {
    h.provider.requests.lock().unwrap().len()
}

#[tokio::test]
async fn a_command_moved_to_the_background_returns_at_once_and_the_turn_carries_on() {
    let h = harness().await;
    let flag = h._dir.join("ws").join("moved.flag");
    h.provider
        .push(shell("long", &wait_for(&flag), false))
        .push(text("carried on while it runs"))
        .push(text("it ended"));
    h.engine.submit(&h.session.id, prompt("run it")).await.await_ok();

    until("the command runs in front and can move", || {
        h.engine.to_background(&h.session.id, "long").is_ok()
    })
    .await;
    until("the turn carries on and ends", || {
        requests(&h) == 2 && !h.engine.turns.is_running(&h.session.id)
    })
    .await;
    let said = output_of(&h, "long").unwrap();
    assert!(
        said.contains("The user moved it to the background while it ran."),
        "{said}"
    );
    let process = h.engine.processes.of(&h.session.id).pop().expect("it runs on");
    assert!(process.exit().is_none(), "moving it did not stop it");
    assert!(matches!(
        h.engine.to_background(&h.session.id, "long"),
        Err(crate::session::front::FrontError::NoCall)
    ));

    std::fs::write(&flag, "").unwrap();
    until("its end wakes the conversation", || {
        requests(&h) == 3 && !h.engine.turns.is_running(&h.session.id)
    })
    .await;
    assert!(
        parts(&h)
            .iter()
            .any(|part| matches!(part, Part::ProcessExit { output, .. } if output.contains("arrived")))
    );
}

#[tokio::test]
async fn a_command_brought_to_the_front_holds_the_next_step_until_it_ends_and_is_told_once() {
    let h = harness().await;
    let (first, second) = (
        h._dir.join("ws").join("first.flag"),
        h._dir.join("ws").join("second.flag"),
    );
    h.provider
        .push(shell("started", &wait_for(&first), true))
        .push(shell("working", &wait_for(&second), false))
        .push(text("both done"));
    h.engine.submit(&h.session.id, prompt("run them")).await.await_ok();

    until("the second command runs in front", || requests(&h) == 2).await;
    let process = h.engine.processes.of(&h.session.id).pop().unwrap();
    h.engine
        .to_front(&h.session.id, Front::Process(process.id.clone()))
        .unwrap();
    std::fs::write(&second, "").unwrap();
    until("the second command ends", || output_of(&h, "working").is_some()).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        requests(&h),
        2,
        "the next step waits for the command brought to the front"
    );
    assert!(h.engine.turns.is_running(&h.session.id));

    std::fs::write(&first, "").unwrap();
    until("the turn goes on and ends", || {
        requests(&h) == 3 && !h.engine.turns.is_running(&h.session.id)
    })
    .await;
    let last = h.provider.requests.lock().unwrap()[2].messages.clone();
    assert!(
        last.iter()
            .flat_map(|message| &message.blocks)
            .any(|block| matches!(block, llm::Block::Text(text) if text.contains("arrived"))),
        "the step after it reads how it ended"
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    let exits = parts(&h)
        .iter()
        .filter(|part| matches!(part, Part::ProcessExit { .. }))
        .count();
    assert_eq!(exits, 1, "told once, not again as a prompt of its own");
    assert_eq!(requests(&h), 3);
}

#[tokio::test]
async fn only_a_running_turn_waits_and_only_for_its_own_running_work() {
    let h = harness().await;
    assert!(matches!(
        h.engine.to_front(&h.session.id, Front::Task("tsk_none".into())),
        Err(crate::session::front::FrontError::Idle)
    ));
    assert!(matches!(
        h.engine.to_background(&h.session.id, "nothing"),
        Err(crate::session::front::FrontError::NoCall)
    ));
}
