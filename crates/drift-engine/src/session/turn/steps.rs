use std::ops::ControlFlow;

use super::*;

/// Replies cut off at their output limit that a turn goes on after, in a row; the next one ends it.
const MAX_LENGTH_CONTINUES: u32 = 2;
const LENGTH_NOTE: &str = "Your last reply hit the output limit. Do not apologise, recap or repeat yourself. Break the remaining work into smaller pieces.";

impl Engine {
    /// Runs a command's calls (a skill, a delegated task or its shell lines) before the model answers.
    /// They share one message, and each passes the same permission check as the model's own calls.
    pub(super) async fn run_bootstrap(self: &Arc<Self>, plan: &mut Plan, abort: &CancellationToken) -> bool {
        let bootstraps = std::mem::take(&mut plan.bootstrap);
        if bootstraps.is_empty() {
            return true;
        }

        let prepared = self.record_bootstrap(plan, bootstraps);
        let (message, rows) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.pause(plan, format!("could not record command execution: {error}"));
                return false;
            }
        };
        let batch = CallBatch {
            rows,
            early: early::Early::new(abort),
        };

        if self.run_calls(plan, &message, batch, abort).await == Outcome::Aborted {
            self.settle_unrun(&message, "the turn was stopped before this call ran.");
            return false;
        }

        true
    }

    fn record_bootstrap(
        &self,
        plan: &Plan,
        bootstraps: Vec<command::Bootstrap>,
    ) -> rusqlite::Result<(Message, Vec<PartRow>)> {
        let mut message = self
            .store
            .create_reply(&plan.session.id, &plan.model_ref, &plan.session.agent)?;
        self.hub.publish(Event::MessageCreated {
            message: message.clone(),
        });

        let mut rows = Vec::new();
        for bootstrap in bootstraps {
            let mut metadata = ToolMetadata {
                engine_command: Some(bootstrap.command),
                ..Default::default()
            };
            if let Some(model) = &bootstrap.model {
                metadata.command_model = Some(format!("{}/{}", model.provider, model.model));
            }

            let part = Part::ToolCall {
                call_id: id::new("call"),
                name: bootstrap.tool,
                input: bootstrap.input,
                status: ToolStatus::Pending,
                title: None,
                output: None,
                metadata: Some(Box::new(metadata)),
                started_at: None,
                finished_at: None,
            };

            let row = self.store.add_part(&message.id, &plan.session.id, part)?;
            self.hub.publish(Event::PartCreated { part: row.clone() });
            rows.push(row);
        }

        message.status = MessageStatus::Done;
        self.finish(&mut message)?;
        Ok((message, rows))
    }

    /// One run of model steps; returns the newest prompt the last request included.
    /// Takes up what changed since the last step, then waits for what the user brought to the front.
    async fn before_step(self: &Arc<Self>, plan: &mut Plan, abort: &CancellationToken) -> Result<(), FollowError> {
        self.follow_session(plan).await?;
        self.follow_account(plan).await;
        self.wait_in_front(&plan.session.id, abort).await;
        Ok(())
    }

    pub(super) async fn run_steps(
        self: &Arc<Self>,
        plan: &mut Plan,
        abort: &CancellationToken,
        started: Option<&str>,
    ) -> Option<String> {
        let mut attempts = 0;
        let mut recovered = Recovered::default();
        let mut repeats = Repeats::default();
        let mut answered = None;
        let mut wrapping = None;
        let mut lengths = 0;

        loop {
            if let Err(reason) = self.before_step(plan, abort).await {
                self.pause(plan, reason.to_string());
                break;
            }

            let Some(mut transcript) = self.transcript_for_step(plan, abort).await else {
                break;
            };
            if self.cache_cold(plan) {
                self.clear_old_results(&mut transcript);
            }

            let wrap_up = wrapping.map(WrapUp::instruction);
            let request;
            (request, answered) = self.step_request(plan, transcript, started, wrap_up);
            let Ok(message) = self
                .store
                .create_reply(&plan.session.id, &plan.model_ref, &plan.session.agent)
            else {
                break;
            };

            self.hub.publish(Event::MessageCreated {
                message: message.clone(),
            });
            let reply = message.id.clone();

            match self.step(plan, message, &request, abort).await {
                Step::Done | Step::Continue if wrapping.is_some() => {
                    self.end_wrap_up(plan, wrapping);
                    break;
                }
                Step::Done => break,
                // A third stop at the output limit in a row ends the turn with that ending.
                Step::Length(cut) => {
                    let going_on = lengths < MAX_LENGTH_CONTINUES;
                    let ControlFlow::Continue(()) = self.after_cut_off(plan, *cut, going_on, abort).await else {
                        break;
                    };
                    lengths += 1;
                    attempts = 0;
                }
                Step::Continue => {
                    lengths = 0;
                    attempts = 0;
                    wrapping = repeats
                        .record(self.last_calls(&plan.session.id), &plan.config.limits)
                        .map(WrapUp);
                }
                Step::Retry(retry) if retry.allowed(attempts) => {
                    attempts += 1;
                    match self.wait_to_retry(plan, attempts, &retry, abort).await {
                        Wait::Elapsed => {}
                        Wait::Switched(switch) => {
                            self.adopt(plan, *switch);
                            attempts = 0;
                        }
                        Wait::Stopped => break,
                    }
                }
                Step::Retry(_) => break,
                Step::Switched(switch) => {
                    self.adopt(plan, *switch);
                    attempts = 0;
                }
                // The next pass sends the request again at once: from the next account, or after a refusal's `.`.
                Step::Switch => self.discard_refused_reply(&plan.session.id, reply),
                refused @ (Step::Overflow | Step::UnreadableImage) => {
                    let first = recovered.first(&refused);
                    if !first || !self.recover(&plan.session.id, &refused, reply, abort).await {
                        break;
                    }
                }
            }
        }

        answered
    }

    /// Leaves a note under a reply cut off at its output limit, which the next step reads after it.
    fn continue_after_length(&self, session_id: &str, reply: &str) {
        let part = Part::Continuation {
            text: LENGTH_NOTE.into(),
        };
        if let Ok(row) = self.store.add_part(reply, session_id, part) {
            self.hub.publish(Event::PartCreated { part: row });
        }
    }

    /// Recovers from a request the provider refused for what it carried; false ends the turn.
    async fn recover(
        self: &Arc<Self>,
        session_id: &str,
        refused: &Step,
        reply: String,
        abort: &CancellationToken,
    ) -> bool {
        match refused {
            Step::Overflow => self.recover_from_overflow(session_id, reply, abort).await,
            Step::UnreadableImage => self.drop_unreadable_images(session_id, reply),
            _ => false,
        }
    }

    /// Compacts an overflowing request and discards an empty refused reply once recovery succeeds. After three
    /// automatic compactions in a row failed, the refusal stands instead of sending the whole conversation again.
    async fn recover_from_overflow(
        self: &Arc<Self>,
        session_id: &str,
        reply: String,
        abort: &CancellationToken,
    ) -> bool {
        if self.compaction_keeps_failing(session_id) {
            return false;
        }
        if self
            .compact(session_id, Trigger::Overflow, &ModelChoice::default(), abort)
            .await
            .is_err()
        {
            return false;
        }

        self.discard_refused_reply(session_id, reply);
        true
    }

    /// A reply sent again from another account goes with whatever it streamed.
    fn discard_reply(&self, session_id: &str, reply: String) {
        if self.store.discard_reply(&reply).unwrap_or(false) {
            self.hub.publish(Event::MessageRemoved {
                session_id: session_id.into(),
                message_id: reply,
            });
        }
    }

    /// A refused request leaves an empty reply; once recovered, it goes, so no error stays in the transcript.
    pub(super) fn discard_refused_reply(&self, session_id: &str, reply: String) {
        if self.store.discard_empty_reply(&reply).unwrap_or(false) {
            self.hub.publish(Event::MessageRemoved {
                session_id: session_id.into(),
                message_id: reply,
            });
        }
    }

    /// The transcript for the next request, compacted first when the last reply left too little room.
    /// A failed compaction still lets the request go; if it is too long, the overflow path tries once more.
    async fn transcript_for_step(
        self: &Arc<Self>,
        plan: &Plan,
        abort: &CancellationToken,
    ) -> Option<Vec<MessageWithParts>> {
        let transcript = self.request_window(&plan.session.id)?;
        if !self.wants_compaction(&plan.session.id, &plan.model, &transcript) {
            return Some(transcript);
        }

        let _ = self
            .compact(&plan.session.id, Trigger::Auto, &ModelChoice::default(), abort)
            .await;
        if abort.is_cancelled() {
            return None;
        }

        self.request_window(&plan.session.id)
    }

    /// One assistant message and the tool calls it makes.
    async fn step(
        self: &Arc<Self>,
        plan: &mut Plan,
        mut message: Message,
        request: &Request,
        abort: &CancellationToken,
    ) -> Step {
        let mut streamed = match self.stream(&message, plan, request, abort).await {
            Ok(streamed) => streamed,
            Err(StreamError::Provider(error))
                if unless_stopped(abort, self.leave_refused_account(plan, &error)).await =>
            {
                self.failed_step(&mut message, StreamError::Provider(error));
                return Step::Switch;
            }
            Err(error) => return self.failed_step(&mut message, error),
        };
        // A safety refusal a verified account may not make sends the request again from it; the refused reply goes.
        if streamed.stop == StopReason::Refused
            && unless_stopped(abort, self.leave_refusing_account(plan, streamed.refusal.as_ref())).await
        {
            self.discard_reply(&plan.session.id, message.id);
            return Step::Switch;
        }
        let refused = streamed.stop == StopReason::Refused;
        if refused && !abort.is_cancelled() && self.retry_refusal(plan, streamed.refusal.as_ref(), abort) {
            self.discard_reply(&plan.session.id, message.id);
            return Step::Switch;
        }
        self.settle_refusal_retry(plan, refused);

        record_usage(plan, &mut message, &mut streamed);

        let ending = mark_ending(&mut message, &mut streamed, request);
        if self.finish(&mut message).is_err() {
            self.settle_unrun(&message, "the reply could not be saved, so this call was not run.");
            return Step::Done;
        }

        if let Some((_, unrun)) = ending {
            if streamed.stop == StopReason::MaxTokens && !request.no_tool_calls {
                let batch = CallBatch {
                    rows: self.settle_cut_off(&message, streamed.calls),
                    early: streamed.early,
                };
                return Step::Length(Box::new(CutOff { message, batch }));
            }
            self.settle_unrun(&message, unrun);
            return if streamed.stop == StopReason::ContextFull {
                Step::Overflow
            } else {
                Step::Done
            };
        }
        if streamed.calls.is_empty() {
            return Step::Done;
        }
        if request.no_tool_calls {
            self.settle_unrun(&message, "tools were off for this reply, so this call was not run.");
            return Step::Done;
        }

        let batch = CallBatch {
            rows: streamed.calls,
            early: streamed.early,
        };
        match self.run_calls(plan, &message, batch, abort).await {
            Outcome::Aborted => {
                self.settle_unrun(&message, "the turn was stopped before this call ran.");
                Step::Done
            }
            _ => Step::Continue,
        }
    }

    /// After a reply cut off at its output limit: runs the calls it finished and goes on when `going_on`, else closes
    /// them unrun, since the turn ends there and their results would never reach the model.
    async fn after_cut_off(
        self: &Arc<Self>,
        plan: &Plan,
        cut: CutOff,
        going_on: bool,
        abort: &CancellationToken,
    ) -> ControlFlow<()> {
        let CutOff { message, batch } = cut;
        if !going_on {
            self.settle_unrun(
                &message,
                "the reply hit its output limit again and the turn ended there, so this call was not run.",
            );
            return ControlFlow::Break(());
        }
        if !batch.rows.is_empty() && self.run_calls(plan, &message, batch, abort).await == Outcome::Aborted {
            self.settle_unrun(&message, "the turn was stopped before this call ran.");
            return ControlFlow::Break(());
        }

        self.continue_after_length(&plan.session.id, &message.id);
        ControlFlow::Continue(())
    }

    fn failed_step(&self, message: &mut Message, error: StreamError) -> Step {
        match error {
            StreamError::Switched(switch) => {
                self.discard_reply(&message.session_id, message.id.clone());
                Step::Switched(switch)
            }
            StreamError::Aborted => {
                message.status = MessageStatus::Aborted;
                let _ = self.finish(message);
                self.settle_unrun(message, "the reply was stopped before this call ran.");
                Step::Done
            }
            StreamError::Provider(error) => {
                message.status = MessageStatus::Error;
                message.error = Some(error.to_string());
                let _ = self.finish(message);
                self.settle_unrun(
                    message,
                    "the reply failed before it finished, so its calls were not trusted to run.",
                );
                if error.is_context_overflow() {
                    return Step::Overflow;
                }
                if error.is_unreadable_image() {
                    return Step::UnreadableImage;
                }

                Retry::from(&error).map_or(Step::Done, Step::Retry)
            }
        }
    }

    /// Opens the response with `masks` hiding the secrets. A refused sign-in is renewed once and the request sent
    /// again; the turn keeps the new token.
    async fn open_response(
        &self,
        plan: &mut Plan,
        request: &Request,
        masks: &crate::llm::mask::Masks,
    ) -> Result<llm::ChunkStream, llm::Error> {
        let request = &*masks.request(request);
        let refused = match plan.provider.stream(request, &plan.credential).await {
            Err(llm::Error::Unauthenticated(words)) if matches!(plan.credential, Credential::OAuth { .. }) => words,
            opened => return opened,
        };
        match self
            .renew(
                &plan.model_ref.provider,
                plan.account.as_deref(),
                plan.credential.clone(),
            )
            .await
        {
            Ok(fresh) => plan.credential = fresh,
            Err(error) => return Err(llm::Error::Unauthenticated(format!("{refused} ({error})"))),
        }

        plan.provider.stream(request, &plan.credential).await
    }

    async fn stream(
        self: &Arc<Self>,
        message: &Message,
        plan: &mut Plan,
        request: &Request,
        abort: &CancellationToken,
    ) -> Result<Streamed, StreamError> {
        // One snapshot for the whole response: a reload while it streams must not reveal by other pairs than it hid by.
        let masks = self.hooks.masks();
        let sent = super::cache_watch::segments(&masks.request(request));
        let mut switch = plan.retry_switch.take();
        let opened = tokio::select! {
            // A switch already sent wins over a response opening in the same poll; the user was told it took.
            biased;
            Ok(switched) = async { switch.as_mut().unwrap().await }, if switch.is_some() => {
                return Err(StreamError::Switched(Box::new(switched)));
            }
            opened = self.open_response(plan, request, &masks) => opened.map_err(StreamError::Provider),
            () = abort.cancelled() => Err(StreamError::Aborted),
        };
        plan.retry_switch = switch;
        self.close_retry_switch(plan);
        let mut chunks = opened?;
        let mut assembler = Assembler::new(&self.store, &self.hub, message).revealing(masks);
        let files = self.turns.files_for(&self.store, &plan.session.id);
        let mut early = early::Early::new(abort);
        let scope = early::ReadScope {
            engine: self,
            plan,
            message,
            files: &files,
        };

        loop {
            // Only leading reads may start before the reply finishes streaming.
            for row in assembler.calls[early.seen()..]
                .iter()
                .filter(|_| !request.no_tool_calls)
            {
                early.consider(&scope, row);
            }
            let next = tokio::select! {
                chunk = chunks.next() => chunk,
                () = abort.cancelled() => {
                    let _ = assembler.stop_block();
                    return Err(StreamError::Aborted);
                }
            };
            match next {
                Some(Ok(llm::Chunk::Limits(limits))) => self.record_limits(scope.plan, limits),
                Some(Ok(chunk)) => assembler
                    .apply(chunk)
                    .map_err(|error| StreamError::Provider(llm::Error::Transport(error.to_string())))?,
                Some(Err(error)) => {
                    let _ = assembler.stop_block();
                    return Err(StreamError::Provider(error));
                }
                None => break,
            }
        }

        let _ = assembler.stop_block();
        let cache_miss = self.turns.cache_watch.observe(&plan.session.id, sent, assembler.usage);
        if let Some(why) = &cache_miss {
            eprintln!("drift: session {} {why}", plan.session.id);
        }
        self.warm_after(scope.plan);
        let expired = cache_miss
            .as_deref()
            .is_some_and(super::cache_watch::CacheWatch::expired);
        plan.cache_stretched |= plan.requested && expired;
        plan.requested = true;
        let Some(stop) = assembler.stop else {
            return Err(StreamError::Provider(llm::Error::Transport(
                "stream ended without a stop reason".into(),
            )));
        };

        Ok(Streamed {
            usage: assembler.usage,
            cache_miss,
            generation_ms: assembler.generation_ms(),
            stop,
            refusal: assembler.refusal,
            calls: assembler.calls,
            early,
        })
    }
}

/// The reply's usage, cost, account and timing, as its stream reported them.
fn record_usage(plan: &Plan, message: &mut Message, streamed: &mut Streamed) {
    message.usage = streamed.usage;
    message.cache_miss = streamed.cache_miss.take();
    message.generation_ms = streamed.generation_ms;
    message.account = plan.account.clone();
    message.cost = cost(&plan.model, streamed.usage);
    message.status = MessageStatus::Done;
}

/// Whether `switch` found another account, given up as `false` once Stop is pressed: renewing one can take a while.
async fn unless_stopped(abort: &CancellationToken, switch: impl std::future::Future<Output = bool>) -> bool {
    tokio::select! {
        switched = switch => switched,
        () = abort.cancelled() => false,
    }
}

/// Records how a reply ended on its message; for an incomplete one, its error and what its unrun calls are told.
fn mark_ending(message: &mut Message, streamed: &mut Streamed, request: &Request) -> Option<(String, &'static str)> {
    // An incomplete reply cannot supply trustworthy tool arguments.
    let ending = match streamed.stop {
        StopReason::MaxTokens => Some((
            format!("{OUTPUT_LIMIT_ENDING} ({} tokens).", request.max_tokens),
            "the reply hit its output limit, so this call's input may be cut short.",
        )),
        StopReason::Refused => Some((
            REFUSED_ENDING.to_string(),
            "the reply stopped early before this call ran; rephrase the request and try again.",
        )),
        StopReason::ContextFull => {
            message.status = MessageStatus::Error;
            Some((
                "The reply ran into the end of the context window.".to_string(),
                "the reply ran out of context, so this call's input may be cut short.",
            ))
        }
        _ => None,
    };
    if let Some((error, _)) = &ending {
        message.error = Some(error.clone());
    }
    message.refusal = streamed.refusal.take().filter(|_| streamed.stop == StopReason::Refused);
    message.ending = match streamed.stop {
        StopReason::MaxTokens => Some(types::Ending::Length),
        StopReason::Refused => Some(types::Ending::Refused),
        _ if request.no_tool_calls => Some(types::Ending::Limit),
        _ => None,
    };

    ending
}
