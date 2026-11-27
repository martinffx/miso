# ADR-0002: Private Session Store Permissions

## Status

Accepted

## Context

Shell commands and output are durable Session content and can contain sensitive paths, environment values, or command output. The Session Store previously used normal filesystem permissions.

## Decision

On Unix, Session Store directories are created and repaired as `0700`; Session Record files are created and repaired as `0600`. Normal permission repair rejects an observed symlink instead of following it and does not rewrite a mode that is already compliant. Hardening against a same-user final-path swap after inspection is out of scope.

Session Logs (`<id>.jsonl`, [ADR-0011](0011-session-as-persistent-shared-state.md)) replaced Session Record files and follow the same `0600`/`0700` rule.

## Consequences

The store is no longer governed only by the user's umask. Existing records are protected when next accessed, while compliant paths avoid unnecessary metadata changes. Platform-specific equivalents outside Unix remain a future decision.
