# MCP Menu

## Problem

- A Session's MCP servers are fixed when it starts. The UI shows only which are connecting or failed, not which are connected, where they came from or what tools they offer.
- This affects anyone using MCP servers: a dead server stays dead, and turning one off or undoing a declined `.mcp.json` means editing `miso.toml` and starting again.
- Today they read the startup status rows, edit `miso.toml` by hand and run `/restart`.

## Scope

**In scope:**

- An MCP tab in `/config`, and `/mcp` as a shortcut to it.
- Each server's source, status, error, target and tool names.
- Reconnect one server, disable or enable a `miso.toml` server, and answer the repo's `.mcp.json`, all live.

**Out of scope:**

- Adding or editing servers from the menu.
- OAuth, `tools/list_changed` and automatic reconnects.
- Disabling one `.mcp.json` server on its own.
- Picking up a server definition added or edited by hand in `miso.toml` without `/restart`.

## User Stories

### US-1: See servers (must)

As a Miso user, I want to list my MCP servers, so that I know what the model can use.

- Given `/mcp`, or `/config` and the MCP tab, then every server shows its name, its source (`miso.toml` or `.mcp.json`) and its status: connecting, connected with its tool count, failed with the reason, or disabled.
- Given an `.mcp.json` that could start in this root, then one entry for the file shows whether it is unanswered, approved or declined, and the servers it lists.
- Given a Blocked root (untrusted, or HOME or a parent of it), then there is no `.mcp.json` entry.
- Given no servers, then the tab says "No MCP servers" and points to the docs.
- Given `/mcp`, then the tab opens from the Client alone, so it works while servers connect and during a turn. The Model tab only lacks its signed-in hints.

### US-2: See one server (must)

As a Miso user, I want a server's details, so that I can tell what it runs and why it fails.

- Given Enter on a server, then its command or URL as written, the variables it reads, the names of its `env` or `headers` entries, its error and the names of the tools the model is offered are shown. A tool left out by `tools`, or refused for its name or schema, is not listed. Values of `env` and `headers` are never shown.
- Given Esc, then the list is shown again.

### US-3: Reconnect (must)

As a Miso user, I want to reconnect a server, so that I can recover it without losing the Session.

- Given Reconnect, then the server is closed and started again with the config the Session holds, and its tools are listed again.
- Given a running turn, then the row shows the change as pending and it happens when the turn ends. No call of the root is cut off.
- Given the server fails again, then it shows as failed with the new reason.
- Given a running Subagent that uses the server, then a call it has in flight ends and its later calls to it fail with `mcp_unavailable`.

### US-4: Disable and enable (must)

As a Miso user, I want to turn a `miso.toml` server off and on, so that I can control which tools the model has.

- Given Disable, then `enabled = false` is saved in the server's entry and the server stops. Given Enable, then the key is removed and the server starts. Both wait for a running turn to end.
- Given a disabled server, then it does not start with a Session, and the tab still lists it.
- Given an entry that is deleted or broken by hand, then the server stays as it was until `/restart`: a disabled one stays off and one that runs keeps running.
- Given a save that fails, then the error is shown and the server does not change.
- Given an `.mcp.json` server, then there is no Disable action.

### US-5: Answer the `.mcp.json` (must)

As a Miso user, I want to change my answer for a repo's servers, so that I do not have to edit `miso.toml`.

- Given an unanswered or declined file, then "Start servers" is offered, in the details of the file's row. Given an approved file, then "Don't start" is offered. For an unanswered file "Don't start" stays in the startup prompt. The servers start or stop between turns.
- Given the file changed after it was shown, then the answer covers only the version shown. None of the new version's servers start, and the tab shows the new version as unanswered. A Session reads the file again when its answer or the folder's trust changes, and then stops the servers of an old version it no longer approves.
- Given the folder is marked untrusted, then its repo servers stop between turns.
- Given an approval in the startup prompt, then the servers start in the same Session, with no `/clear`. The prompt stays open, showing "Saving…", until the published summary has the answer. If the save fails it says so, and Enter sends the answer again.

### US-6: Every Session and Client agrees (should)

- Given several Clients on one Session, then all show the same list.
- Given a saved change, then every open root Session of this Daemon applies it between its own turns: a disabled server in all of them, an `.mcp.json` answer in those on the same root. Reconnect affects only its own Session.
- Given a Subagent view, then the tab is read-only.

### US-7: Permissions do not change (must)

- MCP rules, Yolo Mode and Auto Approval apply to a server that was reconnected or enabled as before. Yolo Mode and Auto Approval never answer for the `.mcp.json`.
- The tools of a stopped server are gone from the model's list on its next turn.
- Given `/reload`, then the servers keep running, and their tools and the `[permissions] mcp` rules stay. It follows `enabled`, trust and the answers as saved. A new or edited definition, and a changed `[permissions] mcp`, need `/restart`.

## Constraints

- No menu action changes the tool list of a running turn. `/reload` keeps its present timing for the built-in tools.
- Files are limited to 1000 lines. `config.rs` (999), `agent/types/live.rs` (972) and `config_prompt.rs` (930) are close to it, as are the tests in `ui/store/agent/remote/tests.rs` (986) and `daemon/host/tests.rs` (999).
- The Protocol is a tolerant reader: fields added later have defaults. The release that ships this raises `MIN_SUPPORTED`. Here only its comment changes.
- No new dependency.

## Context

- `Root::spawn` (`src/daemon/host.rs`) calls `mcp::start` (`src/daemon/host/mcp.rs`), which connects every server, registers the tools and returns `Connections`. The spawned task holds them until the loop ends. The registry is then put in an `Arc`. Only `/reload` replaces it.
- `/reload` (`src/agent/agent_loop/reload.rs`) builds new tools and permissions, but without the MCP tools and the `[permissions] mcp` rules, so a Session loses both.
- The loop reads the registry on each Provider Call and each tool call through `LoopEnv`.
- A tool holds a `Weak<McpConnection>`, and a Subagent copies the registry when it starts. So a Subagent cannot keep a server alive.
- `adapt_tools` names the tools of all servers together, in definition order.
- `ConfigOwner` saves settings in the background and publishes `ConfigState` to every root. A failed save leaves `saved` as it was and sets `save_error`.
- `config::mcp_json::load` reads the file once, and takes its hash and parse from the same bytes. It returns a summary only when the user has to answer.
- `project_servers_answered` (`src/ui/realm/steps.rs`) submits `/clear` after an approval, because a running root cannot start servers.
- `server_lines` in `project_servers_prompt.rs` already draws a server without showing values.

| Concern | Existing solution | Decision | Current requirement |
| --- | --- | --- | --- |
| Menu | `/config` tabs | modify | US-1 |
| Opening on a tab | `UiAction::OpenConfig` | modify | US-1 |
| Server lines | `server_lines` | reuse, moved to `src/ui/views/` | US-2 |
| Server state | `McpState` | modify | US-1, US-2 |
| Saving an answer | `Setting::ProjectServers` | reuse | US-5 |
| Disabling | none | new setting | US-4 |
| Learning of a save | `ConfigState` published to every root | reuse | US-4, US-5, US-6 |
| Connecting | `mcp::start`, all servers at once | modify | US-3, US-4, US-5 |
| Changing tools | registry replaced only by `/reload` | modify | US-3, US-4, US-5 |
| MCP tools and rules after `/reload` | lost | fix | US-7 |
| Reconnect request | none | new action | US-3 |
| `/clear` after an approval | `project_servers_answered` | delete | US-5 |

## Architecture

### Agent: `src/agent/agent_loop/mcp_servers.rs` (new)

`McpServers` owns a root's servers: the built-in tools, the `miso.toml` config, what it needs to read the `.mcp.json` again, each server's connection or failure, the pending changes and the current `Arc<ToolRegistry>`. The per-server connect and the tool registration move here from `src/daemon/host/mcp.rs`.

Its interface is small:

- `reconnect(name)`: asks for one server to be closed and started again.
- `follow(&ConfigState)`: compares the published config with what runs, and asks for the difference. If this root's decision changed, it reads the `.mcp.json` again. A failed save changes nothing, because the published defaults did not change.
- `settle()`: called when no turn runs. Closes what must stop, starts connects in the background, takes in those that finished, rebuilds the registry and publishes `McpState`.
- `registry()`: the current list. Menu changes replace it only between turns.
- `reload(tools, permissions)`: takes the built-in tools and permissions of a `/reload` and adds the tools of the running connections. No server restarts, and pending changes stay pending. `/reload` also publishes a config, which `follow` reads.

The registry is rebuilt from the built-in tools and every connected server, in definition order, so names do not depend on which server answered first.

Connecting never blocks the loop. A prompt sent while a server connects starts without its tools, which arrive on the next turn. The start of a Session is unchanged: the loop still waits for the first connects.

The servers still end with the loop, because the loop owns `McpServers`.

### Config: `src/config/`

- A `miso.toml` server accepts `enabled`, a boolean. `SavedDefaults` gains the set of disabled names, which is the only place that says a server is off. The server stays in `McpConfig`, so the tab can list it.
- `Setting::McpServerEnabled(ServerName, bool)` is written by `edit.rs`.
- `.mcp.json` cannot set `enabled`: it is an unknown key, so that entry is reported and does not start, as today.
- A repo server whose name `miso.toml` uses still does not start, also when the `miso.toml` server is disabled.
- `ProjectServersSummary` gains the saved answer and is returned for every root that is not Blocked. The startup prompt opens only when there is no answer.

### UI

- `src/ui/realm/components/config_prompt/mcp.rs` (new): the tab's rows, the detail view and its actions. It reads `McpState` and `project_servers` from the Agent Store.
- `UiAction::OpenConfig` gains an optional tab, and `SlashCommandId::Mcp` opens the MCP tab.
- All text from a repo or a server goes through `one_line`, as in the startup prompt.
- The startup prompt says the servers start now, or when the running turn ends.
- `/mcp` has the default key `<leader>i`, because every command needs one, and is listed after `config`.
- On the tab, Enter is ignored for 300 ms, or 1 s where "Start servers" is offered, after the options change what they stand for, and after another prompt covered it. The startup prompt and the Directory Trust prompt get the same protection.
- A repo server that is off with no `miso.toml` entry has no action. A Disable that waits for the turn cannot be undone until it applied. The file's row reads "change pending" while its servers still have to start or stop.

### Seams

- Untrusted input is parsed where it is today: `config/mcp.rs`, `config/mcp_json.rs` and the Protocol codec.
- `McpServers` is tested through the loop's actions and published state, with the `sh` servers of the host tests.
- The tab is tested through `ConfigPrompt`, and the setting through the config tests.

### Modules that grow

| Module | Lines | Gains |
| --- | --- | --- |
| `agent_loop.rs` | 804 | About 40 lines of wiring. |
| `config_prompt.rs` | 930 | About 25 lines for the tab. The `parse_*` and model helpers move to `config_prompt/values.rs` first. |
| `agent/types/live.rs` | 972 | About 15 lines of fields and `Disabled`. Its wire tests move to their own file first. |
| `config/mcp.rs`, `settings.rs`, `edit.rs` | 503, 600, 260 | The key, the setting and its writer. |
| `host.rs`, `host/mcp.rs` | 460, 162 | Shrink: the loop takes over the connections. |

## API Design

```rust
Action::McpServer { name: ServerName, change: McpServerChange }
enum McpServerChange { Reconnect }

struct McpServerState {
    name: ServerName,
    status: McpStatus,                     // gains Disabled
    source: ServerSource,                  // MisoToml | McpJson
    summary: Option<ProjectServerSummary>, // target, variables, entry names
    tools: Vec<String>,                    // the server's own names
    pending: bool,                         // waits for the turn to end
}
```

- Only a root accepts the action, through the existing `child_action_allowed` check. An unknown or disabled name changes nothing.
- A failed connect is a status, not an error of the action.
- A failed save shows in the existing `save_error`.
- `mcp_unavailable` tells the user to reconnect the server in `/mcp` instead of starting a new Session.
- `/mcp`: "Show MCP servers".

## Data Model

```toml
[mcp.servers.docs]
url = "https://mcp.example.com/mcp"
enabled = false   # absent means enabled; any value but a boolean is a problem of this server
```

The `.mcp.json` answer stays in `[projects."<root>"] mcp_json`. There is no migration, and the Session Log does not change.

## Trade-offs

- **Swapping the whole list between turns**, not looking servers up on each call. The registry, the projection and the dispatch stay as they are, and no change can land mid-turn.
- **Live changes**, not `/restart`. Costs the move of the connections into the loop. Chosen by the user.
- **A tab in `/config`**, not a panel of its own. Costs splitting a nearly full file, but there is one menu. Chosen by the user.
- **Following the published config**, not the setting that was sent. Failed saves and other Sessions need no code of their own, but a server disabled in one Session stops in all.
- **Subagents lose a server that is reconnected or disabled**, rather than keeping old connections open for them.

**Known limitations:**

- Changing the tool list can invalidate the provider's prompt cache, which makes the next call slower and dearer.
- Variables come from the environment the Session started with, so a new `export` needs a new Session.
- A command, its arguments and a URL are published and shown as written, so a secret written there is visible. Keep secrets in `env`, `headers` or a `${VAR}`. Values of `env` and `headers` are never published.
- Disabled servers are kept by name. A disabled `miso.toml` entry that shares its name with a running `.mcp.json` server, deleted later, leaves the repo's server off until `/restart`.

**Docs to update:** ADR-0022 (a dead server stays dead, the `.mcp.json` answer applies to the next Session, `Root::spawn` starts the servers), `docs/usage.md`, `README.md`, `src/agent/CONTEXT.md`, `src/ui/CONTEXT.md`, the `miso-development` skill and `docs/ui-architecture.md`.

## Open Questions

None.
