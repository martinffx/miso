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

**Composer**:
The interactive area where the user writes the next instruction.
_Avoid_: Prompt box, editor.

**Stream Section**:
The region of the Panel that shows the visible tail of the Session Projection.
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
