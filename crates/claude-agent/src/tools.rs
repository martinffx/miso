//! The in-process MCP server: answers Claude Code's control requests and holds each tool call
//! until the caller gives its result.
//!
//! The reader task serves, so nothing depends on the caller polling [`crate::ClaudeProcess::next`].
//! A call and its result meet in [`State`] whichever comes first, matched by tool use id. There
//! is no timer: a held call waits for as long as Claude Code does. Arguments and outputs are
//! never logged.

use crate::Error;
use crate::wire::{ControlBody, ControlRequest};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::sync::mpsc::UnboundedSender;

const DEFAULT_PROTOCOL: &str = "2025-11-25";
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// A tool offered to Claude Code. Its name is shown as `mcp__<server>__<name>`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// A JSON Schema object.
    pub input_schema: Value,
}

/// A `tools/call` that is waiting for its result.
struct Held {
    request_id: String,
    rpc_id: Value,
}

#[derive(Default)]
struct State {
    /// Results given before their call arrived.
    answers: HashMap<String, String>,
    held: HashMap<String, Held>,
    /// Calls Claude Code gave up on: an answer for one would go nowhere.
    cancelled: HashSet<String>,
}

pub(crate) struct Tools {
    server: String,
    defs: Vec<ToolDef>,
    lines: UnboundedSender<String>,
    state: Mutex<State>,
}

impl Tools {
    pub(crate) fn new(server: String, defs: Vec<ToolDef>, lines: UnboundedSender<String>) -> Self {
        Self {
            server,
            defs,
            lines,
            state: Mutex::default(),
        }
    }

    /// Replies to one control request. Anything but an MCP message for our server is refused.
    pub(crate) fn serve(&self, request: ControlRequest) {
        let id = &request.request_id;
        match request.body {
            ControlBody::McpMessage {
                server_name,
                message,
            } if server_name == self.server => self.mcp(id, &message),
            ControlBody::McpMessage { .. } => self.refuse(id, "unknown server"),
            ControlBody::Other { .. } => self.refuse(id, "unsupported"),
        }
    }

    /// Claude Code gave up on a control request (`control_cancel_request`).
    pub(crate) fn cancel_request(&self, request_id: &str) {
        self.cancel(|held| held.request_id == request_id);
    }

    /// Hands over a result: replies at once to a held call, else keeps it for the call.
    pub(crate) fn answer(&self, tool_use_id: &str, output: &str) -> Result<(), Error> {
        let mut state = self.state();
        if state.cancelled.contains(tool_use_id) {
            return Err(Error::CallCancelled(tool_use_id.to_owned()));
        }
        match state.held.remove(tool_use_id) {
            Some(held) => self.send(&held.request_id, &held.rpc_id, Ok(output_of(output))),
            None => {
                state
                    .answers
                    .insert(tool_use_id.to_owned(), output.to_owned());
                Ok(())
            }
        }
    }

    fn mcp(&self, request_id: &str, message: &Value) {
        let method = message["method"].as_str().unwrap_or_default();
        let params = &message["params"];
        let Some(rpc_id) = message.get("id").filter(|id| !id.is_null()) else {
            // A notification: acknowledged, with no id to echo.
            if method == "notifications/cancelled" {
                self.cancel(|held| Some(&held.rpc_id) == params.get("requestId"));
            }
            let _ = self.write(&success(
                request_id,
                json!({"jsonrpc": "2.0", "result": {}}),
            ));
            return;
        };
        let outcome = match method {
            "initialize" => Ok(json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or(DEFAULT_PROTOCOL),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": self.server, "version": "0"},
            })),
            "tools/list" => Ok(json!({"tools": self.defs.iter().map(listed).collect::<Vec<_>>()})),
            "tools/call" => return self.call(request_id, rpc_id, params),
            _ => Err((METHOD_NOT_FOUND, "method not found")),
        };
        let _ = self.send(request_id, rpc_id, outcome);
    }

    fn call(&self, request_id: &str, rpc_id: &Value, params: &Value) {
        let known = params["name"]
            .as_str()
            .is_some_and(|name| self.defs.iter().any(|def| def.name == name));
        let Some(tool_use_id) = params["_meta"]["claudecode/toolUseId"].as_str() else {
            let _ = self.send(
                request_id,
                rpc_id,
                Err((INVALID_PARAMS, "missing tool use id")),
            );
            return;
        };
        if !known {
            let _ = self.send(request_id, rpc_id, Err((INVALID_PARAMS, "unknown tool")));
            return;
        }
        let mut state = self.state();
        // A call that comes again after a cancellation is live again.
        state.cancelled.remove(tool_use_id);
        match state.answers.remove(tool_use_id) {
            Some(output) => {
                let _ = self.send(request_id, rpc_id, Ok(output_of(&output)));
            }
            None => {
                let held = Held {
                    request_id: request_id.to_owned(),
                    rpc_id: rpc_id.clone(),
                };
                // The same id again: the old request would never be answered.
                if let Some(old) = state.held.insert(tool_use_id.to_owned(), held) {
                    let _ = self.send(
                        &old.request_id,
                        &old.rpc_id,
                        Err((INVALID_PARAMS, "superseded")),
                    );
                }
            }
        }
    }

    fn cancel(&self, matches: impl Fn(&Held) -> bool) {
        let mut state = self.state();
        let gone: Vec<String> = state
            .held
            .iter()
            .filter(|(_, held)| matches(held))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            state.held.remove(&id);
            state.cancelled.insert(id);
        }
    }

    fn send(
        &self,
        request_id: &str,
        rpc_id: &Value,
        outcome: Result<Value, (i64, &str)>,
    ) -> Result<(), Error> {
        let rpc = match outcome {
            Ok(result) => json!({"jsonrpc": "2.0", "id": rpc_id, "result": result}),
            Err((code, message)) => {
                json!({"jsonrpc": "2.0", "id": rpc_id, "error": {"code": code, "message": message}})
            }
        };
        self.write(&success(request_id, rpc))
    }

    fn refuse(&self, request_id: &str, error: &str) {
        let _ = self.write(&json!({
            "type": "control_response",
            "response": {"subtype": "error", "request_id": request_id, "error": error},
        }));
    }

    fn write(&self, line: &Value) -> Result<(), Error> {
        self.lines.send(line.to_string()).map_err(|_| Error::Closed)
    }

    /// Never held across an await.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn success(request_id: &str, mcp_response: Value) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {"mcp_response": mcp_response},
        },
    })
}

fn output_of(output: &str) -> Value {
    json!({"content": [{"type": "text", "text": output}], "isError": false})
}

fn listed(def: &ToolDef) -> Value {
    json!({
        "name": def.name,
        "description": def.description,
        "inputSchema": def.input_schema,
        "_meta": {"anthropic/alwaysLoad": true, "anthropic/maxResultSizeChars": 500000},
    })
}
