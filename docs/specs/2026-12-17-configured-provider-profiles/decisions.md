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

## T12: the decision record's planned number is taken on main

- **Answer:** T12 creates `docs/adr/0021-providers-are-configuration.md`, not 0019. T12 also
  edits `AGENTS.md` (the ADR list in the Documentation Map) and
  `.agent/skills/miso-development/references/layers-and-adrs.md` (the skill's ADR index), which
  are the two places every ADR is registered.
- **Why:** `origin/main` holds `docs/adr/0019-claude-process-as-a-cache.md`, and this branch is
  not rebased onto main during the run. The commit that added ADR-0018 (`bd60b10`) changed those
  same two files. No other file enumerates ADRs.
- **Source:** Loop batch 1

## T1: owned labels reach files T1 did not list

- **Answer:** T1 also owns `src/provider/openai.rs`, `src/provider/openrouter.rs`,
  `src/provider/responses_client/tests.rs`, `src/provider/responses_client/events.rs` and
  `src/provider/responses_client/tests/response_event_parsing.rs`, for the edits that owned
  labels force. The labels are parameters of the build function, not fields of the Provider
  Definition. A provider built from a definition uses an HTTP client that does not follow
  redirects and that carries the credential as a default header.
- **Why:** `ResponsesBackendPolicy` is built in the two built-in providers and read in the
  Responses decoder. The design keeps a profile's identity out of its definition. reqwest follows
  redirects unless the client is told not to.
- **Source:** Loop batch 1

## Environment: cargo could not run in this worktree

- **Answer:** `Cargo.toml` in this worktree carries a local-only `[workspace]` table, hidden
  from git with `skip-worktree`. It is never staged or committed. At the end of the run, or at
  any stop, it is removed again: `git update-index --no-skip-worktree -- Cargo.toml`, delete the
  appended table, and confirm `git diff --exit-code -- Cargo.toml`.
- **Why:** `origin/main` now declares a Cargo workspace, so cargo refused every command in this
  worktree, which is not one of its members. An empty table makes the package its own workspace
  root. Committing it would conflict with `main` in every PR of the stack, and editing the main
  checkout was not authorized.
- **Source:** Loop batch 1

## T4: removing the reasoning-tag bridge reaches one more test file

- **Answer:** T4 also owns `src/agent/types/tests/assistant_turn_deciders.rs`. T3 kept
  `ReasoningItem::provider()` returning a `ProviderKind` as a bridge, because that test asserts
  the type. T4 deletes the bridge with `ProviderKind`, so the test reads the open tag.
- **Why:** The file names no `ProviderKind`, so the list completion at Start could not find it.
  The compiler forces the change once the bridge goes.
- **Source:** Loop batch 1

## T4: the open name is not `Copy`, which reaches one UI test file

- **Answer:** T4 also owns `src/ui/realm/steps/apply_tests.rs`. Its two calls that pass the same
  bound provider name clone it. `ProviderId` stays an owned string that is not `Copy`.
- **Why:** The file never names `ProviderKind`, so the list completion at Start could not find
  it; the compiler forces the change. A boxed string cannot be `Copy`, and a name that could be
  would need the global name table the design rejected.
- **Source:** Loop batch 1

## T5: the agent-loop tests live in a new file

- **Answer:** T5 creates `src/agent/agent_loop/chat_reasoning_tests.rs` and declares it in
  `src/agent/agent_loop.rs`. `plan.json` lists both under T5.
- **Why:** T5's validation requires two agent-loop tests, and `src/agent/agent_loop.rs`, which
  declares the loop's test modules, was at 990 lines. The plan named no file for the tests.
- **Source:** Loop batch 1 gate

## Batch 1 review: the providers skill reference still describes the closed enum

- **Answer:** T12 also owns `.agent/skills/miso-development/references/providers-and-auth.md`. It
  still documents `ProviderKind` and the Cloudflare provider, and is rewritten for the open
  provider name when T12 amends the glossary.
- **Why:** No task owned the file, and the batch 1 review found it stale. The `.claude` copy of
  the skill links to the `.agent` one.
- **Source:** Loop batch 1 gate

## Batch 1 gate: a model of a provider that is not configured is a config error

- **Answer:** `model = "cf/llama-1"` and `MISO_MODEL=cf/llama-1` fail config load with an error
  that names `cf` when `[providers.cf]` is absent. Only a model without a `/` falls back to the
  default provider. A bare model name that contains a `/` is still allowed when the `provider`
  key names its provider. The default model of a configured profile that is named without a
  model is T7's work: its first model alphabetically, or the configured default when the list is
  empty, for the `provider` key and for `MISO_PROVIDER` alike.
- **Why:** The design opens a session on the default model with a warning only for a stored
  session whose provider has vanished (US-7). With an open provider name, `cf/llama-1` always
  reads as provider `cf`, so the old fallback for a bare model name would send the call to
  another provider without saying so.
- **Source:** Loop batch 1 gate

## T7: the default model of a built-in profile is the one the code uses today

- **Answer:** The built-in `openrouter` definition holds `openrouter/deepseek/deepseek-v4.1-flash-1017`
  as its default model, and `openai` holds `openai/gpt-6.2-sol`. The design and the plan named
  `openrouter/moonshotai/kimi-k3.1-pro` for OpenRouter; both now name the DeepSeek model.
- **Why:** The design's rule is that a built-in "keeps the default model it has today". Today
  `openrouter` named without a model selects the config's default model,
  `openrouter/deepseek/deepseek-v4.1-flash-1017`, and three tests assert it. The other name was the
  first entry of the static list this task deletes.
- **Source:** Loop batch 2

## T7: the startup wiring and the saved defaults reach seven more files

- **Answer:** T7 also owns `src/app.rs`, `src/ui/realm/run/startup.rs`, `src/ui/realm/run/build.rs`,
  `src/app/remote/tests.rs`, `src/config/edit.rs`, `src/config/tests/loading.rs` and
  `src/config/tests/editing.rs`. The model names and the profile definitions travel from the
  client's inputs through the startup metadata, and the UI Store is seeded where it is created.
  The saved defaults receive the names instead of reading the cache themselves. A test of the
  construction in `src/main.rs` proves that a configured profile's call is priced in production.
- **Why:** The plan's wiring pattern (`run_client`, `ClientInputs`, `selection_metadata`) is defined
  in those files, and no file in T7's list could reach the UI Store. The handle the Agent prices
  with is cloned into every child loop, so a test of the production construction covers them all.
- **Source:** Loop batch 2

## T8: the overrides reach the raw config and a new test file

- **Answer:** T8 also owns `src/config.rs` (the two optional tables and their hand-off to the
  provider table) and `src/config/tests/loading.rs`. Its factory-level tests live in a new file,
  `src/provider/factory/url_override_tests.rs`.
- **Why:** The raw config tables are declared in `src/config.rs`, and the plan's file list named
  only the table, the factory and the two providers. `src/provider/factory/tests.rs` is at 980
  lines, so the file-size limit leaves no room for the new tests beside the existing ones.
- **Source:** Loop batch 2

## T6, T7: validation tests and callers of the deleted static lists reach more test files

- **Answer:** T6 also owns `src/agent/agent_loop/usage_tests.rs`, `src/config/tests/loading.rs` and
  `src/model_catalog/tests.rs`. T7 also owns `src/config/tests/limits_and_defaults.rs`,
  `src/config/tests/model_id.rs`, `src/ui/realm/components/config_prompt/tests.rs`,
  `src/ui/realm/components/picker/tests.rs` and
  `src/ui/realm/components/picker/tests/modal.rs`.
- **Why:** Each task's validation names tests that live in those files, and T7 deletes
  `models_for_provider`, which tests in those files called. The plan's lists named the test files
  for neither.
- **Source:** Loop batch 2 gate

## Batch 2 gate: the review fixes reach fourteen more files

- **Answer:** The fix that reads the models.dev cache once (`fae2b364`) also changed
  `src/agent/agent_loop/config_saves.rs`, `src/agent/agent_loop/harness.rs`,
  `src/agent/agent_loop/tests/auto_approval.rs`, `src/agent/config_owner.rs`, `src/config/tests.rs`,
  `src/config/tests/config_state.rs`, `src/config/tests/sandbox.rs`, `src/config/tests/startup.rs`,
  `src/config/tests/trust.rs`, `src/daemon/host.rs`, `src/daemon/process.rs`,
  `src/daemon/test_support.rs` and `src/daemon/host/tests.rs`. Each change passes the model names
  from the daemon's start to config loading and saving. The fix for the redirect rule (`84f2b6c6`)
  also changed `src/provider/openai/tests.rs`, for a constructor's new argument.
- **Why:** Config loading and saving take the model names as an argument, so every caller changes
  with the signature. The daemon's config owner orders saves, so it is where the names are kept.
- **Source:** Loop batch 2 gate

## T9: carrying the extra headers reaches the Responses client's own module

- **Answer:** T9 also owns `src/provider/responses_client.rs`. The Responses client gained a field
  for the extra headers and a way to set them.
- **Why:** The client is constructed in the built-in providers, so the headers cannot be attached
  where the request is sent without that field. The plan's list named the request module, not the
  client's own module.
- **Source:** Loop batch 3

## T11: the Endpoint type's payload reaches three more files

- **Answer:** T11 also owns `src/provider/factory.rs`, `src/provider/factory/tests.rs` and
  `src/agent/agent_loop/provider_switch_tests.rs`. The Chat Completions Endpoint variant now
  carries its three switches, so the Endpoint type can no longer be copied, and the places that
  match on it or construct it changed with it.
- **Why:** The plan's list named the parser, the Chat client and their tests. The compiler forces
  the other three.
- **Source:** Loop batch 3

## T9, T10, T11: carrying a definition's new settings reaches four more files

- **Answer:** T9, T10 and T11 also changed `src/config/tests/loading.rs`, `src/provider/factory.rs`,
  `src/provider/chat_client.rs` and `src/provider/responses_client.rs`. T9 and T10 changed
  `src/provider/factory.rs`; T10 and T11 changed `src/provider/chat_client.rs`; T10 changed
  `src/provider/responses_client.rs`.
- **Why:** Each task adds a setting to the provider definition that must reach a request. The
  factory builds the clients from the definition, and each client's own module is where the
  setting is stored. The plan's lists named the parsers and the request modules, not the modules
  that carry the settings.
- **Source:** Loop batch 3 gate

## Whole-branch review, round 1: fixes and recorded decisions

- **Answer:** Nine blocking findings were fixed: a provider name read from a stored session folds
  the legacy OpenAI spellings; `accept` and `content-type` are rejected as a credential header; the
  credential file is loaded only for built-in profiles; a new session checks a configured decision
  model's credential; an agent definition that pins an unconfigured provider is rejected when the
  definitions load; a provider definition carries one enum for its credential source instead of two
  optional fields; the chat request types are private again; the agent-loop reasoning test scripts
  provider events; a glossary entry describes behaviour instead of storage. Two findings are
  recorded as decisions beside the code: an empty model list selects the configured default model
  (`src/config.rs`, above `default_model_for`), and `token_limit_field` is parsed and has no effect
  yet (`src/config/providers.rs`). The protocol minimum stays `0.1.0` while no release exists.
- **Why:** Each answer followed the Resolver's recommendation and stays inside the approved design.
  The verifier judged the credential-source enum a smaller change than the option ADR-0020 rejects.
- **Source:** Finish review round 1

## Whole-branch review, rounds 2 and 3

- **Answer:** The second round found one blocking rule finding in the fixes of the first round: the
  agent-loop reasoning test defined its own provider. The test now scripts its events through the
  harness's existing channel provider and keeps every assertion. The third round found nothing
  blocking.
- **Why:** The repository's testing rule asks for the integration helpers instead of new providers.
  The plan's two assertions for that test stay made: the saved summary and its provider tag in the
  agent-loop test, and the next Chat request carrying no reasoning in the chat client's request
  tests.
- **Source:** Finish review rounds 2 and 3

## Follow-up pass

- **Answer:** The non-blocking findings were fixed in four commits on the top branch, which holds
  them for the whole stack: configuration and credentials (a saved decision model is checked before
  the file is written, unknown keys in provider tables are rejected, a configured provider's
  credential status does not read the credential file, the messages for removed and legacy
  configuration name their replacement, one function decides the model for a stored model whose
  provider is gone, the model names are shared instead of copied, blank model names are dropped,
  the provider pool takes a parsed provider name); the agent-loop tests; the Chat and Responses
  clients (reasoning on either side of visible text is two items, two wire tests); the
  documentation (the UI glossary, the skill reference, the restart note, the OpenCode Zen example,
  the live-testing claims, the Endpoint Switch entry, the credential header row); and the model
  picker with the startup wiring.
- **Left as they are:** the three HTTP client builders and two sets of policy helpers (they differ
  in middleware and redirect policy, and a shared builder would be shallow); the copies of the
  log-capture helper (a shared one would hide a deliberate isolation between parallel tests); the
  two validations of the environment provider (their order is deliberate); the two table parsers
  for strict and lenient loading (consolidating them would reorder that); the placement of the
  fallback tests and small duplicated test helpers; preventive file splits (every file is under the
  limit); the daemon integration test that failed once in 29 runs (not evidence for a change to
  recovery); the test-only deserialization of `Config` (it follows the same loading rule); the
  placement of header resolution (a small pure helper); the built-in table built to compare a name
  (it is the one source of the built-in names); the models.dev parse at startup (an unmeasured
  optimisation); the cache warning logged before tracing starts (showing it needs a reordered
  startup); the provider definitions held by the UI (the recorded wiring passes them with plain
  names); the default startup metadata in tests (the wiring itself is now tested); waiting for the
  end of the body after `finish_reason` (by design, so a late usage chunk is not lost).
- **Filed for the human:** `miso-ddca.13`, the live check on Cloudflare; `miso-ddca.14`, the manual
  check of `/model` with the full OpenRouter list; `miso-ddca.15`, the daemon protocol minimum
  before a release; `miso-ddca.16`, the design decision on providers that repeat usage on every
  chunk.
- **Filed after the last review round:** `miso-ddca.17` to `miso-ddca.22`, the non-blocking
  findings raised over the follow-up fixes: a third entry point in the start-up credential
  resolution, a config test that imports the UI, two interface comments that do not name a new
  refusal, a restart note that must name `/exit`, one description of the Endpoint Switches, and a
  missing row in the design's table of models.dev names.
- **Why:** Each fix is small and stays inside the approved design. Each item left would cost more
  than the risk it removes, or would change the design.
- **Source:** Finish follow-up pass

## Review response (`rs`) on the whole branch

- **Answer:** Fixed in two commits on the top branch. Blocking: `ProviderDefinition::models()` is
  deleted (tests assert through `model_names`), and `ModelCatalog::publish` is `pub(crate)` again
  with the binary-crate test that needed it deleted. Behaviour: a saved model is kept only when its
  profile is in the daemon's Provider Table, and a config save checks a decision model against that
  table; `credential` must be an environment variable name and an error never echoes the value; the
  client no longer re-checks the stored model the daemon resolved; the `[cloudflare]` migration
  error is removed. Small items: a failed Decisions call is labelled "Decisions"; the provider
  pool, the subagent resolver and `provider_statuses` take a parsed `ProviderId` and
  `FromStr for ProviderId` is deleted; `store_api_key` is inlined; `load_auth_store_for` takes a
  definition and the pool shares one auth-store helper; Chat `build_request` takes `stream_usage`;
  `for_api_key_at` is test-only again; the URL override warning says "model calls and the
  credential"; two duplicate usage tests are deleted; `docs/usage.md`, the design, the provider
  glossary (Credential Header) and the Responses client module doc are corrected.
- **Left as they are:** M6, S4, S10, S13, S17, S21, S24, T1, T2, T5, T7 and N2 (each costs more than
  it buys).
- **Decision recorded:** Chat chunks deserialize strictly, unlike the lenient Responses decoder. A
  `review-decision` comment at the chunk structs says when to reconsider.
- **Tracked:** the Cloudflare live check (Q6) by `miso-ddca.13`; the `/exit` restart note by
  `miso-ddca.20`.
- **Source:** `rs` on the whole-branch review

## Merge of origin/main: claude-agent is a Provider Kind beside the Provider Table

- **Answer:** `origin/main` was merged (not rebased), keeping all branch commits and resolving each
  conflict once. `claude-agent` (ADR-0019) does not fit the Provider Table: it has no URL, Endpoint
  or credential. A separate `ProviderKind { Http(ProviderId), ClaudeAgent }` sits beside the
  HTTP-only table; `ProviderKind::resolve` is the one place a name becomes a kind, and
  `claude-agent` is a reserved name. `ProviderPool` keeps the whole `Config`, so
  `with_claude_code_prompt` is gone. `claude-agent` takes models, context windows and an
  API-equivalent cost from models.dev `anthropic`; its default is `claude-agent/claude-opus-5-5`
  and the aliases still pass through to Claude Code without data. ADR-0020 and the provider glossary
  record it.
- **Why:** a merge resolves each conflict once and needs no force-push; a separate enum keeps every
  HTTP provider configuration, so it is not the "closed enum plus one open variant" ADR-0020 rejects.
- **Source:** grill session with the user

## `/reload` applies providers

- **Answer:** `/reload` also applies `[providers]` and the URL overrides to the running daemon, as
  it does the rest of `miso.toml`. The Provider Pool holds the config and the cached providers
  under one lock and `reload` drops those whose definition changed, was added or went away, keeps
  the rest (so a Claude Process survives, ADR-0019), and returns the changed names; a changed
  `claude_code_prompt` counts as a change to `claude-agent`. The daemon also replaces the config
  owner's table and model names (saves read them inside the save lock), the model catalog's table
  and, in the Client that ran `/reload`, the pickers' table and names.
- **Open Sessions:** an idle Session on a changed provider builds it again through the existing
  `set_model` switch path; a failed rebuild reports the error and keeps the old provider. A
  Session with a turn running keeps its provider. Its Active Choice remembers that the provider is
  out of date until the provider is replaced, so a later idle `/reload` picks the change up even
  though that `/reload` names no change. A removed profile moves an idle Session to the default
  model by main's rule. Running subagents keep theirs; new ones use the new table.
- **Limits:** the daemon reads credentials from its own environment (a variable exported later
  needs `/restart`); only the Client that ran `/reload` updates its pickers, and `miso acp` keeps
  its startup table.
- **Why:** the first design fixed providers at daemon start, which made `/reload` stale for them;
  a default model on a newly added provider would break new Sessions.
- **Replaces:** the `/exit` restart note, `miso-ddca.20`.
- **Source:** the choice "`/reload` applies providers too" when merging `origin/main`
