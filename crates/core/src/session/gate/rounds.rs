//! The model loop of a turn, as phases of [`Turn`]: what the host reads from the user's own words before any
//! model is asked, then rounds of asking the model, and either finishing on its words or dispatching its
//! calls through the gate and settling what they left. Being a child of the gate module, it works on the
//! turn's private state; `run_turn_from` sees none of it.

use super::*;

impl<H: ToolHost> Turn<'_, H> {
    /// Run the turn to its end: the host's own answers first, then rounds with the model.
    pub(in crate::session) async fn run<B: ChatBackend>(
        &mut self,
        backend: &B,
        user_text: &str,
    ) -> TurnResult {
        if self.ctl.cancel.is_cancelled() {
            return self.cancelled(&[], None);
        }
        if let Some(r) = self.answer_before_model(user_text).await {
            return r;
        }
        let mut round = 0;
        loop {
            if let Some(r) = self.limit_before_round(round) {
                return r;
            }
            round += 1;
            self.st.spoke_round = false;
            if let Some(r) = self.round(backend, round).await {
                return r;
            }
        }
    }

    /// What the host answers itself, from the user's words, without asking the model: a question it asked,
    /// a note command, the answer to a held action (REQ-SEC-011, REQ-SEC-017). `Some` ends the turn.
    async fn answer_before_model(&mut self, user_text: &str) -> Option<TurnResult> {
        if let Some(r) = self.answer_first(user_text).await {
            return Some(r);
        }
        if !self.by_user {
            return None;
        }
        // A question the assistant asked is answered by this turn; "never mind" drops it.
        let (now, mono) = (self.now, self.mono);
        let asked = self
            .conv
            .clarify
            .take_if(|c| mono - c.asked_at <= CONFIRM_WINDOW_SECS)
            .is_some();
        if asked && is_no(self.cfg.lang, user_text) {
            return Some(self.finish("Okay, never mind."));
        }
        // Notes are the user's to change, by their own words, and never go through the model (REQ-SEC-017).
        if let Some(cmd) = notes::parse(self.cfg.lang, user_text) {
            let speech = run_note_command(self.conv, cmd, now, mono);
            return Some(self.finish(&speech));
        }
        None
    }

    /// The checks before asking the model again: cancel, the round and time limits, the daily caps.
    fn limit_before_round(&mut self, round: usize) -> Option<TurnResult> {
        if self.ctl.cancel.is_cancelled() {
            return Some(self.cancelled(&[], None));
        }
        if round >= self.cfg.max_tool_loops {
            return Some(self.stopped(Stop::Rounds));
        }
        if self.st.over_deadline(self.ctl, &self.cfg) {
            return Some(self.stopped(Stop::Deadline));
        }
        if let Err(limit) = self.usage.check(self.day) {
            // Ended like any other turn, with the words said as the reply, so the history keeps its bound and
            // holds no run of unanswered requests (REQ-AST-007).
            self.result.end = TurnEnd::Limit(limit);
            return Some(self.finish(&limit.to_string()));
        }
        None
    }

    /// One round: ask the model, then finish on its words or run its calls. `Some` ends the turn; `None`
    /// means the calls were settled and another round may follow.
    async fn round<B: ChatBackend>(&mut self, backend: &B, round: usize) -> Option<TurnResult> {
        let mut tools = offered(&*self.host, &self.cfg);
        tools.extend(pseudo_tools(self.conv, self.by_user));
        let mut completion = match self.ask_model(backend, &tools).await {
            Ok(c) => c,
            Err(ended) => return Some(ended),
        };
        if completion.tool_calls.is_empty() {
            return Some(self.finish_on_words(&completion));
        }
        self.conv.unique_call_ids(&mut completion.tool_calls);
        // The provider's own blocks (Anthropic's thinking) go with the reply, so the next round of this turn can send
        // them back ([`crate::anthropic`]).
        self.conv.history.push(Message {
            blocks: completion.blocks.take(),
            ..Message::assistant_calls(completion.text.clone(), completion.tool_calls.clone())
        });
        let spaced = self
            .st
            .last_spoke
            .is_none_or(|x| self.ctl.now() - x >= PROGRESS_GAP_SECS);
        self.speak_ahead(round, &completion, spaced);
        let dispatched = self
            .dispatch(Some(backend), &completion.tool_calls, &tools, spaced)
            .await;
        self.settle(dispatched)
    }

    /// Ask the model once. `Err` is the finished turn: the user cancelled while the request was in flight, or
    /// the model did not answer. There is no second model to try (REQ-AST-009 was removed), and the daily
    /// caps were checked just before, by `limit_before_round`.
    async fn ask_model<B: ChatBackend>(
        &mut self,
        backend: &B,
        tools: &[ToolSpec],
    ) -> Result<Completion, TurnResult> {
        let day = self.day;
        let mut req = self
            .conv
            .request(&self.cfg.model, tools.to_vec(), self.cfg.max_tokens);
        // The system prompt stays as it was on the turn's first round. Its recent-actions list grows as the calls of
        // this turn run, but the model already has their results; a prompt that changed between rounds would make
        // Anthropic drop the thinking that led to the calls, and would restart every provider's prompt cache.
        if let Some(first) = req
            .messages
            .first_mut()
            .filter(|m| m.role == crate::llm::Role::System)
        {
            match &self.st.system {
                Some(fixed) => first.content.clone_from(fixed),
                None => self.st.system = Some(first.content.clone()),
            }
        }
        self.result.model_requests += 1;
        // A model request in flight is abandoned if the user says stop.
        let outcome = tokio::select! {
            r = backend.complete(&req) => Some(r),
            () = self.ctl.cancel.cancelled() => None,
        };
        match outcome {
            None => {
                self.usage.record_abandoned(day, &req);
                Err(self.cancelled(&[], None))
            }
            Some(Ok(c)) => {
                self.usage.record_reply(day, &req, &c);
                Ok(c)
            }
            Some(Err(e)) => {
                // An answer that was cut off after it began may have been billed (REQ-AST-011).
                self.usage.record_failed(day, &req, &e);
                self.result.end = TurnEnd::Failed(e);
                Err(self.finish("Sorry, I couldn't reach the language model."))
            }
        }
    }

    /// End the turn on a reply without calls: its words are the answer.
    fn finish_on_words(&mut self, completion: &Completion) -> TurnResult {
        // The last thing was a call too long to read back: whatever the model says, the user hears that
        // nothing was done.
        if let Some(tool) = self.st.too_long.take() {
            return self.finish_too_long(&tool);
        }
        let text = completion.text.trim();
        if text.is_empty() && self.st.last_fail.is_some() {
            // The last thing that happened was a failure and the model said nothing: never "Done."
            return self.failed();
        }
        self.result.speech = if text.is_empty() {
            "Done.".to_owned()
        } else {
            text.to_owned()
        };
        // A model that asks in its own words, without `ask_user`, still waits for an answer: the speaker keeps
        // listening after it (REQ-VOI-007). Any other answer ends the conversation. Only a turn the user started
        // may open the microphone (REQ-SEC-012), as with `ask_user`.
        if self.by_user && ends_with_question(text) {
            self.result.expects_reply = true;
        }
        self.conv
            .history
            .push(Message::assistant(self.result.speech.clone()));
        self.conv.trim();
        take(&mut self.result)
    }

    /// Words the model has for the user alongside its calls are the plan (first round) or a progress remark;
    /// with several calls and no words the host writes the plan (REQ-AST-020).
    fn speak_ahead(&mut self, round: usize, completion: &Completion, spaced: bool) {
        let words = first_sentence(&completion.text);
        if round == 1 && self.cfg.plan_speech {
            if !words.is_empty() {
                say_early(self.ctl, &mut self.result, &mut self.st, words);
            } else if completion.tool_calls.len() >= 3 {
                say_early(
                    self.ctl,
                    &mut self.result,
                    &mut self.st,
                    plan_from_calls(&completion.tool_calls),
                );
            }
        } else if round > 1 && self.cfg.progress_speech && !words.is_empty() && spaced {
            say_early(self.ctl, &mut self.result, &mut self.st, words);
        }
    }
}

/// Whether spoken text ends with a question: its last character, past closing quotes and brackets, is a question
/// mark (ASCII or full-width).
pub(in crate::session) fn ends_with_question(text: &str) -> bool {
    text.trim_end()
        .trim_end_matches(['"', '\'', '\u{201d}', '\u{2019}', ')', ']', '\u{bb}'])
        .trim_end()
        .ends_with(['?', '\u{ff1f}'])
}

#[cfg(test)]
mod question_tests {
    use super::ends_with_question;

    // REQ-VOI-007: a reply that ends with a question keeps the speaker listening; any other does not.
    #[test]
    fn a_reply_ending_with_a_question_mark_waits_for_an_answer() {
        for q in [
            "Which one, the kitchen or the bedroom?",
            "Shall I set it? ",
            "Do you mean \"Bob\"?\"",
            "Want me to add it (to the list)?)",
            "\u{4f60}\u{597d}\u{ff1f}",
        ] {
            assert!(ends_with_question(q), "{q}");
        }
        for a in [
            "Timer set for ten minutes.",
            "It's 3 pm.",
            "",
            "Why? Because it rained.",
            "Done!",
        ] {
            assert!(!ends_with_question(a), "{a}");
        }
    }
}
