# Unattended Decisions

Choices made by the unattended run where the plan, the design and the code disagreed. `design.md` and `plan.json` are unchanged; where an entry differs from them, the entry applies.

## T5, T10: servers are kept in name order, not file order

- **Answer:** The "definition order" of the design and T10 is alphabetical by server name. T10 registers tools in `McpConfig.servers` order and must test that two servers whose cleaned tool names clash get the same names whichever answers first.
- **Why:** `toml` sorts table keys. Its `preserve_order` feature applies to the whole process and changes which bad keybinding is reported (`src/keymap/parse.rs`). Any fixed order meets the design's reason: names must not depend on which server answers first. The cost is that a user cannot choose which of two clashing tools gets the hash suffix.
- **Source:** Loop batch 1

## T3, T10: the Host test for `[permissions] mcp` moves to T10

- **Answer:** T10 gains a required case in `src/daemon/host/mcp_tests.rs`: a `[permissions] mcp` rule lets a started root's call run without a prompt, and the same call with no rule waits for approval. The test must be seen to fail with the `with_config_mcp` call removed.
- **Why:** Nothing can make an MCP call in a started root before T10. A test now could only read a private field, which the testing rules forbid.
- **Source:** Loop batch 1

## T3, T5, T14: the new config keys are documented in T14

- **Answer:** T14 documents `[permissions] mcp` and every `[mcp.servers.<name>]` key in `docs/usage.md`, with `${VAR}`, `${VAR:-default}`, the refusal of a nested `${` in a default, and that changes apply after `/restart`. T14 also updates `.agent/skills/miso-development/references/session-store-and-config.md`, which its file list omits.
- **Why:** The rule asks for a usage line per key, not in the same commit. The plan gives `docs/usage.md` to T14, in the same PR, and the keys do nothing before T10.
- **Source:** Loop batch 1
