# ADR-0001: Approved Unsandboxed Shell Execution

## Status

Accepted

## Context

Miso needs a model-facing shell tool, but has neither a sandbox nor a general permission system. Executing model-generated commands immediately would silently grant the model all authority of the Miso process.

## Decision

Every shell call requires explicit user approval. Approved commands execute unsandboxed with Miso's normal OS authority and complete inherited environment. The approval surface shows the complete command, timeout, Workspace Root, and resolved shell; it warns about unsandboxed execution once per MisoApp run.

## Consequences

Miso has a clear user-controlled authority boundary without introducing a sandbox or policy language. Approval adds a durable Agent/UI lifecycle and does not prevent commands from accessing any credential already present in Miso's environment.
