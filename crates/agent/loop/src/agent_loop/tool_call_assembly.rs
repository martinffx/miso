use miso_core::config::ToolLimits;
use miso_core::types::event::SessionDraft;
use miso_core::types::{ItemId, ToolItem};
use miso_tools::{ToolInvocation, ToolRegistry};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

pub(super) const TOOL_CALL_LIMIT_ERROR: &str =
    "the turn reached its tool-call limit; raise tools.limits.calls_per_turn to allow more";

pub(super) struct ToolCallAssembly {
    registry: Arc<ToolRegistry>,
    allowed_tool_names: HashSet<String>,
    limits: ToolLimits,
    calls_seen: usize,
    item_ids: HashMap<String, ItemId>,
    call_ids: HashMap<String, ItemId>,
    arguments: HashMap<String, String>,
    completed: HashSet<String>,
    sequences: HashMap<String, usize>,
    plans: VecDeque<(String, ItemId)>,
    ready: Vec<ToolInvocation>,
    overflowed: bool,
}

impl ToolCallAssembly {
    pub(super) fn new(
        registry: Arc<ToolRegistry>,
        allowed_tool_names: Vec<String>,
        limits: ToolLimits,
        calls_seen: usize,
    ) -> Self {
        Self {
            registry,
            allowed_tool_names: allowed_tool_names.into_iter().collect(),
            limits,
            calls_seen,
            item_ids: HashMap::new(),
            call_ids: HashMap::new(),
            arguments: HashMap::new(),
            completed: HashSet::new(),
            sequences: HashMap::new(),
            plans: VecDeque::new(),
            ready: Vec::new(),
            overflowed: false,
        }
    }
    pub(super) fn has_calls(&self) -> bool {
        !self.item_ids.is_empty()
    }
    pub(super) fn call_count(&self) -> usize {
        self.call_ids.len()
    }
    /// Session item per provider call id, inverted for the launch-context refresh.
    pub(super) fn tool_call_ids(&self) -> HashMap<ItemId, String> {
        self.call_ids
            .iter()
            .map(|(call_id, item)| (*item, call_id.clone()))
            .collect()
    }
    #[cfg(test)]
    pub(super) fn item_id(&self, provider_item_id: &str) -> Option<ItemId> {
        self.item_ids.get(provider_item_id).copied()
    }
    pub(super) fn overflowed(&self) -> bool {
        self.overflowed
    }
    fn fail(&mut self, draft: &mut SessionDraft, id: ItemId, code: &str, message: &str) {
        let result = miso_core::tool::ToolResult::from_execution(
            Err(miso_core::tool::ToolError::failure(code, message)),
            false,
        );
        let _ = draft.apply_decider(|s| s.settle_provider_tool(id, result));
    }
    pub(super) fn start(
        &mut self,
        draft: &mut SessionDraft,
        item_id: String,
        call_id: String,
        name: String,
    ) -> Result<(), String> {
        if let Some(id) = self
            .item_ids
            .get(&item_id)
            .or_else(|| self.call_ids.get(&call_id))
            .copied()
        {
            let provider_id = self
                .item_ids
                .iter()
                .find(|(_, existing)| **existing == id)
                .unwrap()
                .0
                .clone();
            if self.completed.insert(provider_id) {
                self.fail(
                    draft,
                    id,
                    "invalid_arguments",
                    "duplicate provider tool correlation",
                );
            }
            return Err("provider protocol error: duplicate provider tool correlation".into());
        }
        if self.calls_seen >= self.limits.calls_per_turn.get() {
            self.overflowed = true;
            return Err(TOOL_CALL_LIMIT_ERROR.into());
        }
        let plan = name == "plan" && self.allowed_tool_names.contains(&name);
        let id = draft
            .apply_decider(|s| s.append_provider_tool_call(&item_id, &call_id, name, ""))
            .map_err(|_| "provider protocol error: invalid tool correlation".to_string())?;
        if plan {
            self.plans.push_back((item_id.clone(), id));
        }
        self.sequences.insert(item_id.clone(), self.item_ids.len());
        self.item_ids.insert(item_id, id);
        self.call_ids.insert(call_id, id);
        self.calls_seen = self.calls_seen.saturating_add(1);
        Ok(())
    }
    pub(super) fn append_delta(
        &mut self,
        draft: &mut SessionDraft,
        item_id: &str,
        delta: String,
    ) -> Result<(), String> {
        let id = *self.item_ids.get(item_id).ok_or_else(|| {
            format!("provider protocol error: orphan tool arguments delta '{item_id}'")
        })?;
        if self.completed.contains(item_id) {
            return Ok(());
        }
        let arguments = self.arguments.entry(item_id.into()).or_default();
        if arguments.len().saturating_add(delta.len()) > self.limits.arguments_bytes.get() {
            self.completed.insert(item_id.into());
            self.arguments.insert(item_id.into(), "{}".into());
            let _ = draft.apply_decider(|s| {
                s.set_provider_tool_item_input_by_provider_item_id(item_id, "{}")
            });
            self.fail(
                draft,
                id,
                "invalid_arguments",
                "provider tool arguments exceed configured limit",
            );
        } else {
            arguments.push_str(&delta);
        }
        Ok(())
    }
    pub(super) fn complete(
        &mut self,
        draft: &mut SessionDraft,
        item_id: &str,
        arguments: String,
    ) -> Result<(), String> {
        let id = *self.item_ids.get(item_id).ok_or_else(|| {
            format!("provider protocol error: orphan tool arguments completion '{item_id}'")
        })?;
        if !self.completed.insert(item_id.into()) {
            if self.arguments.get(item_id) == Some(&arguments) {
                tracing::debug!(provider_item_id = item_id, tool_item_id = %id, "ignored duplicate tool arguments completion");
            } else {
                tracing::warn!(provider_item_id = item_id, tool_item_id = %id, "ignored conflicting tool arguments completion; first completion retained");
            }
            return Ok(());
        }
        if arguments.len() > self.limits.arguments_bytes.get() {
            self.arguments.insert(item_id.into(), "{}".into());
            let _ = draft.apply_decider(|s| {
                s.set_provider_tool_item_input_by_provider_item_id(item_id, "{}")
            });
            self.fail(
                draft,
                id,
                "invalid_arguments",
                "provider tool arguments exceed configured limit",
            );
            return Ok(());
        }
        self.arguments.insert(item_id.into(), arguments.clone());
        draft
            .apply_decider(|s| {
                s.set_provider_tool_item_input_by_provider_item_id(item_id, arguments.clone())
            })
            .map_err(|_| {
                format!("provider protocol error: invalid tool arguments completion '{item_id}'")
            })?;
        self.check(draft, item_id, id, &arguments)
    }
    /// Takes over a call an earlier run of the loop assembled and left open: it goes through the
    /// checks of a completed call again. It already counts in `calls_seen`.
    pub(super) fn readmit(
        &mut self,
        draft: &mut SessionDraft,
        call: &ToolItem,
    ) -> Result<(), String> {
        let Some(item_id) = call.provider_item_id() else {
            return Ok(());
        };
        let id = call.id();
        if call.name() == "plan" && self.allowed_tool_names.contains(call.name()) {
            self.plans.push_back((item_id.into(), id));
        }
        self.sequences.insert(item_id.into(), self.item_ids.len());
        self.item_ids.insert(item_id.into(), id);
        self.call_ids.insert(call.call_id().into(), id);
        self.completed.insert(item_id.into());
        self.check(draft, item_id, id, call.input())
    }
    /// Settles a call that cannot run, records a question, or readies the call for the scheduler.
    fn check(
        &mut self,
        draft: &mut SessionDraft,
        item_id: &str,
        id: ItemId,
        arguments: &str,
    ) -> Result<(), String> {
        let name = draft
            .session()
            .provider_tool_item(id)
            .unwrap()
            .name()
            .to_string();
        if !self.allowed_tool_names.contains(&name) {
            self.fail(draft, id, "unknown_tool", "tool is unknown or ineligible");
            return Ok(());
        }
        if name == "plan" {
            return Ok(());
        }
        if draft
            .session()
            .provider_tool_item(id)
            .is_some_and(|tool| tool.kind() == miso_core::types::ToolKind::Question)
        {
            // A question never runs: a valid request waits in the session for the user's
            // answer, an invalid one fails the call.
            // A call that cannot be recorded would never be offered or scheduled and would hang
            // the turn, so the failure is a protocol error rather than silence.
            let recorded = match miso_core::question::parse_request(arguments) {
                Ok(_) => draft.apply_decider(|s| s.ask_provider_question(id)),
                Err(error) => draft.apply_decider(|s| {
                    s.settle_provider_tool(
                        id,
                        miso_core::tool::ToolResult::from_execution(Err(error), false),
                    )
                }),
            };
            recorded.map_err(|_| {
                format!("provider protocol error: invalid question call '{item_id}'")
            })?;
            return Ok(());
        }
        let result = serde_json::from_str(arguments)
            .map_err(|_| {
                miso_core::tool::ToolError::failure("invalid_arguments", "invalid tool arguments")
            })
            .and_then(|arguments| {
                self.registry
                    .lookup(&name, &arguments, "code")
                    .map(|tool| (tool, arguments))
            });
        match result {
            Ok((tool, arguments)) => self.ready.push(ToolInvocation::registered(
                self.sequences[item_id],
                id,
                tool,
                arguments,
            )),
            Err(error) => {
                let _ = draft.apply_decider(|s| {
                    s.settle_provider_tool(
                        id,
                        miso_core::tool::ToolResult::from_execution(Err(error), false),
                    )
                });
            }
        }
        Ok(())
    }
    /// Completions can be interleaved. Hold later actions until the earlier plan calls settle.
    pub(super) fn next_plan(&mut self, session: &miso_core::types::Session) -> Option<ItemId> {
        while let Some((provider_id, id)) = self.plans.front() {
            if !self.completed.contains(provider_id) {
                return None;
            }
            let id = *id;
            self.plans.pop_front();
            if session.tool_item_status(id) == Some(miso_core::types::ToolItemStatus::Pending) {
                return Some(id);
            }
        }
        None
    }
    pub(super) fn take_admissible(&mut self) -> Vec<ToolInvocation> {
        std::mem::take(&mut self.ready)
    }
    pub(super) fn fail_incomplete(&mut self, draft: &mut SessionDraft) {
        for (provider_id, id) in self.item_ids.clone() {
            if self.completed.insert(provider_id) {
                self.fail(
                    draft,
                    id,
                    "invalid_arguments",
                    "incomplete provider tool call",
                );
            }
        }
    }
}
