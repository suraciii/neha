//! Recorded answers and replay lookups for one Run's tool calls.
//!
//! A replay reads the answer the record already holds instead of running a
//! call again; the history tools answer through the same recorded path.

use neha::computer::ToolOutput;
use neha::record::{EventDraft, EventKind, MemoryAnswered};
use neha_loop::tools::MemoryCall;
use neha_loop::{LoopError, RecordedCall as LoopCall};
use neha_record::state::VaultRequestView;
use serde_json::Value;

use crate::run::action;
use crate::run::action::{HistoryScope, answer as answer_history};

use super::recorder::RunRecorder;

#[cfg(feature = "test-support")]
use super::{memory_pause, replay_pause};

impl RunRecorder<'_, '_> {
    /// Answers one read-only history or Group call from the record.
    ///
    /// The query runs no lock and no write: it reads the Run's Conversation
    /// through the history reader, and the answer is then recorded like any
    /// other memory answer so a replay reads the same text. The history tools
    /// read at the Run's start cursor, the Group tools at the latest one, and
    /// the Library tool the current Conversation's or Board's Library, with
    /// narrowed Page access hidden in a shared container.
    pub(super) async fn history(
        &mut self,
        step: u32,
        call: &LoopCall,
        request: &MemoryCall,
    ) -> Result<ToolOutput, LoopError> {
        // A call the record already answered does not run again: a replay
        // returns the exact text the Model read the first time.
        if let Some(answer) = self.recorded_answer(step, call)? {
            return Ok(ToolOutput::full(answer));
        }
        let scope = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            HistoryScope::for_run(&state, self.log.run)?
        };
        let (answer, resolved_group) = answer_history(
            self.log.store().backend(),
            self.log.state(),
            &scope,
            &self.mcp,
            request,
        )
        .await?;
        // A test can revoke a target between the query and the write-lock
        // recheck below, so the refusal is deterministic.
        #[cfg(feature = "test-support")]
        replay_pause::before_recheck(self.log.bot).await;
        // The answer commits under the same lock a memory write takes, so two
        // calls can never record two answers for one call.
        let _write = self.log.locks().approvals().await;
        if let Some(recorded) = self.recorded_answer(step, call)? {
            return Ok(ToolOutput::full(recorded));
        }
        // The boundary is checked again under the write lock: a removal that
        // landed while the query ran answers the live refusal instead.
        let answer = {
            let state = self
                .log
                .state()
                .read()
                .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;
            match action::recheck_call(&state, &scope, request, resolved_group) {
                Ok(()) => answer,
                Err(refusal) => refusal,
            }
        };
        let draft = self.memory_answered(step, call, &answer)?;
        self.log.append(vec![draft]).await?;
        // A test can stop the Space after the answer committed but before the
        // step finished, so a restart must replay the answer it recorded.
        #[cfg(feature = "test-support")]
        memory_pause::after_append(self.log.bot).await;

        Ok(ToolOutput::full(answer))
    }

    /// Returns the answer the record keeps for one memory call, when it has
    /// one. A replay returns it instead of running the call again.
    pub fn recorded_answer(&self, step: u32, call: &LoopCall) -> Result<Option<String>, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

        Ok(state
            .memory_answer(self.log.run, step, &call.call)
            .map(str::to_owned))
    }

    /// Returns the schemas one recorded `load_tools` answer names.
    ///
    /// Gateway-era answers carrying inline `definitions` restore only built-in
    /// group schemas to the top-level `tools` array (deferred MCP tools stay
    /// behind `call_mcp_tool`). Legacy answers without `definitions` keep
    /// restoring MCP specs so in-flight Runs across upgrades finish cleanly.
    pub(super) fn recorded_loaded_tools(&self, answer: &str) -> Vec<neha_loop::ToolSpec> {
        let Ok(value) = serde_json::from_str::<Value>(answer) else {
            return Vec::new();
        };
        let has_inline_definitions = value
            .get("definitions")
            .and_then(Value::as_array)
            .is_some_and(|defs| !defs.is_empty());
        value
            .get("loaded")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|name| {
                if has_inline_definitions {
                    self.mcp.builtin_spec(name)
                } else {
                    self.mcp.spec(name)
                }
            })
            .collect()
    }

    /// Returns the answer the record keeps for one plan call, when it has one.
    /// A replay returns it instead of writing the plan again; a refused call
    /// keeps its refusal as a memory answer and wrote no plan.
    pub fn recorded_plan(&self, step: u32, call: &LoopCall) -> Result<Option<String>, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

        Ok(state
            .plan_write(self.log.run, step, &call.call)
            .map(neha_loop::tools::plan_output)
            .or_else(|| {
                state
                    .memory_answer(self.log.run, step, &call.call)
                    .map(str::to_owned)
            }))
    }

    /// Returns the answer the record keeps for one Vault call, when it has
    /// one. A replay returns it instead of running the call again.
    pub fn recorded_vault_answer(
        &self,
        step: u32,
        call: &LoopCall,
    ) -> Result<Option<String>, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

        Ok(state
            .vault_answer(self.log.run, step, &call.call)
            .map(str::to_owned))
    }

    /// Returns the credential request this run made for one call, if any.
    pub async fn vault_request_at(
        &self,
        step: u32,
        call: &LoopCall,
    ) -> Result<Option<VaultRequestView>, LoopError> {
        let requests = self
            .log
            .store()
            .reader()
            .vault_requests_for_run(self.log.run)
            .await
            .map_err(|error| LoopError::Record(error.to_string()))?;
        Ok(requests.into_iter().find(|request| {
            request.run == self.log.run && request.step == step && request.call == call.call
        }))
    }

    /// Returns the Question this run made for one call, if any.
    pub(super) fn question_at(
        &self,
        step: u32,
        call: &LoopCall,
    ) -> Result<Option<neha_record::state::QuestionView>, LoopError> {
        let state = self
            .log
            .state()
            .read()
            .map_err(|_| LoopError::Record("the Space state is locked".to_owned()))?;

        Ok(state
            .questions
            .values()
            .find(|question| {
                question.run == self.log.run && question.step == step && question.call == call.call
            })
            .cloned())
    }

    /// Returns the event that records one memory call's answer.
    pub fn memory_answered(
        &self,
        step: u32,
        call: &LoopCall,
        answer: &str,
    ) -> Result<EventDraft, LoopError> {
        let data = MemoryAnswered {
            run: self.log.run,
            step,
            call: call.call.clone(),
            answer: answer.to_owned(),
        };
        let data =
            serde_json::to_value(data).map_err(|error| LoopError::Record(error.to_string()))?;

        Ok(self.log.bot_draft(EventKind::MemoryAnswered, data))
    }
}
