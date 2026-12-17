# Spike: the protocol on a real login

Run on 2026-12-16 with Claude Code 2.1.350 on macOS, on a Max plan, mostly with `haiku`. A throwaway stdlib Python client spoke stream-json to `claude` in its own session, with no terminal, from `/` or a temporary folder. Variables that a surrounding Claude Code adds were removed first.

Checks marked *(fake API)* ran the real `claude` against a local server with a dummy key, to read the exact request it sends. They used no plan allowance.

Sources read: `anthropics/claude-agent-sdk-python` at `9f55f0132cee99f05726ff4570232b8af238ee21`, `anomalyco/opencode` at `a73cac421fd88650f8ac60e92d20b480de6aa80d` (both MIT), and Claude Code's public changelog and docs.

## Gate

| # | Check | Result | Evidence |
|---|---|---|---|
| 1 | A tool call waits 15 minutes, then completes | **Pass** | Held for 960 s in two processes, with and without `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS=0`. Both then returned the marker in the same reply |
| 2 | The plan login is used in both prompt modes | **Pass** | Both: `account.subscriptionType` is `Claude Max`, `apiKeySource` is `none` |
| 3 | A replay carries an old tool result | **Pass** | A fresh process returned `VERMILION-OTTER-5518`, present only in a replayed tool result |
| 4 | Text sent while tools wait is answered in the same reply | **Pass** | One `result` covered both markers and the new request, and its `user_message_uuids` lists both messages |
| 5 | `claude` exits when its parent is killed | **Pass** | Parent killed with SIGKILL while a call waited, three times: gone after 5.6, 5.3 and 5.4 s |

## Contradictions with design.md

1. **Git cannot be switched off in a repository.** With `CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS=1`, `claude` still runs a few git reads (up to six were seen later) when its directory is in a repository. Only a directory outside any repository gave none. See [Git](#git).
2. **Removing three variables is not enough.** Also remove `CLAUDE_CODE_EFFORT_LEVEL`, which overrides `--effort`, and `CLAUDE_AGENT_SDK_MCP_NO_PREFIX`, which drops the `mcp__miso__` prefix *(both fake API)*. Set `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS=0`, because `CLAUDE_AUTO_BACKGROUND_TASKS=1` otherwise ends the wait at 120 s.
3. **`claude_code_prompt = false` does not send only Miso's prompt.** Claude Code still adds a one-line identity ("You are a Claude agent, built on Anthropic's Claude Agent SDK."), an environment block (directory, platform, model, date) and, on a plan login, the account's email address.
4. **"Exactly as written" needs a flag, and has one exception.** Each user message needs `"client_composed": true`. Text sent while tools wait is kept unchanged, but Claude Code wraps it in a note saying the user sent it mid-turn.
5. **"Without a timeout" is about 28 hours.** That is Claude Code's documented default when `MCP_TOOL_TIMEOUT` is unset. It was not tested.
6. **`apiKeySource: "none"` does not prove a login.** A logged-out `claude` reports it too. Use the account in the `initialize` reply.

The design does not mention these, and T3, T4 and T7 depend on them:

- A `tools/call` can arrive **before** the model's message ends, while a second tool call is still streaming. End the Provider Call at `message_stop`, not at the first `tools/call`.
- The MCP `initialize` request arrives **before** the reply to Miso's own `initialize`. Serve MCP during the handshake.
- API failures arrive as `subtype: "success"` with `is_error: true`.

## Recorded

### Tool calls

- Two calls in one reply each got their own result, matched by `params._meta["claudecode/toolUseId"]`, which equals the `tool_use` block's `id`.
- Calls run one at a time. The second `tools/call` came only after the first was answered, even after a 3 s wait.
- Order seen: `tools/call` for the first at 1.588 s, `message_stop` at 1.676 s.
- While a call waits, a `tool_progress` heartbeat arrives every 30 s.
- With `MCP_TOOL_TIMEOUT=5000` the call failed after 5 s, and Claude called the tool again. Removing the variable is necessary.
- Text may be queued before the first answer or between two answers. Both reached the same next request *(fake API)*.

### User text

With `client_composed`, all of these arrived unchanged *(fake API)*: `/compact hi`, `@/etc/hosts`, `/nosuch x`, `!ls`, `#memo`, and text with leading spaces and blank lines. Without it, `/compact hi` made no model request and `@/etc/hosts` attached the file's contents.

### Reasoning

`--thinking=adaptive --thinking-display=summarized` gave 426 characters of thinking. Without the display flag, the thinking block is there but its text is empty.

### Large tool results

- Over 50,000 characters, a result is saved to a file and Claude sees a 2 KB preview, unless the tool sets `_meta["anthropic/maxResultSizeChars"]`. 51,200 characters without it was cut *(fake API)*.
- With it set to 500000 (the documented maximum), 112 KB reached the request whole *(fake API)*. `MAX_MCP_OUTPUT_TOKENS` is not needed.
- On the real login Claude repeated markers from the start, middle and end of a 46 KB result. A result over 50,000 characters was checked only on the fake API.
- Tool descriptions are cut at 4,096 characters (documented).

### Start-up time

25 real runs, in seconds from spawn. All are far below the 30 s review limit.

| | Min | Median | Max |
|---|---|---|---|
| `initialize` reply | 0.16 | 0.18 | 0.64 |
| `init` message | 0.16 | 0.21 | 0.66 |
| First stream event | 0.89 | 1.20 | 1.49 |
| First text, thinking or tool delta | 0.89 | 1.31 | 3.31 |

These had short prompts. A long replay will take longer.

### Isolation

Planted in the working folder: `CLAUDE.md`, `AGENTS.md`, a skill, a `SessionStart` hook and an `.mcp.json` server. Planted in a temporary `CLAUDE_CONFIG_DIR` *(fake API)*: `CLAUDE.md`, a skill, a hook and settings.

- With the recipe: nothing planted reached the model or ran, the only tool was `mcp__miso__lookup`, the only MCP server was `miso`, there was no memory folder, auto-compaction was reported off, and no transcript was saved.
- Without the isolation flags, as a control: the instructions loaded, both hooks and the planted server ran, and a transcript was saved.
- `init` still lists Claude Code's bundled skills, commands and agents. The model was told about none of them.
- claude.ai connectors: none appeared, with `--strict-mcp-config`. Whether this account has any is unknown.
- Managed (administrator) settings still apply. They cannot be switched off.

### Git

Found with a logging `git` first on `PATH`.

| Launch | Git commands in the folder |
|---|---|
| In a repository, either prompt | Up to 7: `ls-files`, `log`, `config`, `rev-parse`, `status`, `remote get-url origin`, `remote` |
| The same with `CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS=1` | `ls-files` and `remote get-url origin`; with no `origin`, also `config --get remote.origin.url`, `remote` and more `remote get-url`. Up to 6 in all |
| From `/` or an empty folder outside any repository | 0 |

- `--safe-mode`, `--restricted` and `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` did not bring it to zero. `claude` removes `GIT_DIR` for some of its calls, so that does not work either.
- The setting `includeGitInstructions: false` has the same effect as the variable.
- The remaining commands turn off git hooks, `core.fsmonitor` and lazy fetch themselves. A follow-up on the fake API (2.1.340 and 2.1.350) planted hooks, fsmonitor, filters, textconv, external diff, `sshCommand`, pagers, aliases, a credential helper and includes in a repository: nothing ran.
- **For an untrusted folder**, still start `claude` in the Workspace Root. An empty folder elsewhere would avoid git, but Claude Code's environment block would then name the wrong directory. See `decisions.md`.

### Version

- **Require 2.1.340**, the oldest version on which the git reads were seen to be harmless. The protocol alone needs 2.1.248: it is the first version that honours `client_composed` (the SDK's `VERBATIM_PROMPTS_MINIMUM_CLAUDE_CODE_VERSION`); older ones ignore it without an error, so `/compact` in user text would run. opencode requires the same version.
- It also covers `CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS` (2.1.212), `anthropic/maxResultSizeChars` (2.1.91) and the fix that lets the git variable remove the status text (2.1.78).
- Only 2.1.350 was run here. opencode's recordings are from 2.1.301 and 2.1.302.
- Read it from `claude_code_version` in the `initialize` reply. `claude -v` prints `2.1.350 (Claude Code)`.

### Login

Tested with an empty `CLAUDE_CONFIG_DIR`, and separately an empty `HOME`, for one child process. Both looked logged out, so `claude` did not fall back to the normal login in the Keychain.

| `account` in the `initialize` reply | Meaning |
|---|---|
| `{email, organization, subscriptionType, apiProvider}`, no `tokenSource` | Plan login |
| `{tokenSource: "none", apiProvider: "firstParty"}` | Logged out |
| `{tokenSource: "none", apiKeySource: "ANTHROPIC_API_KEY", ...}` | API key in the environment |

So: logged out when `tokenSource` is `"none"` and `apiKeySource` is absent. This is known before any message is sent. A message sent anyway gets an error result, "Not logged in · Please run /login". Never log the account: it holds the email address.

### Models and effort

`--model=` accepted `opus`, `sonnet`, `haiku` and `fable` in one real call each, served as `claude-opus-5-5`, `claude-sonnet-5-5`, `claude-haiku-5-5` and `claude-fable-5-2`. `--effort=low|medium|high` reached the request as `output_config.effort` for all four *(fake API)*.

## Wire shapes

One JSON object per line. Shortened; ids are made up.

```jsonc
// claude -> miso: MCP traffic. Reply to each with the same request_id.
{"type":"control_request","request_id":"R1","request":{"subtype":"mcp_message","server_name":"miso","message":{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"claude-code","version":"2.1.350"}}}}}
{"type":"control_request","request_id":"R4","request":{"subtype":"mcp_message","server_name":"miso","message":{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"lookup","arguments":{"key":"a"},"_meta":{"claudecode/toolUseId":"toolu_1","progressToken":2}}}}}
// miso -> claude
{"type":"control_response","response":{"subtype":"success","request_id":"R4","response":{"mcp_response":{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"..."}],"isError":false}}}}}
// reply to a notification such as notifications/initialized
{"type":"control_response","response":{"subtype":"success","request_id":"R2","response":{"mcp_response":{"jsonrpc":"2.0","result":{}}}}}
// reply to an unknown control request
{"type":"control_response","response":{"subtype":"error","request_id":"R9","error":"unsupported"}}

// claude -> miso: reply to miso's initialize
{"type":"control_response","response":{"subtype":"success","request_id":"init-1","response":{"account":{"email":"...","organization":"...","subscriptionType":"Claude Max","apiProvider":"firstParty"},"claude_code_version":"2.1.350","models":[],"commands":[],"pid":1234}}}

// once per turn, only after a user message
{"type":"system","subtype":"init","cwd":"/","session_id":"...","tools":["mcp__miso__lookup"],"mcp_servers":[{"name":"miso","status":"connected","source":"sdk"}],"model":"claude-haiku-5-5","permissionMode":"dontAsk","apiKeySource":"none","claude_code_version":"2.1.350"}

// stream_event wraps an API stream event; parent_tool_use_id is null for the main conversation
{"type":"stream_event","parent_tool_use_id":null,"session_id":"...","event":{"type":"message_start","message":{"id":"msg_1","usage":{"input_tokens":2,"cache_creation_input_tokens":2352,"cache_read_input_tokens":1054,"output_tokens":24}}}}
// other values of "event"
{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_1","name":"mcp__miso__lookup","input":{}}}   // or "thinking", "text"
{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"key\""}}   // or text_delta, thinking_delta, signature_delta
{"type":"content_block_stop","index":0}
{"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"input_tokens":2,"cache_creation_input_tokens":2352,"cache_read_input_tokens":1054,"output_tokens":105}}
{"type":"message_stop"}

// one per finished content block, repeating streamed content
{"type":"assistant","parent_tool_use_id":null,"message":{"id":"msg_1","role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"mcp__miso__lookup","input":{"key":"a"}}]}}
// an API failure adds "error", with "model":"<synthetic>"
{"type":"assistant","error":"model_not_found","message":{"model":"<synthetic>","content":[{"type":"text","text":"There's an issue with the selected model ..."}]}}

{"type":"result","subtype":"success","is_error":false,"num_turns":3,"stop_reason":"end_turn","terminal_reason":"completed","result":"...","usage":{},"user_message_uuids":["U1"]}
{"type":"result","subtype":"success","is_error":true,"api_error_status":404,"terminal_reason":"api_error","stop_reason":"stop_sequence","result":"There's an issue with the selected model ..."}

{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"seven_day","utilization":0.5,"resetsAt":1800000000}}
```

- `result.usage` adds up every model call in the turn. For one Provider Call, use that message's `message_delta` usage.
- `error` values seen: `model_not_found`, `authentication_failed`, `rate_limit`, `unknown`. A refused limit was seen only as a fake 429, never as a real plan limit.
- Also seen, and safe to skip: `command_lifecycle`, `tool_progress`, `user` (tool results echoed back), and `system` with `status`, `thinking_tokens` or `api_retry`.

## Launch recipe

**Arguments**, the same for both prompt modes. None holds prompt text.

```text
claude
  --output-format stream-json --verbose --input-format stream-json
  --include-partial-messages --no-session-persistence
  --setting-sources= --strict-mcp-config
  --tools= --allowedTools=mcp__miso__* --permission-mode=dontAsk
  --settings {"disableAllHooks":true}
  --model=<opus|sonnet|haiku|fable> --effort=<low|medium|high>
  --thinking=adaptive --thinking-display=summarized
```

`--setting-sources=` and `--tools=` really are empty. `-p` is not needed when stdout is a pipe. No `--mcp-config`: the server is named in `initialize`.

**Environment**: the Session's Client Environment, then:

```text
remove  CLAUDECODE  CLAUDE_CODE_SIMPLE  MCP_TOOL_TIMEOUT
remove  CLAUDE_CODE_EFFORT_LEVEL  CLAUDE_AGENT_SDK_MCP_NO_PREFIX
set     CLAUDE_CODE_DISABLE_CLAUDE_MDS=1
set     CLAUDE_CODE_DISABLE_AUTO_MEMORY=1
set     CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS=1
set     DISABLE_AUTO_COMPACT=1
set     CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS=0
set     CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1
set     CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK=1
```

`CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK=1` *(fake API, 2.1.340 and 2.1.351)*: after an `error` event mid-stream or a stall, Claude Code otherwise asks again without streaming and the reply comes only as an `assistant` message; with it the turn ends in an error `result`.

`CLAUDE_CODE_ENTRYPOINT` is left alone. When it is unset, Claude Code labels itself `sdk-cli`.

**Directory**: the Workspace Root, trusted or not.

**First line on stdin**, with one of the two prompt fields:

```json
{"type":"control_request","request_id":"init-1","request":{"subtype":"initialize","skills":[],"sdkMcpServers":["miso"],"appendSystemPrompt":"<Miso's prompt>"}}
{"type":"control_request","request_id":"init-1","request":{"subtype":"initialize","skills":[],"sdkMcpServers":["miso"],"systemPrompt":["<Miso's prompt>"]}}
```

`appendSystemPrompt` keeps Claude Code's prompt (`claude_code_prompt = true`). `systemPrompt` is a list and replaces it (`false`).

**Each tool** in the `tools/list` reply:

```json
{"name":"lookup","description":"...","inputSchema":{"type":"object"},"_meta":{"anthropic/alwaysLoad":true,"anthropic/maxResultSizeChars":500000}}
```

**Each user message**:

```json
{"type":"user","uuid":"<new uuid>","message":{"role":"user","content":[{"type":"text","text":"..."}]},"parent_tool_use_id":null,"client_composed":true}
```

**To stop**: close stdin. When idle, `claude` exits in under a second. After a turn that ended in an error it exits with code 1.

The gate 1 and most isolation runs also set `ENABLE_CLAUDEAI_MCP_SERVERS=false`, `ENABLE_TOOL_SEARCH=false` and `MAX_MCP_OUTPUT_TOKENS=200000`. The exact recipe above was then run once per prompt mode on the real login, with one tool call each.
