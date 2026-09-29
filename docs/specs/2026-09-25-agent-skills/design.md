# Agent Skills

## Problem

Miso users need reusable instruction packages that they can invoke explicitly or
let the Agent select when relevant. Miso currently loads Instruction Files and
supports native tools and slash commands, but has no skill discovery or loading.

## Scope

**In scope:**

- Discover global and project Agent Skills from `.agents/skills`.
- Load instructions through one normal `skill` tool.
- Support Agent selection and `/name arguments` invocation.
- Support invocation flags and argument hints.
- Read supporting files through ordinary bounded `read` calls in every Mode.
- Persist loaded instructions and deduplicate unchanged bodies in Prompt Projection.
- Configure operational tool limits through `[tools.limits]`.

**Out of scope:** plugins, recursive discovery, live reload, hooks, model or
permission overrides, metadata-driven subagents, and argument interpolation.

Skills supply task guidance within the current Mode. They do not change models,
permissions, or execution rules.

## User Stories

### US-1: Discover and Invoke a Skill

As a user, I want to discover and invoke a skill with arguments so that I can
request a reusable workflow.

- Given a valid user-invocable skill, slash completion shows its description and
  argument hint.
- Selecting it fills the Composer; submitting `/name arguments` loads it before
  inference.
- Built-in command collisions use `/skill:name`.

Priority: must.

### US-2: Let the Agent Select Skills

As a user, I want the Agent to select relevant skills so that I do not have to
name every applicable instruction package.

- The model sees eligible names and descriptions and calls `skill` to load one.
- Model-disabled skills are absent from that catalog and rejected by the tool
  when requested by the model.
- User-disabled skills cannot be invoked through slash commands.

Priority: must.

### US-3: Use Supporting Resources

As a user, I want multi-file skills to work so that instructions can refer to
supporting material without loading everything at once.

- The Agent can read supporting files inside effective skill directories,
  including global directories, in every Mode, including Plan Mode.
- Reads are ordinary bounded tool calls with normal Tool Items and results.
- Existing write and shell restrictions continue to apply.

Priority: must.

### US-4: Preserve Loaded Instructions

As a user, I want a Session to retain the instructions it used so that replay
does not depend on the current installation of a skill.

- Each accepted successful invocation stores its full result in the Session.
- Resume replays stored results even if the skill changes or disappears.
- New invocations read the current body.
- Unchanged repeated bodies are deduplicated in model context while calls and
  arguments remain visible.

Priority: must.

### US-5: Recover from Loading Failures

As a user, I want loading failures to preserve my request so that I can correct
and resubmit it.

- Invalid winning packages block their names and produce UI and log diagnostics.
- A failed explicit load prevents submission to the model and restores the input.
- A failed model-requested load produces a normal tool error.

Priority: must.

## Context and Research

Miso already has a shared Tool Registry, execution gate, scheduler, durable Tool
Items, and native call/result projection. User-requested `@path` reads are
materialized before inference and stored in their User Turn. The slash registry
currently contains built-ins. The reader resolves canonical paths within a
Workspace Root.

| Concern | Existing solution | Decision | Current requirement |
|---------|-------------------|----------|---------------------|
| Discovery | Instruction File startup discovery in `src/instructions.rs` | new | Parse skill metadata and resolve precedence |
| Execution | Tool Registry, scheduler, and execution gate in `src/tool/` | reuse | Normal skill tool calls |
| Invocation origin | `SchedulerWork` distinguishes provider and user work | modify | Enforce invocation flags through trusted runtime context |
| Explicit loading | `MaterializationCoordinator` prepares User Turns | modify | Load skills before inference |
| Supporting files | `ReadTool` and canonical path checking | modify | Read global and project skill resources |
| Completion | Slash registry and picker in `src/ui/realm/slash/` | modify | Dynamic commands and argument hints |
| History | Tool Items, Session validation, and Prompt Projection | modify | Durable results and body deduplication |

Session validation currently permits only `read` Tool Items in User Turns.
Invocation origin is known to the scheduler but does not yet reach individual
tools. Both require explicit extensions.

### Reference Findings

- OpenCode uses a skill catalog, a loading tool, and slash commands. Its model
  and slash paths format skill content differently; Miso will use one loader.
  The inspected checkout also contained an apparent loader mismatch, so it is
  a design reference rather than a validated implementation to copy.
- Codex uses progressive loading, explicit instruction injection, and ordinary
  tools for supporting files. Same-name skills can coexist there; Miso instead
  uses deterministic project precedence.
- Zerostack converts skills into switchable prompts. Miso retains composable
  skill instructions within ordinary history rather than replacing the Mode.
- Claude Code supplies the reference behavior for `user-invocable`,
  `disable-model-invocation`, slash invocation, and `argument-hint`.

References: [Agent Skills specification](https://agentskills.io/specification),
[Claude Code skills](https://code.claude.com/docs/en/skills), and local checkouts
of OpenCode, Codex, and Zerostack under `/Users/martinrichards/code/`.

## Architecture

Use one immutable startup Skill Catalog shared by the UI and Agent. It owns
validated metadata, canonical skill directories, and resolved precedence. The
loader reads current bodies. Keep parsing, precedence, and projection logic
separate from filesystem operations.

One `skill` tool implementation serves explicit and model-requested invocation.
The runtime supplies origin independently of tool arguments. The tool uses that
origin to enforce invocation flags, then follows the existing execution gate and
result lifecycle.

Explicit invocations use User Turn preparation. Preserve the original submitted
text and a structured skill request, execute the tool before inference, and
store its completed result in the User Turn. Skill loads and file references share
the preparation call and aggregate output budgets. Preserve request order and
prepare every skill invocation without deduplication. Model-requested invocations belong
to the Assistant Turn. Preserve existing cancellation, durable checkpoints,
steering, and recovery behavior.

Ordinary `read` calls handle supporting files. Extend permitted read-only roots
to include effective skill directories, while keeping write and edit confined
to the Workspace Root and preserving shell approval rules.

### Domain Language

**Skill:** A named instruction package discovered from a `SKILL.md` file and its
containing directory.

**Skill Invocation:** A request to load a Skill through the `skill` tool, owned
by the User Turn or Assistant Turn that requested it.

**Skill Catalog:** The startup collection of effective skill metadata and
resolved directories used by the UI and Agent.

A Skill does not replace the active Mode. Loaded instructions remain ordinary
Session history; no separate active-skill state is introduced.

## Discovery and Metadata

Search `~/.agents/skills` and project `.agents/skills` directories from the Git
worktree root through the launch directory. Outside Git, search the launch
directory for project skills.

Discover direct `<name>/SKILL.md` packages, including symlinked directories.
Nearest project definitions override ancestors and global definitions
deterministically. Resolve precedence before validating the winning package. An
invalid winner blocks that name rather than falling back to an ancestor or global
package. Report discovery diagnostics in both the startup UI and logs.

Catalog metadata remains fixed until restart. Each invocation reads the current
body. Additions, renames, descriptions, and invocation flag changes require a
restart to affect the catalog.

| Frontmatter field | Rule |
|-------------------|------|
| `name` | Required; standard skill-name syntax, 1–64 characters, matching the directory name |
| `description` | Required, nonblank, at most 1,024 characters |
| `user-invocable` | Boolean; defaults to `true` |
| `disable-model-invocation` | Boolean; defaults to `false` |
| `argument-hint` | Optional display text |

Use the Agent Skills naming rules: lowercase letters, digits, and hyphens, with
no leading, trailing, or consecutive hyphens. Other frontmatter fields have no
runtime effect. Parse YAML with `serde_yaml_ng` 0.10, using the project's existing
Serde types.

| `user-invocable` | `disable-model-invocation` | User invocation | Model invocation |
|------------------|----------------------------|-----------------|------------------|
| `true` | `false` | Allowed | Allowed |
| `true` | `true` | Allowed | Rejected |
| `false` | `false` | Rejected | Allowed |
| `false` | `true` | Rejected | Rejected |

## API Design

There is no external service API. The new model-facing tool accepts:

```json
{"name": "review", "arguments": "src/auth.rs focus on error handling"}
```

`name` is required. `arguments` defaults to an empty string and remains plain
text. There is no substitution or shell interpolation.

Register `skill` for every Mode. Its description advertises model-eligible names
and descriptions. Invocation origin comes from trusted runtime context, never
from model-supplied arguments. Enforce both flags at execution.

### Tool Result

- `ToolOutput.text` contains the Markdown body without YAML frontmatter.
- Structured result data contains `name`, `base_directory`, and `arguments`.
- `base_directory` is the canonical skill directory used to resolve resources.
- The existing hash field holds the returned body's SHA-256.
- Cap `SKILL.md` using `tools.limits.skill_source_bytes` (50 KiB by default).
  Reject oversized instructions without loading a partial body.

The model catalog receives name and description. The UI also receives the
argument hint. Invocation flags remain runtime metadata. Raw YAML frontmatter
is not included in the loaded instructions.

### Slash Commands

- `/name arguments` submits directly.
- Picker selection fills `/name ` into the Composer and displays its argument
  hint; the user submits after adding any arguments.
- `/skill:name` is a qualified form for every skill. Completion uses it when a
  built-in command or alias collides.
- Built-ins retain their current meanings.
- Known user-disabled skills reject explicit invocation.
- Preserve ordinary unknown-slash behavior.
- Prepare file references in the original submission, including skill arguments.
- Render compact receipts showing name, arguments, and source for both invocation
  origins, including replay. Sanitize terminal output.

### Resource Access and Errors

Ordinary `read` calls can access the Workspace Root and effective skill
directories in every Mode. Resolve references using the returned base directory.
Canonical checks reject paths outside permitted roots. Preserve bounded reads
and the existing file-reference syntax.

Unknown skills, prohibited invocation, missing files, invalid UTF-8, and oversized
files return normal tool errors. Explicit-load failures restore the submission
before inference. Model-requested failures remain normal tool results.

## Data Model and Projection

Add optional structured skill-request data to User Messages and User Items,
retaining the original text. Existing Session records remain readable. Extend
User Turn validation to accept completed skill results alongside reads.

Store full accepted results using the existing Tool Item and result envelope.
Replay uses those results without rereading files or requiring the skill to
remain installed.

### Repeated Loads

Every invocation reads the current file and computes a body hash. Deduplication
occurs in Prompt Projection, not by caching the first load indefinitely.

Track the latest successful body hash for each skill identity—name plus canonical
directory—across both invocation origins within the current projected history.

- Include the first body in full.
- Replace an unchanged repeated body with a short reference to the previously
  included instructions, retaining the call, correlation, and current arguments.
- Include changed bodies in full. A → B → A includes all three versions.
- Never suppress a body whose predecessor is absent from projected history.
- Retain full results in Session storage.

Hash the returned body, so metadata-only edits do not repeat instruction text.
Task applicability remains guidance to the model within normal conversation
history.

## Operational Limits

All operational tool limits are configured under `[tools.limits]`. Omitted
settings retain their defaults. Values must be positive, and the default shell
timeout must not exceed its maximum. Schemas, validation, execution, and
diagnostics use the same effective values. Derived allocations and formatting
reserves follow their parent budget; format constraints and protocol invariants
remain fixed. Native skill results retain complete accepted bodies.

The approved plan specifies defaults for skill source size, preparation output,
read source/output/lines/line length, write content, shell command/timeouts/output,
progress queues and payloads, scheduler signals, and text fallback projection.
These extend the existing argument, call, concurrency, and edit limits.

> Superseded (2026-09-29): the text fallback projection and its
> `projection_tool_input_chars` limit were removed; every tool item now carries
> a `call_id` and projects as a native call/result pair. `projection_tool_output_chars`
> remains and caps delegated child results. Existing configs that still set
> `projection_tool_input_chars` load unchanged (the key is ignored).

## Trade-offs

- One dedicated tool centralizes named invocation checks and result formatting.
  Read-based activation was considered, but would place skill-specific controls
  and argument handling outside the loading operation.
- Startup metadata keeps discovery simple. Catalog changes require restart;
  body changes appear on the next invocation.
- Projection deduplication reduces repeated model input, while full results
  continue to consume Session storage.
- Valid effective skill directories become read-only roots at startup.
  Invocation flags control the skill-loading entry point, not filesystem
  confidentiality.
- Loaded instructions remain available in later turns. Applicability is model
  guidance rather than a separately enforced activation lifetime.
- Compatibility is deliberately limited to the approved metadata and invocation
  behavior. Existing Mode and tool execution rules govern the work.

## Validation

Test the following implementation scenarios:

- Global, project, and nearest-directory precedence; symlinks; malformed metadata;
  name validation; and size limits.
- All four invocation-flag combinations and trusted origin handling.
- Direct invocation, picker insertion, argument hints, qualified collisions,
  user-disabled commands, and built-in regressions.
- Resource reads in every Mode, permitted symlinks, rejected escapes, and
  unchanged mutation restrictions.
- Body-only results and plain arguments.
- Deduplication across both origins: unchanged bodies, changed arguments, body
  changes, metadata-only changes, and A → B → A.
- Transactional preparation with skill loads and file references, cancellation,
  restoration, steering, and persistence failures.
- Resume after skills change or disappear, backward-compatible Session loading,
  and replay without filesystem access.

After implementation, run the Rust test suite, formatting check, and strict
Clippy checks. No implementation checks are required for this design-only file.

## Open Questions

None. All design batches were reviewed and approved in conversation.
