# ADR-0001: Approved Unsandboxed Shell Execution

## Status

Accepted

## Context

Miso needs a model-facing shell tool, but has neither a sandbox nor a general permission system. Executing model-generated commands immediately would silently grant the model all authority of the Miso process.

## Decision

Every shell call requires explicit user approval. Approved commands execute unsandboxed with Miso's normal OS authority and complete inherited environment. Before approval, Miso canonicalizes the command and resolves the interpreter from a non-empty `$SHELL`, or `/bin/sh` when `$SHELL` is absent or empty. The approval surface shows that exact command and interpreter with the timeout and Workspace Root; it warns about unsandboxed execution once per MisoApp run.

Approval is persisted before execution. If the resolved interpreter cannot start, the call fails instead of retrying with a different interpreter. Restoring an in-flight call revokes its prior execution authority and records an interruption; execution requires a new Provider call and approval.

## Consequences

Miso has a clear user-controlled authority boundary without introducing a sandbox or policy language. Approval adds a durable Agent/UI lifecycle and does not prevent commands from accessing any credential already present in Miso's environment. Canonicalization and one-time interpreter resolution ensure the reviewed command/interpreter pair is the pair that executes.
