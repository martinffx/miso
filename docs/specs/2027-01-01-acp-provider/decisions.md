# Unattended Decisions

## T1: configuration edits also need to reject ACP Decision Models

- **Answer:** Extend T1 to change `crates/core/src/config/edit.rs`. Loading and saving a Decision Model now share the native provider check.
- **Why:** The planned reuse of `save` allowed an ACP Decision Model when the existing file failed to load. A regression test reproduced the write and now verifies the file stays intact. The save path checks the running Provider Table even when disk profiles differ.
- **Source:** `feat/acp-provider`, batch 1, T1 implementation.
