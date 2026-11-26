use super::*;

#[tokio::test]
async fn tool_calls_run_and_feed_the_next_request() {
    let h = harness().await;
    std::fs::write(h._dir.join("ws/a.txt"), "alpha\n").unwrap();
    h.provider
        .push(tool_call("read", r#"{"path": "a.txt"}"#))
        .push(text("It says alpha"));
    h.engine
        .submit(&h.session.id, prompt("what is in a.txt"))
        .await
        .await_ok();
    until_idle(&h).await;

    let messages = transcript(&h);
    assert_eq!(messages.len(), 3);
    let read = tool(&messages[1].parts[0]);
    assert_eq!(read.status, ToolStatus::Done);
    assert_eq!(read.output, Some("1: alpha"));
    assert_eq!(read.title, Some("a.txt"));
    assert_eq!(
        messages[2].parts[0].part,
        Part::Text {
            text: "It says alpha".into()
        }
    );
    let requests = h.provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        matches!(&requests[1].messages[2].blocks[0], llm::Block::ToolResult { content, .. } if content == "1: alpha")
    );
}

#[tokio::test]
async fn calls_keep_the_models_order_across_a_write() {
    let h = harness().await;
    rule(&h, "edit", "*", Decision::Allow);
    std::fs::write(h._dir.join("ws/a.txt"), "a\n").unwrap();
    h.provider
        .push(
            [
                call_block("t1", "read", r#"{"path": "a.txt"}"#),
                call_block("t2", "write", r#"{"path": "c.txt", "content": "c\n"}"#),
                call_block("t3", "read", r#"{"path": "c.txt"}"#),
                vec![Chunk::Stop(StopReason::ToolUse)],
            ]
            .concat(),
        )
        .push(text("done"));
    h.engine.submit(&h.session.id, prompt("go")).await.await_ok();
    until_idle(&h).await;

    let messages = transcript(&h);
    let outputs: Vec<_> = messages[1]
        .parts
        .iter()
        .filter_map(|row| match &row.part {
            Part::ToolCall {
                name, status, output, ..
            } => Some((name.clone(), *status, output.clone().unwrap_or_default())),
            _ => None,
        })
        .collect();
    assert_eq!(outputs[0].0, "read");
    assert_eq!(
        outputs[2],
        ("read".into(), ToolStatus::Done, "1: c".into()),
        "a read issued after a write must see the write"
    );
}

#[tokio::test]
async fn writes_to_one_file_keep_their_order_while_writes_to_others_join_them() {
    let h = harness().await;
    rule(&h, "edit", "*", Decision::Allow);
    std::fs::write(h._dir.join("ws/a.txt"), "one\n").unwrap();
    h.provider
        .push(
            [
                call_block(
                    "t1",
                    "edit",
                    r#"{"path": "a.txt", "old_string": "one", "new_string": "two"}"#,
                ),
                call_block("t2", "write", r#"{"path": "b.txt", "content": "b\n"}"#),
                call_block(
                    "t3",
                    "edit",
                    r#"{"path": "a.txt", "old_string": "two", "new_string": "three"}"#,
                ),
                call_block("t4", "read", r#"{"path": "a.txt"}"#),
                vec![Chunk::Stop(StopReason::ToolUse)],
            ]
            .concat(),
        )
        .push(text("done"));
    h.engine.submit(&h.session.id, prompt("go")).await.await_ok();
    until_idle(&h).await;

    let statuses: Vec<_> = transcript(&h)[1]
        .parts
        .iter()
        .filter_map(|row| match &row.part {
            Part::ToolCall { status, output, .. } => Some((*status, output.clone().unwrap_or_default())),
            _ => None,
        })
        .collect();
    assert!(
        statuses[..3].iter().all(|(status, _)| *status == ToolStatus::Done),
        "{statuses:?}"
    );
    assert_eq!(statuses[3], (ToolStatus::Done, "1: three".into()));
    assert_eq!(std::fs::read_to_string(h._dir.join("ws/b.txt")).unwrap(), "b\n");
}

#[tokio::test]
async fn a_call_id_the_provider_repeats_is_renamed_so_every_call_keeps_its_own() {
    let h = harness().await;
    std::fs::write(h._dir.join("ws/a.txt"), "a\n").unwrap();
    std::fs::write(h._dir.join("ws/b.txt"), "b\n").unwrap();
    let call = |path| {
        let mut chunks = call_block("functions.read:0", "read", &format!(r#"{{"path": "{path}"}}"#));
        chunks.push(Chunk::Stop(StopReason::ToolUse));
        chunks
    };
    h.provider.push(call("a.txt")).push(call("b.txt")).push(text("done"));
    h.engine.submit(&h.session.id, prompt("read both")).await.await_ok();
    until_idle(&h).await;

    let ids: Vec<_> = transcript(&h)
        .iter()
        .flat_map(|message| &message.parts)
        .filter_map(|row| match &row.part {
            Part::ToolCall { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], "functions.read:0", "a fresh id is kept as the provider sent it");
    assert!(ids[1] != ids[0] && ids[1].starts_with("call_"), "{ids:?}");

    let last = h.provider.requests.lock().unwrap().last().unwrap().clone();
    let results: Vec<_> = last
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match block {
            llm::Block::ToolResult { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        [ids[0].as_str(), ids[1].as_str()],
        "each result answers its own call"
    );
}

#[tokio::test]
async fn background_tasks_start_alongside_a_foreground_shell_while_trailing_reads_still_wait() {
    let h = harness().await;
    std::fs::write(h._dir.join("ws/source.txt"), "from_bash\n").unwrap();
    std::fs::write(
        h._dir.join("ws/wait.sh"),
        "i=0\nwhile [ ! -f subagent_started.flag ] && [ $i -lt 100 ]; do sleep 0.05; i=$((i+1)); done\ncp source.txt after_bash.txt\n",
    )
    .unwrap();
    let mut events = h.engine.hub.attach(None).rx;
    let gate = h._dir.join("ws/subagent_started.flag");
    let wait_cmd = "sh wait.sh";
    rule(&h, "bash", wait_cmd, Decision::Allow);

    h.provider
        .push(
            [
                call_block(
                    "t1",
                    "bash",
                    &json!({ "command": wait_cmd, "description": "Wait for subagent then copy" }).to_string(),
                ),
                call_block(
                    "t2",
                    "task",
                    &json!({
                        "description": "Scout alongside bash",
                        "prompt": "Report ready from scout",
                        "subagent_type": "explore",
                        "run_in_background": true
                    })
                    .to_string(),
                ),
                call_block("t3", "read", r#"{"path": "after_bash.txt"}"#),
                vec![Chunk::Stop(StopReason::ToolUse)],
            ]
            .concat(),
        )
        .push_for("Report ready from scout", text("scout done"))
        .push(text("all done"))
        .push(text("received scout"));

    h.engine.submit(&h.session.id, prompt("run both")).await.await_ok();

    // The subagent must be created while `bash` is still waiting on `subagent_started.flag`.
    let created = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(envelope) = events.recv().await
                && let Event::SessionCreated { session } = envelope.event
                && session.parent_id.as_deref() == Some(h.session.id.as_str())
            {
                break;
            }
        }
    })
    .await;
    assert!(
        created.is_ok(),
        "background explore subagent must start before the foreground bash call finishes"
    );
    std::fs::write(&gate, "go").unwrap();
    until_idle(&h).await;

    let messages = transcript(&h);
    let calls: Vec<_> = messages[1]
        .parts
        .iter()
        .filter_map(|row| match &row.part {
            Part::ToolCall {
                name, status, output, ..
            } => Some((name.as_str(), *status, output.as_deref().unwrap_or(""))),
            _ => None,
        })
        .collect();
    assert_eq!(calls[0].0, "bash");
    assert_eq!(calls[0].1, ToolStatus::Done);
    assert_eq!(calls[1].0, "task");
    assert_eq!(calls[1].1, ToolStatus::Done);
    assert_eq!(
        calls[2],
        ("read", ToolStatus::Done, "1: from_bash"),
        "a read issued after bash must still wait for bash to finish"
    );
}

#[tokio::test]
async fn a_foreground_writing_subagent_still_waits_for_a_preceding_shell_command() {
    let h = harness().await;
    rule(&h, "bash", "*", Decision::Allow);
    std::fs::write(h._dir.join("ws/seed.txt"), "built\n").unwrap();
    h.provider
        .push(
            [
                call_block(
                    "t1",
                    "bash",
                    r#"{"command": "sleep 0.15 && cp seed.txt artifact.txt", "description": "Copy artifact"}"#,
                ),
                call_block(
                    "t2",
                    "task",
                    r#"{"description": "Inspect artifact", "prompt": "Read artifact.txt now", "subagent_type": "general"}"#,
                ),
                vec![Chunk::Stop(StopReason::ToolUse)],
            ]
            .concat(),
        )
        .push_for(
            "Read artifact.txt now",
            tool_call("read", r#"{"path": "artifact.txt"}"#),
        )
        .push_for("1: built", text("saw built"))
        .push(text("done"));

    h.engine
        .submit(&h.session.id, prompt("build then inspect"))
        .await
        .await_ok();
    until_idle(&h).await;

    let messages = transcript(&h);
    let task_part = tool(&messages[1].parts[1]);
    assert_eq!(task_part.status, ToolStatus::Done);
    let child_id = task_part.metadata.unwrap().session_id.as_deref().unwrap();
    let child_messages = h.engine.store.transcript(child_id).unwrap();
    let child_read = tool(&child_messages[1].parts[0]);
    assert_eq!(child_read.status, ToolStatus::Done);
    assert_eq!(child_read.output, Some("1: built"));
}

#[tokio::test]
async fn a_background_subagent_starts_while_the_reply_is_still_streaming_later_calls() {
    let h = harness().await;
    let mut events = h.engine.hub.attach(None).rx;
    let first = call_block(
        "t1",
        "task",
        &json!({
            "description": "First scout",
            "prompt": "Scout first target",
            "subagent_type": "explore",
            "run_in_background": true
        })
        .to_string(),
    );
    let second = [
        call_block(
            "t2",
            "task",
            &json!({
                "description": "Second scout",
                "prompt": "Scout second target",
                "subagent_type": "explore",
                "run_in_background": true
            })
            .to_string(),
        ),
        vec![Chunk::Stop(StopReason::ToolUse)],
    ]
    .concat();

    h.provider
        .push_paused(first, Duration::from_millis(600), second)
        .push_for("Scout first target", text("first done"))
        .push_for("Scout second target", text("second done"))
        .push(text("both launched"))
        .push(text("got first"))
        .push(text("got second"));

    let began = std::time::Instant::now();
    h.engine.submit(&h.session.id, prompt("launch two")).await.await_ok();

    let created_in = tokio::time::timeout(Duration::from_millis(450), async {
        loop {
            if let Ok(envelope) = events.recv().await
                && let Event::SessionCreated { session } = envelope.event
                && session.parent_id.as_deref() == Some(h.session.id.as_str())
            {
                return began.elapsed();
            }
        }
    })
    .await;
    assert!(
        created_in.is_ok(),
        "the first background subagent must start before the 600ms stream pause finishes"
    );
    until_idle(&h).await;
    assert_eq!(h.engine.store.tasks_of(&h.session.id).unwrap().len(), 2);
}

#[tokio::test]
async fn an_early_background_subagent_is_stopped_when_the_stream_fails_mid_reply() {
    let h = harness().await;
    let mut events = h.engine.hub.attach(None).rx;
    let first = call_block(
        "t1",
        "task",
        &json!({
            "description": "Orphan scout",
            "prompt": "Stall orphan scout",
            "subagent_type": "explore",
            "run_in_background": true
        })
        .to_string(),
    );
    h.provider
        .push_fail_midway(first, llm::Error::Transport("stream dropped".into()))
        .push_stall_for("Stall orphan scout");

    h.engine
        .submit(&h.session.id, prompt("start and drop"))
        .await
        .await_ok();
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(envelope) = events.recv().await
                && let Event::SessionCreated { session } = envelope.event
                && session.parent_id.as_deref() == Some(h.session.id.as_str())
            {
                break;
            }
        }
    })
    .await;
    until_idle(&h).await;

    let tasks = h.engine.store.tasks_of(&h.session.id).unwrap();
    if let Some(task) = tasks.first() {
        assert!(task.delivered, "dropped early task must not wake the conversation");
        assert!(
            task.state.is_terminal(),
            "dropped early task must be stopped, got {:?}",
            task.state
        );
    }
}
