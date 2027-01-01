# Plan Mode follow-ups

Five issues left from [Plan Mode](../2026-12-30-plan-mode/design.md). One blocks the next release. The user approved the scope and the two choices marked below on 2027-01-01.

## Goal

The next release refuses peers that cannot read its messages, editors show how a prompt really ended, and two smaller faults from the same work are gone.

## Changes

### Refuse v0.1.0 peers (`miso-e82n`, `miso-f39`)

`MIN_SUPPORTED` and the committed workspace version both become 0.2.0 (the user's choice). A build whose own version is below its minimum refuses its own Daemon, so the committed version rises whenever the minimum does. CI still stamps the release version. A user with a v0.1.0 Daemon running is told it is too old and restarts it.

### An editor prompt's ending after a Daemon restart (`miso-d7zx`)

A prompt waiting for a Delegated Result that went back to Pending, and that nothing will deliver:

| State of the loaded root | Ending |
| --- | --- |
| Sending the result failed | Fails with the loop's own error |
| The user had stopped the work | Cancelled |
| No usable Mode | Fails with the reason (the user's choice) |

A prompt whose work was answered still ends as finished.

### A plan decision is not a Cancel (`miso-7jya`)

Approve or Revise in a terminal, with an editor's prompt queued, is steering: the prompt stays open. Dismiss and a Cancel still end it as cancelled.

### Starting Claude and Shell Calls (`miso-z0ct`)

On macOS a child forked while another thread makes a pipe can hold that pipe open, so a finished Shell Call looks failed. Starting Claude takes the same lock as shell and MCP starts. The lock moves to `miso-core`; `claude-agent` receives it as an argument and still knows nothing about Miso.

### Halfwidth katakana sound marks (`miso-cfba`)

The Views measure text from a person or a file with the same width function as `miso-ui-components`, which counts each mark as the cell it is drawn in.

## Out of scope

Publishing the release, and any other release note in the tracker.
