# Unattended Decisions

## T1: configuration edits also need to reject ACP Decision Models

- **Answer:** Extend T1 to change `crates/core/src/config/edit.rs`. Loading and saving a Decision Model now share the native provider check.
- **Why:** The planned reuse of `save` allowed an ACP Decision Model when the existing file failed to load. A regression test reproduced the write and now verifies the file stays intact. The save path checks the running Provider Table even when disk profiles differ.
- **Source:** `feat/acp-provider`, batch 1, T1 implementation.

## T2: keep the 0.2.0 protocol floor

- **Answer:** Keep the workspace, lockfile and protocol minimum at 0.2.0. Recheck released tags before publication.
- **Why:** Only v0.1.0 has shipped. ADR-0006 assigns these incompatibilities to the next release, already 0.2.0. Its floor comment records the new runtime data and CLI-managed credentials.
- **Source:** `feat/acp-provider`, batch 1, T2 version check.

## T2: enforce the binding at Session boundaries and carry negotiated capabilities to Clients

- **Answer:** Include the Session validation error and the exhaustive Session initializer in `types/tests/session_basics.rs`. Check an explicit stored root or child model against its ACP profile at snapshot load and after folding a batch. T4 and T7 must branch on the binding before replacing settings or saving a model.
- **Why:** A missing legacy model remains readable. A conflicting saved provider could open the wrong conversation. Adding a durable field also requires the test initializer to name it.
- **Source:** `feat/acp-provider`, batch 1, T2 validation and compiler error E0063.

## T2: publish capabilities on both root and child feeds

- **Answer:** Include the Protocol encoder and both exhaustive child announcement matches in the Client and UI Store. T9 must also update `crates/agent/session/src/live_session/attach.rs` and `crates/daemon/server/src/server/follow.rs` and test late child attachment.
- **Why:** Snapshots reconstruct live values through the encoder. Child feeds attached with `Some(0)` also need the negotiated capabilities after log catch-up.
- **Source:** `feat/acp-provider`, batch 1, T2 Feed inspection.
