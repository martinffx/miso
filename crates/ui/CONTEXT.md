# UI

This context defines the language for terminal rendering and session projection. This is part of Miso's single language: product-wide terms such as UI, Agent, Session, Turn, and Provider are defined once in the root `CONTEXT.md`.

## Language

**Session Projection**:
The rendering the UI derives from its Window of the Session.
_Avoid_: Session itself.

**Component**:
A reusable part of the UI that draws its Props. It reads no Store and sends no Command. It may keep what drawing needs, such as a text cursor or cached rows, but no application state.
_Avoid_: widget, View.

**View**:
A stateful part of the application's UI. It reads Stores through Selectors, handles events and draws with Components.
_Avoid_: Component, screen (the Screen is what is shown and who has the keys).

**Props**:
The typed value a Component draws. A Selector produces it for a View, which passes it on.
_Avoid_: Session slice, attrs.

**Store**:
Shared, typed state that Views read through Selectors. The UI has an Agent Store, a Composer Store and a UI Store.
_Avoid_: Model, global state.

**Live end**:
The Turns of a Session from the earliest unsettled one to the last, or the last Turn alone when none is unsettled. A Turn is unsettled while it can still change, and so is every Turn of the Current Run, which keeps the prompt being answered, queued messages and open tools in the live end. Only a change there is new activity.
_Avoid_: tail, latest turns.

**Window**:
The part of a Session's Turns that a Client holds, with the Session's state. It always holds the Live end, says where Turns are missing, and drops those not used for a while. It is never the whole Session and cannot stand for one.
_Avoid_: partial Session, page, viewport.

**Edge**:
A place in the Transcript where Turns are not in the Window, marked by a line. Nearing it loads the Turns beside it; the line says while they load, or why they did not, and the next scroll tries again.
_Avoid_: page break, placeholder.

**Agent Link**:
Whether the UI can still reach the Agent: connected, or gone because a Command could not be sent or the connection to the Daemon was lost and could not be made again. It never returns to connected.

**Stopped Daemon**:
The Daemon the user asked to stop (`miso stop`). The UI stays disconnected: it keeps its Session and its drafts and shows that the Daemon is stopped, but it is not the gone Agent. A submission wakes a Daemon and goes out once, in the Mode and on the Model that were showing; if the Session now has others, it stays a draft. Every other action the Agent answers is refused, wakes nothing, and leaves the draft. What waits on the user is hidden until a Snapshot shows it again. Viewing a Subagent is not a submission: one whose Session is not held says why it could not load, and is asked for again once a Daemon answers.
_Avoid_: gone Agent, Agent Link.

**Agent Store**:
The UI's agent client: what the UI knows about the Agent. It holds a Window of the Session the Daemon serves and of each Subagent's it needs, and the Agent Link, sends the Agent every Command, and keeps what the Session does not state: the submission awaiting the Agent's answer, the replies pending to its requests, the Model ID picked, the child agents' launch order, the Waiting Sessions with what the user already answered, and the restored text on its way back to the Composer. A running Subagent's Window is held from the start, and one that finishes while the UI is attached keeps the Window already held. One that had already finished when the UI attached is loaded only once it is the Viewed Agent or is chosen in the Usage and Context Panel, and until then is known by its name, label, colour and outcome. Behind the Daemon it offers the Composer only the restored text its own requests name (its Cancel, its rejected File References) or that was pending when it first attached.
_Avoid_: Session Store (durable storage, defined in the root `CONTEXT.md`), Agent handle.

**Composer Store**:
The Store of the drafts the user is writing: for each agent (main and each Subagent) its text, cursor, kind (prompt or Shell Draft) and the hint for a Skill's arguments (shown after the text while the Skill has none, and never part of it), and, for main only, Composer History. The Viewed Agent's draft is the one shown, so leaving a view parks that agent's draft and brings back main's; an agent with nothing written keeps no draft. Every writer of a draft goes through it, and it decides when an accepted submission clears the draft it was written for, even after the view changed, and when restored text goes ahead of main's draft.
_Avoid_: Composer state, input buffer.

**Relaunch**:
The TUI replacing itself, in the same terminal, with the Miso binary installed at its path, when the Daemon it reconnects to or wakes is another build or refuses it as too old. It waits while the Daemon is stopped. It hands over the Session, the Composer Handover, the Mode, the Model of a Session with no turns, the verbosity and the theme.
_Avoid_: restart, which is the Daemon's.

**Composer Handover**:
What the Composer Store gives the Miso that replaces this one: every unsent draft, with its cursor and kind, and Composer History.
_Avoid_: saved drafts, draft file.

**UI Store**:
The Store of the UI facts the layout or several Views share, such as the terminal size, whether the Checklist is expanded, the frame's animation phase, whether Miso is to quit, the child being viewed, the Transcript's Position (main's and the Viewed Subagent's apart) and whether it has a selection or is in Select Mode or Find, how the last copy ended, the active Theme Name, what was asked of the pickers (the picker to open, the providers the Model Picker lists models from, and the keys the Composer forwarded to a Composer Picker), whether the Config Prompt is open, the Tab it opens on and the providers it lists, whether the Trust Prompt and the Project Servers Prompt are open, the release the Update Prompt asks about, whether the permissions panel is open, each Provider Profile's list of models from its models.dev Mapping, and the models.dev model names. It holds no colours: those are resolved from the Theme Name where they are drawn. Each other fact has one owner and is written by the event that changes it, never copied in from the Runtime or a View. Its other facts change only by dispatching an action.
_Avoid_: Session Store, Model, config.

**Selector**:
A function from the Stores' state to the value a View needs; it caches any scan it needs. It belongs to no View.
_Avoid_: Getter, mapper.

**Frame**:
One pass of the UI: it reads the Window, applies it through the Frame Steps, and draws the Viewport. A Frame is made on the Tick, which comes less often while nothing changes, and Ticks that stack up behind a slow Frame are merged into it; a keypress or a publish shows up in the next one.
_Avoid_: Redraw, wake.

**Frame Step**:
One named part of a Frame that applies one slice of the Window, or of the replies that settled, to the UI, such as the checklist, the prompt queue or the settling of a submission. A Step runs only when its slice moved. A submission settles when its reply arrives, and a refused Cancel reply releases the interrupt hold.
_Avoid_: Effect, reconcile, sync.

**Runtime**:
What owns the terminal, the Views' application, the Store handles, the clock and the Frame loop. Each Frame it reads the terminal size and what the Daemon sent since the last Frame, has the Agent Store pin the root Session, runs the Frame Steps, derives the Screen and sets focus, and draws through the App View. It holds no UI state: that lives in the Stores and the Views.
_Avoid_: Model, App, controller.

**App View**:
The pure function that lays out the Views for the Screen and draws them: it measures each visible View's height, then places and draws them in the terminal. It owns no state.
_Avoid_: Layout manager, root component.

**Screen**:
What the UI is showing and where keys go, derived from the Stores and never stored: a base (the root layout, a Viewed Agent's Transcript, the permissions panel or the Usage and Context Panel) with at most one prompt band. The Composer has the keys over the root layout and over a Viewed Agent's Transcript alike, unless the Agent List has asked for them (List Focus) or the Transcript is in Select Mode or Find. A prompt band has the keys and replaces the Composer while shown, over any base. A Modal that is open has the keys, and hides the Composer, unless a prompt is shown. A Plan Review takes the whole frame, over any base. The shown prompt is derived, never stored: what the Agent waits on (the head Waiting Session's approvals first, then its question or Plan Review), then the Config Prompt when it is open, then the Trust Prompt, then the Project Servers Prompt, then the Update Prompt.
_Avoid_: Page, mode.

**Viewed Agent**:
The root or child whose Session Projection the UI currently displays. Enter on a highlighted Agent Row, or choosing a child in `/agents`, views it without changing runtime ownership or execution. A child's view fills the terminal like the root's: its transcript, the working line, the Composer, the Status Bar, the Mode Line and the Agent List, with no title or hint row of its own.
_Avoid_: Active Session, resumed child.

**Agent List**:
The rows under the Mode Line: an Agent Row for `main`, then one for each running Subagent and for the Viewed Agent and the highlighted one once they have finished. With no Subagent rows nothing is drawn, `main` included. Its columns are the name, the latest activity, then the elapsed time and output tokens of the agent's Current Run, right-aligned; the activity is cut first. The list takes one row per Agent, at most 6 (`main` and five more), under a blank row, with no fixed height; rows past the sixth scroll to keep the highlighted row shown, or the Viewed Agent's when none is, and the `+N more` row counts the rest and is one of the six.
_Avoid_: Agent Block, task list.

**List Focus**:
The Agent List having the keys, separate from which agent is viewed. Down from an empty Composer with nothing newer to recall asks for it; it exists only while the list shows, so a list that is hidden never has the keys, whatever was asked, and one that hides gives them back to the Composer. A prompt or a Modal outranks it and takes the keys while it is shown. The `❯` cursor marks the highlighted row, starting on the Viewed Agent's, and the Mode Line reads `↑/↓ to select · enter to view`. Up and Down move the cursor and change nothing else; Enter views the highlighted agent and moves to its Composer. Up from `main`, Esc or any other key moves to the Composer of the Viewed Agent, and a typed character stays in its draft.
_Avoid_: Agent List mode, list selection, focus handoff.

**Agent Row**:
One line of the Agent List: `❯` when the row is highlighted, else `●` when the agent is the Viewed Agent, else `○`, then the name in the agent's identity color and the columns. A finished Subagent's row says how it ended in place of its activity (a failed one also why, in the words of its Delegated Result's line), and a running one whose call waits out a Provider Pause says why and for how long.
_Avoid_: Agent Block, Foreground Agent, task list.

**Current Run**:
The Turns an agent is working through now, from the User Turn that began them, or from the Assistant Turn when a Delegated Result or a User Shell Call woke it while idle. Only going idle ends a run: steering, and a result or command that arrives while the agent works, join or leave it without restarting it. An idle agent has none. Its elapsed time counts from its start; its output tokens are those of its open Assistant Turn.
_Avoid_: Subagent Run.

**Agent Reference**:
An exact known `@name` in user-authored text naming an Agent Definition. It does not request a file read or launch a child; `@./name` forces a colliding File Reference. The Composer draws it in the accent colour.
_Avoid_: Assignment, UI launch command.

**Fullscreen Mode**:
The UI fills the terminal's alternate screen and Miso scrolls the Transcript itself. It is how Miso draws, and the only mode.
_Avoid_: Fullscreen TUI, alternate screen mode.

**Transcript**:
The scrollable view of the Viewed Agent's whole Session Projection at the current Verbosity. Main's starts with the startup banner, a Subagent's with its prompt. Each keeps its own Position and remembers which thoughts and calls the user opened at each Verbosity.
_Avoid_: Inspector, Agent Inspector, transcript view.

**Verbosity**:
How much of the Agent's work Miso shows. Quiet summarises Work Groups, normal shows the thoughts and tool headers, and verbose shows each call's input and output too. Normal is the default.

**Work Group**:
Consecutive thoughts and tool calls in one Assistant Turn. Quiet summarises thoughts and calls separately, with the thinking time for thoughts and the count and any failed, denied, cancelled or interrupted calls for tools. An answer, an answered question or an Approved Plan ends the group.

**Follow Control**:
The row under the Transcript in Fullscreen Mode. It is blank while the view follows, and on a held view offers the way back to the latest output, saying so once new output has arrived.
_Avoid_: Scroll button, jump button.

**Mouse Selection**:
Text of the Transcript, as drawn, marked with the mouse in Fullscreen Mode, by dragging, or by a double or triple click that takes a word or a line. It is read from the Session as it was at the press, which the Transcript shows until the selection is gone, and releasing the button copies it.
_Avoid_: Drag selection, native selection.

**Footer Selection**:
Text marked by dragging across the rows below the Transcript in Fullscreen Mode, including the Composer, Status Bar, Mode Line and Agent Rows. It takes the text as it appeared at the press and copies it on release. A drag stays in the area where it began, either the Transcript or the rows below it.

**Select Mode**:
The Transcript having the keys in Fullscreen Mode, to select text without the mouse: a cursor moves over the characters as drawn, a mark fixes one end of the selection, and copying or Esc leaves. It reads the Session as it was on entering, which the Transcript shows until it leaves. A prompt or a Modal has the keys over it, and it returns when they go.
_Avoid_: Copy mode, visual mode, keyboard selection mode.

**Find**:
The Transcript having the keys in Fullscreen Mode, to search the whole Session: a query, ignoring case, whose matches are highlighted, counted and walked from newer to older and back. It searches the turns the UI holds as drawn at once; then the Daemon searches the whole Session Log, and its count and order hold. It holds the view at the current match, opening what hides it, and ends by staying there or by returning to where it began. A prompt or a Modal has the keys over it, and it returns when they go.
_Avoid_: Search mode, filter.

**Position**:
Where the Transcript is read from: the latest output, which the view follows as more arrives, or a place in the text being read, which stays at the top whatever arrives.
_Avoid_: Scroll offset, scroll state, row number.

**Viewport**:
The live terminal region Miso redraws while it is running.
_Avoid_: Scrollback.

**Usage and Context Panel**:
A fullscreen view of Session Usage including Subagents on the Usage Tab and of a single Session's latest Context Fill and Context Breakdown on the Context Tab. Selecting a Subagent here keeps the Viewed Agent in place. A Subagent whose Session is not held yet shows a loading line, or why it could not be loaded.

**Panel**:
The bordered interface drawn inside the Viewport.
_Avoid_: Window when the Viewport distinction matters.

**Program Status**:
The idle, working or blocked state Miso reports to the hosting terminal, derived each Frame from the turn summary, the Subagents and whether the Agent waits on the user. It is working while main or any Subagent works or a Delegated Result is on its way to the model, and blocked, which comes first, while any of them waits on the user.
_Avoid_: Activity, which is the Activity Row's text.

**User Block**:
The full-width rendered session block used to present a User Turn, each of its messages behind its own `>`. A queued one is muted.
_Avoid_: Bubble when the terminal rendering is not box-shaped.

**Queued Hint**:
The muted line under the last queued message saying how it waits: `Queued`, with the key that sends it now when main can send it, or `Sending…`. It is never copied with the message.

**ItemCard**:
The header and optional indented body of one durable Item. In normal and verbose, a running shell call's card shows the last three lines of output, the count of earlier lines and a timer. A User Shell Call starts with `>` and shows the same detail at every level. Once it ends it has one header line. If it failed (a non-zero exit, a timeout, a signal or an error), it also shows its last three lines of output, stderr included, or why it could not run.
_Avoid_: Event card, because Event refers to a live runtime signal.

**ItemKind**:
The UI-only visual classification used to style an ItemCard, such as thinking, shell, search, read, write, or edit.
_Avoid_: EventKind, because Event refers to a live runtime signal.

**Tool Progress**:
The bounded, latest-value live output of a running Tool Item, carried in the Session until the tool settles and never stored in a Session Log. Shell progress
preserves stdout/stderr presentation, counts every line the command has written (the output itself is capped), and carries when the command started, from the moment it runs even before it prints; other tools have a plain text fallback.
Stored common results render without requiring a registered implementation.
_Avoid_: Tool result, Session output.

**AnswerBlock**:
The rendered assistant conclusion after any preceding ItemCards: drawn from its Markdown in the Transcript.
_Avoid_: Event card, tool output.

**Composer**:
The interactive area where the user writes the next instruction.
_Avoid_: Prompt box, editor.

**Shell Draft**:
A Composer draft whose text runs as a User Shell Call instead of being sent to the model. Typing or pasting `!` as the first character of an empty draft opens it: the `!` becomes the prompt glyph, the border takes the accent colour, and no picker opens, so File References and Slash Commands are not parsed. Esc, Ctrl-C or Backspace on an empty draft closes it and keeps any text as an ordinary draft; while it is open, the first Esc or Ctrl-C only closes it, in a Subagent's view too. In a Subagent's view it runs in that Subagent; a refusal keeps the text and the Shell Draft and shows its reason. Submitting closes it; Enter on an empty Shell Draft does nothing.
_Avoid_: Shell mode, Bash mode.

**Composer History**:
The accepted or unsaved (`Failed`) Composer submissions of the current Miso run, oldest to newest, which Up and Down recall into the Composer. It survives `/clear` and is lost on exit. It is UI input, not a Session Turn or Session Log content, and it holds the text the Agent accepted or left unsaved (`Failed`) and the pure-UI built-ins typed into the Composer, which the Client resolves itself: not refused (`Rejected`) submissions or built-ins run from the Command Picker. A Shell Draft's submission is kept as a Shell Draft, and recalling it reopens the Shell Draft with its command. Recalling replaces the draft; the draft is kept aside only while browsing and is dropped once the recalled entry is edited.
_Avoid_: Session history, transcript, command log.

**Chord**:
One key pressed with its modifiers, such as `ctrl+o` or `shift+enter`. A Key Sequence is made of Chords.
_Avoid_: Keystroke, shortcut.

**Keymap**:
The user's key bindings: the Leader and the Key Sequences that each run one Key Action. It starts from Miso's defaults and is changed only by the `[keybinds]` table in `miso.toml`.
_Avoid_: Shortcuts, hotkeys.

**Key Action**:
A named thing a Key Sequence can run, such as a built-in slash command, submitting the draft, interrupting or moving the cursor. Each Key Action has an ID that config names, a description and default keys.
_Avoid_: Action (what a request asks of its Session, see the Agent glossary), Command (what the UI sends the Agent), handler.

**Key Sequence**:
One to four Chords, in order, bound to a Key Action. While only the start of one has been pressed, the UI waits for the next key.
_Avoid_: Combo, shortcut.

**Leader**:
The key that begins grouped Key Sequences, `ctrl+x` by default. A binding written `<leader>` stands for it, and it can be turned off.
_Avoid_: Prefix key, modifier key.

**Pending Prefix**:
The Chords of a Key Sequence pressed so far, while the UI waits for the next key.
_Avoid_: Partial binding, leader state.

**Which-key**:
The popup that lists the keys that can come next while a Pending Prefix waits.
_Avoid_: Key hints, cheat sheet.

**Waiting Session**:
A Session, the root or a Subagent, whose Session shows something waiting on the user (see **Prompt** in the Agent glossary). The UI queues Waiting Sessions in the order each first had something waiting and prompts for the first. It stays first while any of its decisions or replies is on its way, so a later Session's prompt never appears under a keystroke meant for an earlier one.
_Avoid_: Approval owner, prompt queue entry.

**Permission Prompt**:
The panel that replaces the Composer while it is shown and shows a Waiting Session's calls awaiting approval, one tab per call. Each tab offers numbered options: allow once, always allow (only when the call offers rules; for an MCP call, the one tool of its server), and deny, each with an optional note that opens under its option. Pressing an option's number chooses it at once; a choice takes effect on its own and is sent as one command. When a command contains a literal tab, the prompt notes that tabs are shown as spaces; a command over 12 lines is clipped until `V` unfolds it. An MCP call shows its server, its tool and its arguments as formatted JSON, clipped to 12 drawn rows the same way, and its tab is labelled `server/tool`. Text from the server or the model is cleaned, and a newline in it never starts a new line. An escalated call shows its escalation reason above the command or the server. An Unsandboxed Request shows its Justification and that it needs full access above the command; the prompt never mentions the Sandbox. It has the keyboard while shown and closes any open picker; the Composer keeps its draft and returns with it when the prompt goes. Esc or Ctrl-C cancels the turn (a Subagent's calls are denied instead); while a root turn's Ctrl-C cancel has not landed, a further Ctrl-C opens the Exit Confirmation.
_Avoid_: Approval surface, approval overlay, approval page.

**Plan Review View**:
The View that takes the whole frame for a [Plan Review](../agent/CONTEXT.md). It shows the plan rendered, with its Change Marks and nothing the model receives left out, above the choices Approve, Approve and clear context, and Revise. The Approval Note is typed in place of the Revise label, and an Approve choice sends it too. It can open the plan in the user's editor. It has the keys while shown and closes any open picker; the Composer keeps its draft and the Transcript its Position. Esc or Ctrl-C dismisses the review.
_Avoid_: Permission Prompt, Question Prompt, plan panel.

**Change Mark**:
The bar beside a line of the Plan Review View that is new or changed since the version of that plan this terminal last showed. Removed text has none.
_Avoid_: Diff.

**Question Prompt**:
The panel in the same place, replacing the Composer the same way, that shows one tab per question of an asked `question` call, with the model's options plus "None of the above" and an optional note that opens under its option. Pressing an option's number answers that question at once. It shows a Waiting Session's questions only once none of its calls await approval. Answers stay local and can be revised until every question has one; then one reply is sent. Esc declines the whole call. A refused reply reopens the prompt with the error and keeps the answers.
_Avoid_: Questionnaire panel, review tab, skipped answer.

**Question Draft**:
The answers and per-answer notes the user has entered in a Question Prompt before its reply is sent. Dismissal discards them.
_Avoid_: Tool Answer, User Item, durable history.

**File Reference**:
A visible `@`-prefixed workspace-relative path in user-authored text, such as `@src/main.rs`. Submitting one requests bounded file context for its User Turn. The Composer draws it in the accent colour, without checking that the file exists.
Paths containing whitespace are represented as quoted File References, such as `@"path with space.rs"`.
_Avoid_: User Item, attachment, Provider file part.

**Checklist Focus View**:
The read-only view above the Composer showing progress and up to five Todos,
prioritizing active work, then pending work, then completed work.
_Avoid_: Editor, task tracker.

**Checklist Full View**:
The read-only view showing all Todos in saved order with wrapped descriptions.
The key bound to the Checklist toggle (Ctrl+T by default) switches between Focus and Full Views while the
Composer keeps focus.
_Avoid_: Checklist navigation focus.

**Activity Row**:
The viewport-only line above the Composer that shows generic in-flight assistant activity such as `Working...`, the exceptional state of the last Turn (`interrupted` or an error or success notice such as `error: …` or `Reloaded`), with errors and `interrupted` indented behind an icon in the error colour. A long error wraps, up to five rows and only into rows the Composer, a prompt and the Agent Rows leave, and ends in an ellipsis when it is cut. It hides again after the next submission. While work that a restart cut off continues, the working line also reads `Continued after a restart` until the answer finishes (see **Continuation** in the Agent glossary). A turn given up for repeated restarts reads `Stopped after 5 restarts without progress.` in place of `interrupted`. Over a Viewed Agent that is a child, it shows that child's working line (elapsed time and output tokens) above the footer. While the call of the Session on screen waits out a Provider Pause, it reads why and for how long instead, a Delegated Result delivery and a child's first call included, unless it shows an error, or an interruption the user has just asked for.
_Avoid_: Thought content, status metadata.

**MCP Status Rows**:
The viewport-only rows above the Composer that show the root's MCP Status (see the Agent glossary): `Connecting to MCP servers…` while any MCP Server connects, then one row for each server that failed and each MCP Problem, with its name and reason. They stay while the root lives, take at most five rows with the last saying how many more were left out, and give way before the Composer, a prompt and the Agent Rows. A root with no MCP Problems has none when each of its MCP Servers, if it has any, is connected or disabled, and a child's view shows none.
_Avoid_: Notice, toast, banner.

**Status Bar**:
The one-line footer under the Composer that shows the active model's own name (its Model ID without the provider path), the Git branch and the diff stat, then the Session Usage, which includes what running Subagents have spent, and Context Fill (see the Agent glossary), for example `gpt-5   ⎇ main  (+3,-1)   72.4k (18%) · ↑12.3k ↓4.1k · ⟳8.0k (65.0%) · $0.42`. Those read the Context Fill, input and output tokens, cached tokens and their share of all input tokens, and the cost (`+` after it when some of it is unknown). The cached percentage drops out first as space shrinks and is absent with zero input. The Context Fill always stays. It leaves out the usage when the Session has none, the cost when nothing is known, and the Context Fill's percentage when the model's limit is unknown. It carries no interruption or error state. A picker replaces it while open.
_Avoid_: Footer status text, generic loading indicator, durable thought content.

**Mode Line**:
The row below the Status Bar, above any Agent Rows. It shows the active Mode by id behind an icon (`</>` for code, `≡` for plan, `◆` for a custom Mode), both in the Mode's own colour (code and plan have theme colours; a custom Mode gets a stable one from its id), with the hint naming the key bound to cycling the Mode (Shift+Tab by default), for example `≡ plan mode (shift+tab to cycle)`, the hint being omitted when that action is unbound, a `yolo` badge while Yolo Mode is on and an `auto` badge while Auto Approval is on, or the Exit Confirmation prompt while that window is open. While a Shell Draft is open it reads `! shell command (esc to exit)` in the accent colour instead of the Mode, and while the Agent List has the keys it reads `↑/↓ to select · enter to view`. In Select Mode and in Find it names their keys, over an open Shell Draft too. For a moment after a copy ends it says how the copy ended, over all of these. An open Exit Confirmation comes before both. A picker never covers it. In a very short terminal it gives way first, so the Composer keeps its text row.
_Avoid_: Status Bar, mode label.

**Git Snapshot**:
The branch and diff stat read by one background probe, refreshed at startup, when the UI moves to another root Session and when a Turn ends. A failed or timed-out probe keeps the previous Git Snapshot on screen. No branch means detached HEAD, no repository or a root where Miso may not run git, and hides both Git segments; a branch without a diff stat is an unborn branch.
_Avoid_: Git status, live git state.

**Exit Confirmation**:
The 1.5 second window after a first press of the cancel key with an empty Composer, on an idle turn or on one whose cancel has not landed yet, during which the Mode Line reads `Press ctrl+c again to exit`, naming the key bound to cancel (Ctrl-C by default; with it unbound the window shows no prompt), and a second press of that key quits. Only the cancel key opens or confirms it, never Esc, and it does not open while a question, a Plan Review, a Subagent's approval or a Shell Draft is on screen; it does open, on a repeat of the cancel key, while a root approval's cancel has not landed. Editing the Composer or submitting closes it; the key bound to cycling the Mode does not.
_Avoid_: Double-press timer.

**Content Block**:
A renderable block of user or assistant content, such as paragraph, code, or preformatted output.
_Avoid_: Token stream.

**Rendered Content Block**:
The UI projection-only content block rendered inside an ItemCard or AnswerBlock, such as paragraph or preformatted output.
_Avoid_: Agent Content Block when the UI-derived form matters.

**Slash Command**:
Composer text with a leading `/`: a built-in or a Skill. The Client resolves the pure-UI built-ins (`/help`, `/theme`, `/mode`, `/plan`, `/agents`, `/usage`, `/context`, `/permissions`, `/auto`, `/yolo`, `/mcp`, a bare `/`, `/reload`, `/restart`, which stops the Daemon so the Client starts one from the binary at its recorded path, and `/exit`, which stops the Daemon and quits) itself and submits only text the Agent acts on (`/model`, `/clear`, `/config`, `/quit`, a Skill). `/reload` re-reads `miso.toml` (including `[providers]` and URL overrides), Modes, instruction files, skills and agent definitions for the Client and every live root, showing `Reloaded` or an error notice and keeping the old inputs when either read fails. A built-in creates no User Turn, except that `/plan <task>` submits its task.
_Avoid_: UI control, session history, prompt text.

**Command Registry**:
The shared catalog of slash-command names, aliases, and descriptions (`crates/core/src/command/`, neutral to both layers). The Client and the Agent resolve slash commands against it and the Command Picker builds its rows from it, so neither keeps its own list.
_Avoid_: Divergent command picker and dispatcher definitions.

**Picker**:
The View that draws the open picker and holds its query, selection and rows. It is set up by an open request in the UI Store. A Composer Picker leaves the keyboard with the Composer; a Modal has it while open and acts on the stores itself.
_Avoid_: Popup, dropdown.

**Composer Picker**:
A transient list under the Composer that edits the draft in place, so the Composer stays visible. The Command Picker (`/`) and the File Reference picker (`@`) are Composer Pickers.
_Avoid_: Modal.

**Modal**:
A transient surface, hosted by the Picker, that takes the Composer's place and owns the keys without editing the draft. Code and tests also call it a Modal picker. The Composer is hidden while it is open, so nothing looks ready for typing. It shows a title with an `Esc to close` hint, except when the frame leaves it a single row and it has rows to choose from, which then shows the highlighted choice in place of the title; Esc closes it and the draft returns untouched.
_Avoid_: Overlay.

**Pick**:
A row the user accepted in a Composer Picker. Highlighting or previewing a row is not, by itself, one.

**Frecency**:
How often and how recently something was picked, as one score.
_Avoid_: recents, popularity. Recent Models is separate and stays ordered by recency alone.

**Command Picker**:
The Composer Picker that lists available Slash Commands. Enter on a built-in runs it at once and leaves the draft alone, in the Client for a pure-UI built-in and by submitting it otherwise; Enter on a Skill inserts `/name ` for arguments; a typed query keeps the rows whose name matches, an exact name first, then the query at the start of a word, inside a word, and with gaps; descriptions are searched only when no name matches; frecency orders each group, and Picks lead an empty query, though `/clear`, `/quit`, `/exit`, `/restart` and `/yolo` never gain it; an unmatched query is inserted as editable text.
Tab extends the typed query to the start its best matches share, and otherwise previews a row in the draft, then each next one; Shift+Tab previews the previous one. A Skill that is the only match is accepted at once. Tab never runs a command or sends the draft.
A space after `/plan` or the name of a Skill, typed or previewed, accepts it: the Command Picker closes, so its arguments are ordinary Composer text. After or over any other built-in, a space is part of the typed query. Backspace on an empty query dismisses the Command Picker and restores the draft.
_Avoid_: Persistent menu, transcript view.

**File Reference Picker**:
The Composer Picker opened by `@` that lists Agents, then files, and inserts the chosen one as an Agent Reference or File Reference. Files are ordered by how they match the typed query, frecency orders each group, and Picks lead an empty query. Every move of the highlight previews the row in the draft; Shift+Tab previews the previous one. Tab accepts an only match, extends the typed query to the start its best matches share, and otherwise previews a row, then each next one; while files are still being scanned it only previews Agents. Over a preview, a space accepts the row, a typed character or Backspace edits the typed query, Esc puts that query back, and any other edit keeps the draft and closes the picker, which is a Pick of the row. While the draft shows the query, a space is part of it.
_Avoid_: File browser, autocomplete.

**Help Menu**:
The Modal that presents shortcut and command help. `?` and `/help` open the same surface. Esc, Enter, `q` and `?` close it.
_Avoid_: External documentation, session output.

**Model Picker**:
The Modal opened by `/model` that lists the models of every Provider Profile whose Readiness is not blocked, each by its Model ID, and sends the chosen one to the Agent. The model in force comes first, then the Recent Models, then the rest alphabetically. The Status Bar shows only the model's own name.
_Avoid_: Config editor, provider discovery, Provider Picker.

**Recent Models**:
The Model IDs last picked in the Model Picker, newest first. They outlive a run and are shared by every Miso process.
_Avoid_: Model history, favourites.

**Config Prompt**:
The prompt in the prompt band opened by `/config`, on the shared Prompt Panel like a question or permission prompt. It has five Tabs. General, Model, Permissions and Tools are forms of `field: value` rows over `miso.toml`. MCP lists the root's MCP Servers and its `.mcp.json` as published; Enter on a row shows its details with what the user can do there: reconnect, disable or enable a server, or give the Project Server Decision. In a Subagent's view it offers nothing to do. `/mcp` opens it on the MCP Tab. It replaces the Composer and has the keys while shown; Esc goes back a step, then closes it, and the draft returns untouched.
_Avoid_: Config Panel, overlay, page, preferences, settings screen.

**Trust Prompt**:
The prompt in the prompt band that asks whether the Workspace Root is trusted (Directory Trust); it opens for an undecided root at startup while a Sandbox is active, when the Sandbox turns active in a fresh or reopened root, and with `/trust`.
_Avoid_: Trust dialog, onboarding screen.

**Project Servers Prompt**:
The prompt in the prompt band that asks whether to start the MCP servers a repo's `.mcp.json` defines, listing each server's command or URL and the names it reads or sets. It comes after the Trust Prompt, opens for each root whose Daemon says the question applies, and is a Project Server Decision's question. Its answer starts or stops the servers in the running Session. Esc saves nothing, so the next Session asks again.
_Avoid_: MCP dialog, server approval.

**Update Prompt**:
The prompt in the prompt band that asks whether to install a newer release ([Self-Update](../../CONTEXT.md)): Update, Always update automatically, or Skip this version. It opens by itself only for a release known when Miso starts and only when the user has chosen to be asked; `/update` opens it for any newer release. It comes after every other prompt. Esc sends nothing, so the next launch asks again, and an answer in another Client closes it.
_Avoid_: Update dialog, upgrade notification.

**Tab**:
One of the titled parts of the Usage and Context Panel or Config Prompt, shown one at a time: usage totals, a context breakdown, a form over `miso.toml`, or the list of MCP Servers. It is not a Screen and not a Modal.
_Avoid_: Page.

**Theme Picker**:
The Modal that lets the user choose the live UI Theme. The choice is also saved as the Saved Default, unless an env var locks the theme or no config is loaded, which makes it session-only.
_Avoid_: Persistent settings screen, Agent control.

**Session Picker**:
The screen that lets the user choose which Session `miso --resume` opens, run before Miso is a Client and outside the Screen: it takes the whole terminal and shows no Session Projection. It lists the root Sessions launched from the current Launch Directory, newest first, each by its title and how long ago it was last written, with the first one selected. Enter opens the selected Session, and Esc or Ctrl-C leaves without opening one. A title too long for the terminal is cut short while its recency stays whole.
_Avoid_: Session menu, resume dialog, project picker.

## Operational Rules

- Once the Agent has disconnected nothing can answer a submission, so `/quit` exits locally. While it is connected, `/quit` exits the UI as soon as the Agent acknowledges it; the Agent's work goes on.

- The Agent List sits under the Mode Line, after a blank row: `main` first, then one Agent Row per running Subagent; rows that do not fit collapse into "+N more" and keep the highlighted row shown, or the Viewed Agent's when none is. Identity colors remain consistent across rows, picker and Viewed Agent.
- Plain Down from an empty unlocked Composer, with nothing newer to recall, gives the Agent List the keys, with the cursor on the Viewed Agent. While it has them, Up and Down move the cursor along the list (Down on the last row stays), Enter views the highlighted agent, and Enter, Up from main, typing or Esc give the keys back as under List Focus. A highlighted Subagent that finishes keeps its row until the cursor leaves it. In main, Up from the Composer still recalls Composer History, which is root-only. `/agents` reaches finished children.
- The Composer is shown while viewing a child, drawn as the root's is, with the placeholder `Message @name…` and the child's label in its top border in the child's identity color. A message goes to the Viewed Agent, the draft is the child's own and is kept per agent, and a refused message keeps its text and shows the reason. A prompt or a Modal replaces it as it does over the root.
- Esc in a child's view, with no Shell Draft open and no prompt shown, returns to the root with its own draft; in Fullscreen Mode a held view takes that Esc first. Ctrl-C clears a draft there first, then stops the Viewed Agent only, and never arms the Exit Confirmation there; a first Esc or Ctrl-C only closes an open Shell Draft.
- PgUp, or the wheel in Fullscreen Mode, holds the Transcript at the same text through new output and a resize (in a table, the same row). A held view usually follows again as soon as the end comes into view. Opening detail with a click or leaving a held view with Enter in Find keeps it held even when the whole Transcript fits. The Follow Control offers the way back even there. Closing detail at the bottom resumes following. So do Esc, a click on the Follow Control, scrolling down to the end (PgDn or the wheel, even when already there) and sending a message. Once scrolled elsewhere the view is an ordinary held view. A Subagent's view opens at its latest output. Main keeps its place while one is viewed.
- Ctrl-O switches between quiet and normal when Fullscreen Mode starts in quiet. Otherwise it switches between normal and verbose.
- In Fullscreen Mode the wheel and a click reach the Transcript whoever has the keys, a prompt included, but not under a Modal, the permissions panel or a prompt that fills the frame.
- A click anywhere on a header marked `▸` opens it. The header stays above the indented detail and shows `▾`. A click on the same header closes it.
- In quiet, the thinking time and tool count open and close independently. The open tool list shows one header per call, including repeats. Only the closed count lists failures separately. Folding the list preserves each call's open or closed state.
- In quiet and normal, a click on a tool header with an arrow toggles that call's detail. In normal, a folded run opens together and any header in the open run closes it. Opening detail holds the view at the clicked row. A double click toggles detail once and selects a word. A drag only selects.
- Select Mode holds the view and never follows while it lasts. A mouse press on the text or on the Follow Control leaves it, and entering it drops a Mouse Selection. Showing another agent or Session leaves it. Ctrl-C keeps its meaning there; every other key and paste that is not one of its own does nothing. At another width a cursor in a table goes to the start of its row, and the mark is cleared if it or the cursor was in a table.
- A following view follows on until Find has a current match or it is scrolled. Choosing or stepping to a match brings it into view and holds the view, and Find never follows once it holds it. Enter ends Find where the view stands: a held view stays held until followed again, and a following one keeps following. Another width, more or less tool detail, or a scroll can take the match out of view until the next step. Until the Daemon answers, Find counts the text drawn at the current Verbosity, including opened calls, and skips cut-off text and hidden Markdown. The Daemon counts stored text at any Verbosity, so the two counts can differ; a match not in the drawn text shows the top of its item. Turns that change or arrive after the Daemon is asked are counted by the UI as the Daemon counts. With no answer from the Daemon the count is marked partial. Esc also closes what Find opened. Its query takes the Follow Control's row. A mouse press on the text ends it where it stands, opening it drops a Mouse Selection, and showing another agent or Session ends it. Ctrl-C keeps its meaning there, as does the key that toggles Verbosity. Every other key outside Find does nothing.
- A Mouse Selection holds the view and never follows: a press that selects nothing leaves a following view following. It ends when its copy succeeds, on any key or paste the Composer gets (Esc does nothing more; Ctrl-C and the rest then act as usual), on a press elsewhere in the Transcript or on the Follow Control, under a Modal, the permissions panel or a prompt that fills the frame, and when another agent or Session is shown. Any other prompt keeps it, and so does a resize unless one of its ends is in a table, which ends it; a failed copy keeps it too.
- In Fullscreen Mode, Esc on a held view follows again and does nothing else, before it leaves the Agent List or a child's view, closes a Shell Draft or cancels work. A Modal, a Composer Picker, a Pending Prefix and a prompt keep their own Esc; Ctrl-C is not affected.
- A Subagent that finishes while not viewed leaves the rows; main's Transcript gets one line with the outcome of each finished Assignment.
- Prompts keep immutable Session ownership. A prompt replaces the Composer and has the keyboard while shown; the Composer keeps its draft and gets the keyboard back when the prompt goes. Queue simultaneous prompts by Waiting Session in the order each first had something waiting; each decision takes effect on its own. A key the prompt does not bind is dropped, never typed into the Composer.

- Retain submitted Composer text and block edits, paste, picker replacement, and duplicate submission until its matching acceptance. Send failure or correlated submission failure preserves text and unlocks editing.
- Insert session-scoped restored User Item text in original order before any newer draft, separated by blank lines. Deduplicate by Session ID and Turn ID, and buffer restoration while submission acknowledgment is pending. Acknowledge restoration only after insertion; the resulting Composer text is then an ordinary unsaved draft.
- Ctrl-C clears the draft before it cancels active work; Esc cancels the work and leaves the draft. While a cancel has not landed, a further Ctrl-C opens the Exit Confirmation, so work that never settles cannot keep Miso open. A drawn root approval's Ctrl-C cancel counts the same way; an Esc there does not, so Esc then Ctrl-C cancels twice.
- Pending submission and File Reference preparation count as active work for Ctrl-C, and the text they hold is not a draft to clear. Show `Reading files...` during materialization, including preparation continuing after a Provider error.
- The Checklist view is local UI state. Resume, clearing, and approval
  start the Focus View; unrelated Session changes preserve it. Neither view edits Todos or changes Composer
  typing, paste, arrow-key, or Esc behavior.

## Diagram

### UI Rendering Flow

```mermaid
flowchart TD
    Session[Session]
    SessionProjection[Session Projection]
    Transcript[Transcript]
    Composer[Composer]
    Status[Status]
    Viewport[Viewport]

    Session --> SessionProjection
    SessionProjection --> Transcript
    Transcript --> Viewport
    Composer --> Viewport
    Status --> Viewport
```

## Example Dialogue

Developer: "Does the UI own the conversation state?"

Domain expert: "No. The UI renders a `Session Projection`; the `Agent` owns the `Session`."

Developer: "What stays visible after Miso exits?"

Domain expert: "The exit summary, under the root's whole Transcript when `flush_on_exit` is on."
