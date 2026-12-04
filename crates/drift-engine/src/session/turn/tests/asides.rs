use super::*;

fn sent(h: &Harness, index: usize) -> Vec<String> {
    texts_sent(&h.provider.requests.lock().unwrap()[index])
}

#[tokio::test]
async fn a_side_question_reads_the_conversation_and_leaves_it_as_it_was() {
    let h = harness().await;
    h.provider.push(text("the port is 5181"));
    h.engine.submit(&h.session.id, prompt("which port?")).await.await_ok();
    until_idle(&h).await;
    let before = transcript(&h).len();

    h.provider.push(text("you asked about the port"));
    let first = h.engine.ask_aside(&h.session.id, "what did I ask?").await.unwrap();
    assert_eq!(first.answer, "you asked about the port");
    let asked = sent(&h, 1);
    assert!(asked.iter().any(|text| text.contains("which port?")), "{asked:?}");
    assert!(asked.last().unwrap().ends_with("what did I ask?"));
    assert!(asked.last().unwrap().contains("side question"));

    h.provider.push(text("5181"));
    h.engine.ask_aside(&h.session.id, "and the number?").await.unwrap();
    let follow_up = sent(&h, 2);
    assert!(
        follow_up.iter().any(|text| text == "you asked about the port"),
        "an earlier side question goes with the next: {follow_up:?}"
    );
    assert_eq!(transcript(&h).len(), before, "nothing is saved");
    assert!(!h.engine.turns.is_running(&h.session.id));
}

#[tokio::test]
async fn a_side_question_is_answered_while_a_turn_runs_and_the_turn_goes_on() {
    let h = harness().await;
    let flag = h._dir.join("ws").join("aside.flag");
    h.provider
        .push(call("long", "bash", &json!({ "command": wait_for(&flag) })))
        .push(text("meanwhile"))
        .push(text("done"));
    h.engine.submit(&h.session.id, prompt("run it")).await.await_ok();
    until_call_running(&h).await;

    let aside = h.engine.ask_aside(&h.session.id, "what is running?").await.unwrap();
    assert_eq!(aside.answer, "meanwhile");
    assert!(h.engine.turns.is_running(&h.session.id), "the turn is untouched");

    std::fs::write(&flag, "").unwrap();
    until_idle(&h).await;
    let parts: Vec<Part> = transcript(&h)
        .into_iter()
        .flat_map(|message| message.parts)
        .map(|row| row.part)
        .collect();
    assert!(
        parts
            .iter()
            .any(|part| matches!(part, Part::Text { text, .. } if text == "done"))
    );
    assert!(
        !parts
            .iter()
            .any(|part| matches!(part, Part::Text { text, .. } if text == "meanwhile"))
    );
}
