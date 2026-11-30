use super::*;

/// A shell line that blocks until `flag` exists, then prints `arrived`.
fn wait_for(flag: &std::path::Path) -> String {
    let flag = flag.to_string_lossy().replace('\\', "/");
    match crate::tool::bash::Bash::detect().shell() {
        crate::tool::bash::Shell::Bash(_) => format!("while [ ! -f '{flag}' ]; do sleep 0.1; done; echo arrived"),
        crate::tool::bash::Shell::PowerShell(_) => {
            format!("while (-not (Test-Path '{flag}')) {{ Start-Sleep -Milliseconds 100 }}; Write-Output arrived")
        }
    }
}

fn waits_for(flag: &std::path::Path) -> Vec<Chunk> {
    let input =
        json!({ "command": wait_for(flag), "background": true, "wake": true, "description": "Wait for the flag" });
    tool_call("bash", &input.to_string())
}

/// As `until`, but long enough for shells that start slowly on a loaded Windows machine.
async fn until_started(what: &str, done: impl Fn() -> bool) {
    for _ in 0..3000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never: {what}");
}

fn parts_of(h: &Harness, session_id: &str) -> Vec<Part> {
    h.engine
        .store
        .transcript(session_id)
        .unwrap()
        .into_iter()
        .flat_map(|message| message.parts)
        .map(|row| row.part)
        .collect()
}

#[tokio::test]
async fn a_worker_waiting_on_a_command_gives_its_slot_back_and_runs_again_when_it_ends() {
    let h = harness().await;
    h.engine.set_background_limit(1).unwrap();
    let flag = h._dir.join("ws").join("arrived.flag");
    h.provider
        .push_for(
            "PARENT",
            launches(&[background("Waits", "CHILD waits"), background("Next", "CHILD next")]),
        )
        .push_for("PARENT", text("launched"))
        .push_for("PARENT", text("next noted"))
        .push_for("PARENT", text("waits noted"))
        .push_for("CHILD waits", waits_for(&flag))
        .push_for("CHILD waits", text("waiting for the flag"))
        .push_for("CHILD waits", text("the flag arrived"))
        .push_for("CHILD next", text("next done"));
    h.engine.submit(&h.session.id, prompt("PARENT go")).await.unwrap();

    until_started("the waiting worker hands its only slot to the next", || {
        let all = tasks(&h);
        all.len() == 2 && all[0].state == TaskState::Waiting && all[1].state == TaskState::Replied
    })
    .await;
    let waiting = tasks(&h)[0].clone();
    assert!(
        !delivered_results(&h.engine.store.transcript(&h.session.id).unwrap())
            .iter()
            .any(|(description, _)| description == "Waits"),
        "waiting is not a result"
    );

    std::fs::write(&flag, "").unwrap();
    until_started("it runs again and replies", || tasks(&h)[0].state == TaskState::Replied).await;
    assert_eq!(tasks(&h)[0].result.as_deref(), Some("the flag arrived"));
    assert!(
        parts_of(&h, &waiting.session_id)
            .iter()
            .any(|part| matches!(part, Part::ProcessExit { output, .. } if output.contains("arrived"))),
        "the worker read how the command ended"
    );
    until_started("both results reach the parent", || {
        delivered_results(&h.engine.store.transcript(&h.session.id).unwrap()).len() == 2
    })
    .await;
}

#[tokio::test]
async fn only_the_command_a_worker_waits_on_outlives_its_turn_and_a_stop_ends_both() {
    let h = harness().await;
    let flag = h._dir.join("ws").join("never.flag");
    let plain = json!({ "command": wait_for(&h._dir.join("ws").join("other.flag")), "background": true });
    let mut calls = tool_call("bash", &plain.to_string());
    calls.pop();
    calls[0] = Chunk::ToolUseStart {
        id: "toolu_plain".into(),
        name: "bash".into(),
    };
    calls.extend(waits_for(&flag));
    h.provider
        .push_for("PARENT", launches(&[background("Waits", "CHILD waits")]))
        .push_for("PARENT", text("launched"))
        .push_for("CHILD waits", calls)
        .push_for("CHILD waits", text("waiting"));
    h.engine.submit(&h.session.id, prompt("PARENT go")).await.unwrap();

    until_started("the worker waits", || {
        tasks(&h).first().is_some_and(|task| task.state == TaskState::Waiting)
    })
    .await;
    let worker = tasks(&h)[0].clone();
    let processes = h.engine.processes.of(&worker.session_id);
    let (waited, other): (Vec<_>, Vec<_>) = processes.iter().partition(|handle| handle.wake);
    until_started("the other command stops", || other[0].exit().is_some()).await;
    assert!(waited[0].exit().is_none(), "what it waits on runs on");

    h.engine.stop_task(&worker.id).unwrap();
    until_started("the stop ends the worker and its command", || {
        tasks(&h)[0].state == TaskState::Stopped && waited[0].exit().is_some()
    })
    .await;
}

#[tokio::test]
async fn a_conversation_that_keeps_workers_busy_is_told_when_fewer_are_working_but_not_every_time() {
    let h = harness().await;
    let flag = h._dir.join("ws").join("busy.flag");
    h.provider
        .push_for("PARENT", launches(&[background("Waits", "CHILD waits")]))
        .push_for("PARENT", text("launched"))
        .push_for("PARENT", text("nothing else can start"))
        .push_for("PARENT", text("result noted"))
        .push_for("PARENT", text("still nothing"))
        .push_for("CHILD waits", waits_for(&flag))
        .push_for("CHILD waits", text("waiting"))
        .push_for("CHILD waits", text("done waiting"));
    h.engine.submit(&h.session.id, prompt("PARENT go")).await.unwrap();
    until_started("the worker waits and the parent is idle", || {
        tasks(&h).first().is_some_and(|task| task.state == TaskState::Waiting)
            && !h.engine.turns.is_running(&h.session.id)
    })
    .await;
    assert!(
        !parts_of(&h, &h.session.id)
            .iter()
            .any(|part| matches!(part, Part::Nudge { .. })),
        "off until asked for"
    );

    h.engine.set_keep_busy(&h.session.id, 2).unwrap();
    let nudges = || {
        parts_of(&h, &h.session.id)
            .into_iter()
            .filter_map(|part| match part {
                Part::Nudge { text } => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    until_started("setting it tells the idle conversation at once", || nudges().len() == 1).await;
    assert!(
        nudges()[0].starts_with("Keep busy: 0 of the 2") && nudges()[0].contains("1 waiting"),
        "{}",
        nudges()[0]
    );
    until_idle(&h).await;

    std::fs::write(&flag, "").unwrap();
    until_started("the result arrives", || {
        parts_of(&h, &h.session.id)
            .iter()
            .any(|part| matches!(part, Part::TaskResult { .. }))
    })
    .await;
    until_idle(&h).await;
    assert_eq!(nudges().len(), 1, "told once, not again with every result");

    h.engine.set_keep_busy(&h.session.id, 3).unwrap();
    until_started("setting it again tells it again", || nudges().len() == 2).await;
    assert!(nudges()[1].starts_with("Keep busy: 0 of the 3"), "{}", nudges()[1]);
}
