# Usage and Context

## Problem and scope

The Status Bar shows what a Session has spent and how full its context window is. A user deciding whether to switch models or start fresh needs to see which models cost the most and which parts of the prompt take up space. A flat list of hundreds of tools makes it hard to spot one expensive server.

Two slash commands open one fullscreen panel. **Usage** covers the current Session and its Subagents. **Context** inspects one Session's latest Provider Call with reported usage. All details expand inline. Provider quotas, cross-session analytics, historical breakdowns, compaction actions and saved display preferences are outside this release.

## User stories and acceptance criteria

All five stories are **must**.

1. **Check spending.** I can open `/usage` and see the Session cost, input, output, cached input and cache percentage above the same figures by model. Running and settled Subagents each contribute once. I can tell when prices are missing.
2. **Check capacity.** I can open `/context` and see the model, used tokens, limit, percentage and free space. A coloured 10×10 grid and matching legend show where the tokens went. Counts remain readable when the limit or breakdown is unavailable.
3. **Find a contributor.** I can expand MCP tools by server and Skills by scope and repository, then inspect individual items. Each group shows its count and estimated tokens even when folded. Built-in tools, Agent Definitions, instruction files and messages expand independently.
4. **Inspect an agent.** The folded selector above the grid starts on main. I can choose a running or completed Subagent while its Session is available. The grid, legend and details follow that selection. The underlying conversation and draft stay in place.
5. **Navigate while work continues.** I can scroll either tab, expand rows with Enter or a click, switch tabs with Tab or a click, and close with Esc. The panel updates as usage arrives and honours Miso's theme and keybindings.

## Fullscreen layout

Keep the tabs and shortcut hints fixed. Everything between them scrolls together. Each tab retains its scroll position during the visit. Context retains its selection and expanded rows across tab switches. A fresh opening starts with every group folded.

```text
  [ Usage ]    Context
  ──────────────────────────────────────────────────────────
  Session                                     Cost    $6.20
  Input  100k     Output  12k     Cached  60k     Cache  60%

  Usage by model
  Model          Input   Output   Cached   Cache       Cost
  opus             80k      10k      48k     60%      $5.40
  sonnet           20k       2k      12k     60%      $0.80

  ──────────────────────────────────────────────────────────
  Tab switch    ↑↓ scroll    Esc close
```

The example below shows the same Session with MCP tools and Skills expanded. Each letter stands for a coloured block and each dot for a dim outline. The legend pairs the same colours with text labels. Use theme colours for the corresponding detail rows.

```text
    Usage    [ Context ]
  ──────────────────────────────────────────────────────────
  ▸ main · opus                          70k / 200k · 35%

  SSBBBBMMMA     S  System prompt                       ~4k
  IKKHHHHHHH     B  Built-in tools                      ~8k
  HHHHHHHHHH     M  MCP tools                           ~6k
  HHHHH·····     A  Agent definitions                   ~2k
  ··········     I  Instruction files                   ~2k
  ··········     K  Skills                              ~4k
  ··········     H  Messages                           ~44k
  ··········     ·  Free space                         130k
  ··········
  ··········

  ▸ Built-in tools                        12 tools      ~8k
  ▾ MCP tools                             22 tools      ~6k
    ├─ ▸ Grafana                          20 tools      ~5k
    └─ ▾ Context7                          2 tools      ~1k
         ├─ resolve-library-id                         ~400
         └─ query-docs                                 ~600
  ▸ Agent definitions                      4 agents     ~2k
  ▸ Instruction files                      2 files      ~2k
  ▾ Skills                                28 skills     ~4k
    ├─ ▸ Project · miso                    1 skill     ~200
    └─ ▾ User                             27 skills   ~3.8k
         ├─ ▸ example/atelier             18 skills   ~2.6k
         └─ ▸ Local                        9 skills   ~1.2k
  ▸ Messages                              86 messages  ~44k
  ──────────────────────────────────────────────────────────
  Tab switch    ↑↓ navigate    Enter expand/fold    Esc close
```

Up and Down scroll Usage and move through visible Context rows, scrolling to keep focus in view. The wheel scrolls either tab. Clicking or pressing Enter on a session selects it and folds the selector. If the selected child disappears, return to main. On narrow terminals stack the legend below the grid and wrap model rows. Keep counts visible when names wrap. Resize and live updates preserve focus by item identity where possible.

## Research

Paths below are relative to `crates/`. The [Token Usage and Cost design](../2026-12-10-token-usage/design.md) defines the totals and Context Fill used here.

| Concern | Existing solution | Decision | Current requirement |
|---|---|---|---|
| Session totals | `ui/views/src/status_bar.rs:37` includes running Subagents. `core/src/types/usage.rs:84` absorbs settled usage | reuse | Count each assignment once |
| Model rows | `core/src/types/usage.rs:96` computes unattributed usage. `core/src/provider/types.rs:58` includes cached tokens in input | reuse | Reconcile every row with the summary |
| Context Fill | `agent/loop/src/agent_loop/provider_call.rs:446` chooses the limit and used count | reuse | Match the Status Bar |
| Prompt contents | `agent/loop/src/agent_loop.rs:733` builds the eligible projection. `core/src/projection.rs:145` assembles the prompt | modify | Capture each Session's actual projected items |
| Token estimates | `core/src/types/usage.rs:179` estimates streamed output at four bytes per token | new | Estimate category and item sizes from the projection |
| Embedded listings | `agent/tools/src/tool/skill.rs:29` and `agent/loop/src/tools/subagent.rs:33` render the advertised entries | modify | Separate listing costs from their parent tools |
| MCP | `core/src/types/live.rs:67` lists servers and tools | reuse | Group offered tools by originating server |
| Skill sources | `core/src/skills.rs:72` discovers personal and project directories | modify | Group visible Skills by scope and known source |
| Session updates | `core/src/types/live.rs:16` carries transient changes. `daemon/client/src/protocol/encode.rs:47` builds snapshots | modify | Restore main and child details on reconnect |
| Session selection | `ui/store/src/agent/remote/children.rs:1` keeps settled and running children on the root | reuse | Inspect each agent independently |
| Commands and focus | `core/src/command/registry.rs:7` lists commands. `ui/views/src/submit.rs:39` routes local commands. `ui/store/src/screen.rs:175` assigns keys | modify | Open either tab directly and return to the Composer |
| Panel | `ui/views/src/picker/modal.rs:27` owns picker state. `ui/views/src/config_prompt/mcp.rs:96` owns MCP tab details | new | Scroll a summary and foldable rows together in one fullscreen View |

## Architecture

The Agent measures the prompt once per call. The Session publishes a **Context Breakdown**, the estimated contributions to its latest reported Context Fill. The UI reads it through the Agent Store. Each session has its own window, even when Usage combines their costs.

| Existing module | What it gains |
|---|---|
| Project discovery | Optional skill source labels, resolved at discovery or reload |
| Tool registry and prompt construction | Item names, source labels and byte counts alongside the rendered definitions |
| Agent loop and Provider Call | A hook after projection and a pending estimate owned by the call |
| Core live state | One optional shared breakdown per Session and a live change to replace or clear it |
| Daemon protocol and replica | Live updates and optional root and child snapshot fields |
| UI command catalog, Store and runtime | Two local commands, panel visibility and initial tab, fullscreen drawing and input routing |

Keep estimation in a separate Agent module. Borrow the projected prompt before streaming, after mode, delegation, tool eligibility and history limits apply. Keep only the resulting labels and numbers. Count the system prompt, instruction files, tools and projected messages once each. Include tool calls and results in Messages. Count the advertised Skill and Agent Definition entries separately and subtract their bytes from their enclosing tool descriptions. Loaded skill bodies in conversation history count as messages. Divide each item's UTF-8 byte count by four and round up to the next whole token. Sum items for group totals.

Capture MCP ownership from the registry for the tools offered on this call. During skill discovery, keep each winning Skill's scope. Read optional user installer metadata from `~/.agents/.skill-lock.json` once during discovery. Accept a display-safe GitHub owner/repository label for a matching user skill. Missing, malformed or unsupported metadata falls back to Local. Use the project directory for project Skills. Send only safe display labels across the protocol. Keep prompt bodies, tool arguments, credentials and source URLs private.

One fullscreen View owns the active tab, per-tab scroll offsets, focused row, selected Session ID and open groups. It selects published data and draws the summary, grid, legend and visible rows through pure UI Components. Keep menu selection local to the View. Rebuild derived rows when their inputs change. Use existing theme and keybinding settings.

## Data contracts

**Usage** reads the root's `usage_with_running_subagents()`. Render `by_model` in first-use order and append an Unknown model row for `unattributed()` when present. Compute cache share as cached divided by input, including cached input once. Show a dash for zero input. Follow the Status Bar's cost conventions for partial and unknown prices. Show an empty state before any usage arrives.

**Context** reads the selected Session's own `last_call`. Pair the requested model ID and pending estimates with usage from the same Provider Call. Publish the new live breakdown alongside that usage. A model change or reload takes effect on the next reported call. A call ending without usage discards its pending estimate. If a new usage record arrives without matching details, clear the preceding breakdown. Absorbing child usage preserves the root's Context Fill and breakdown.

Use the existing input limit when known, otherwise the context window and input plus output. Include output in Messages only when it contributes to Context Fill. If estimates fall short of reported use, assign the remainder to Other. If they exceed it, scale leaves proportionally to fit, distributing rounding remainders by largest fraction. Derive all parents from those leaves. Mark estimates with `~`. Allocate the 100 cells to match the Status Bar percentage, then apportion filled cells by category. Small categories remain visible in the legend. Clamp free space at zero. For an unknown or zero limit, show used tokens and available estimates, with the capacity marked unknown and the percentage grid omitted.

**Live updates** carry the model, matching Context Fill and grouped item labels and estimates for the affected Session. Both `Snapshot` and `ChildSnapshot` carry the latest optional breakdown as a separate field so older clients can decode their existing live lists. Treat absent fields as unavailable. Apply the same compatibility rules as MCP for live updates. Following a running daemon restores available details for main and its children, including settled children still held by the root.

The Session Log retains its existing totals. Persisting a breakdown per call would repeat hundreds of tool names and counts. Keeping one in memory means a daemon restart loses that detail. Show any known fill and “Detailed breakdown available after the next model call.” Before the first usage report, show “Waiting for model usage.” Provider-specific additions and tokenization can shift estimated shares. Other covers any positive difference.

## Verification

| Interface | Acceptance test |
|---|---|
| Discovery and prompt projection | Exercise user and project precedence, absent or malformed installer metadata, hidden Skills, child tool restrictions, duplicate tool names on different servers and instruction files. Check the request contents and counts for double counting. |
| Agent with a fake Provider | Check the published Session after usage, cancellation, failure, a model switch and a reload. Verify each call's model, window and breakdown stay paired. Exercise both limit rules, missing limits, Other and proportional rounding. |
| Session and daemon feed | Compare live updates with a late follower's root and child snapshots. Check a settled child, old snapshots, a restart and log replay. Confirm detail stays in memory and child settlement counts usage once. |
| Terminal input and rendered frames | Open both commands, switch tabs, scroll and click through a 300-tool tree. Check colours, counts, session switching, live updates, narrow resizing, preserved scroll positions, Esc and draft restoration. Verify cached input, missing prices and unattributed rows. |
