# UI

This context defines the language for terminal rendering, session projection, and the distinction between the live viewport and terminal scrollback.

## Language

**UI**:
The terminal interface coordinated by MisoApp that accepts user input and renders a Session Projection.
_Avoid_: Agent, session owner.

**Session Projection**:
The rendered view the UI derives from the Agent-owned Session.
_Avoid_: Session itself.

**Viewport**:
The live terminal region Miso redraws while it is running.
_Avoid_: Scrollback, transcript.

**Panel**:
The bordered interface drawn inside the Viewport.
_Avoid_: Window when the Viewport distinction matters.

**User Block**:
The full-width rendered session block used to present a User Turn inside the Stream Section.
_Avoid_: Bubble when the terminal rendering is not box-shaped.

**ItemCard**:
The rendered session grouping for one durable assistant Item, shown as header plus optional indented body lines.
_Avoid_: Event card, because Event refers to a live runtime signal.

**ItemKind**:
The UI-only visual classification used to style an ItemCard, such as thinking, shell, search, read, write, or edit.
_Avoid_: EventKind, because Event refers to a live runtime signal.

**Live Shell Output**:
The bounded ephemeral output tail shown in a running Shell Call's ItemCard. Ready updates are coalesced into one projection at the next draw. It is runtime presentation, not durable Session content.
_Avoid_: Tool result, Session output.

The Approval surface renders the Agent-owned Approval Batch. Literal command tabs display as spaces and the label discloses that transformation; the UI does not alter the canonical command used for execution.

**AnswerBlock**:
The rendered assistant conclusion shown as plain prose after any preceding ItemCards.
_Avoid_: Event card, tool output.

**Composer**:
The interactive area where the user writes the next instruction.
_Avoid_: Prompt box, editor.

**File Reference**:
A Composer-only UI affordance that inserts a runtime-current-working-directory-relative regular file path with an `@` sigil into user-authored text, such as `@src/main.rs`.
Paths containing whitespace are represented as quoted File References, such as `@"path with space.rs"`.
_Avoid_: User Item, attachment, provider file part when referring to v1 file-path insertion.

**Activity Row**:
The viewport-only line above the Composer that shows generic in-flight assistant activity such as `Working...`.
_Avoid_: Thought content, status metadata.

**Status Row**:
The plain one-line viewport footer used for metadata and exceptional state such as interruption or error.
_Avoid_: Generic loading indicator, durable thought content.

**Stream Section**:
The region of the Viewport that shows the visible tail of the Session Projection.
_Avoid_: Transcript, history pane.

**Native Scrollback**:
The terminal emulator's own retained history outside the live Viewport.
_Avoid_: Session history.

**Rendered Session Lines**:
The line-oriented UI rendering of a Session Projection.
_Avoid_: Turns when referring to terminal output lines.

**Committed Line Cursor**:
The count of Rendered Session Lines already inserted into Native Scrollback.
_Avoid_: Turn cursor.

**Content Block**:
A renderable block of user or assistant content, such as paragraph, code, or preformatted output.
_Avoid_: Token stream.

**Rendered Content Block**:
The UI projection-only content block rendered inside an ItemCard or AnswerBlock, such as paragraph or preformatted output.
_Avoid_: Agent Content Block when the UI-derived form matters.

**Slash Command**:
A UI control entered from the Composer with a leading `/` that triggers command-oriented behavior instead of a user turn.
_Avoid_: Session history, prompt text.

**Command Registry**:
The shared catalog of slash-command names, aliases, and descriptions used by the UI command surfaces.
_Avoid_: Divergent command picker and dispatcher definitions.

**Command Picker**:
The transient Status Area replacement that lists available Slash Commands for selection from the UI.
_Avoid_: Persistent menu, transcript view.

**Help Menu**:
The transient Status Area replacement that presents in-place shortcut and command help inside the UI. `?` and `/help` intentionally open the same informational help surface.
_Avoid_: External documentation, session output.

**Model Picker**:
The transient Status Area replacement that lets the user choose the active Model for the current Session.
_Avoid_: Config editor, provider discovery.

**Theme Picker**:
The transient Status Area replacement that lets the user choose the live UI Theme.
_Avoid_: Persistent settings screen, Agent control.

## Diagram

### UI Rendering Flow

```mermaid
flowchart TD
    Session[Session]
    SessionProjection[Session Projection]
    RenderedLines[Rendered Session Lines]
    NativeScrollback[Native Scrollback]
    StreamSection[Stream Section]
    Composer[Composer]
    Status[Status]
    Viewport[Viewport]

    Session --> SessionProjection
    SessionProjection --> RenderedLines
    RenderedLines --> NativeScrollback
    RenderedLines --> StreamSection
    Composer --> Viewport
    StreamSection --> Viewport
    Status --> Viewport
```

## Example Dialogue

Developer: "Does the UI own the conversation state?"

Domain expert: "No. The UI renders a `Session Projection`; the `Agent` owns the `Session`."

Developer: "What stays visible after Miso exits?"

Domain expert: "The committed portion in `Native Scrollback`, not the live `Viewport`."

Developer: "What is the stream showing?"

Domain expert: "The `Stream Section` shows the visible tail of the `Rendered Session Lines`."
