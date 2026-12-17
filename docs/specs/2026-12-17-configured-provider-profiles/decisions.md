# Unattended Decisions

Decisions taken without a review stop during the spec-loop run of this plan. Each one is in
bounds: it changes no agreed contract and weakens no acceptance criterion.

## Start: delivery is a stack of draft PRs, one per phase

- **Answer:** The work is delivered as six draft PRs, one per plan phase. Each is based on the
  branch below it, and the lowest is based on `feat/provider-cf-ai-gateway` (draft PR #101,
  which is left as it is). The run works on `feat/configured-provider-profiles`, the top branch.
- **Why:** The human asked for stacked draft PRs at Start. This replaces the delivery answer in
  `design.md`, Open Question 5 (one PR, #101 retitled).
- **Source:** Start authorization

## T3, T4: the file lists were incomplete

- **Answer:** `plan.json` now lists for T3 and T4 every file under `src/` that references
  `ProviderKind` (45 files). T4 also owns four files its changes reach: `src/agent/live_session.rs`
  (the overlay function leaves it), `src/provider.rs` and `src/config/tests.rs` (they declare
  modules T4 deletes), and `src/model_catalog/tests.rs`. T4 deletes
  `src/config/tests/cloudflare.rs` with the `[cloudflare]` config it tests. T1 owns
  `src/config.rs`, where the new `providers` module is declared.
- **Why:** The plan review found that T3 named 5 of the 45 files and T4 named 10. T4 deletes
  `ProviderKind` in one commit, so the crate would not compile within the listed files.
- **Source:** Start authorization

## T13: the live check on Cloudflare is not run

- **Answer:** The run skips T13. It stays open as a tracker issue for the human to run by hand,
  and the PR body says so.
- **Why:** T13 is manual and needs a real Cloudflare API token. No Cloudflare variable is set in
  the environment the run uses.
- **Source:** Start authorization
