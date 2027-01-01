# ADR-0027: Bind an ACP Session to its external conversation

## Status

Accepted. Amends [ADR-0021](0021-providers-are-configuration.md) and preserves
[ADR-0010](0010-stateless-provider-calls.md) for native calls.

## Decision

A Session chooses its runtime at startup. In a native Session Miso drives the
agent loop and projects the history for each Provider Call. In an ACP Session
the external agent runs its own loop and tools, owns its credentials and keeps
conversation state that Miso may never see. Miso sends each new prompt once.

Only the user's configuration can define an ACP executable and its literal
arguments. Main and Subagents select that profile by name. Miso can request
approval for its own actions and relay the agent's permission choices. Each
agent enforces its own execution policy.

## Consequences

The Session Log records the profile name and opaque conversation ID. The
executable and its arguments stay in user configuration. A restart can continue
work only when the agent reopens that conversation. Miso keeps the transcript
readable and reports an interruption when recovery is uncertain. Replaying a
prompt or a Delegated Result could repeat a completed operation. This costs
automatic recovery in cases where a native Session could rebuild its context
from the log, including a lost [Claude Process](0019-claude-process-as-a-cache.md).
