use miso_core::shell::ShellOutputChunk;
use miso_core::types::{ItemId, ToolItemStatus, TurnId};
use ratatui::text::Line;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

pub(crate) type RenderedLine = Line<'static>;

pub use miso_core::view_state::Verbosity;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RenderedSession {
    /// The delegation banner, then one segment per turn. A turn's segment is shared with the
    /// turn render cache, so an unchanged turn is never copied.
    pub(super) segments: Vec<Arc<[RenderedLine]>>,
    len: usize,
    pub stable_line_count: usize,
    /// Where `stable_line_count` ends in the session, independent of width.
    /// `None` when nothing is stable.
    pub boundary: Option<CommitBoundary>,
}

// No caller asks a rendering whether it is empty.
#[allow(clippy::len_without_is_empty)]
impl RenderedSession {
    pub(super) fn push_segment(&mut self, segment: Arc<[RenderedLine]>) {
        if !segment.is_empty() {
            self.len += segment.len();
            self.segments.push(segment);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_lines(lines: Vec<RenderedLine>) -> Self {
        let mut rendered = Self::default();
        rendered.push_segment(lines.into());
        rendered
    }

    /// The shared per-turn segments, to tell whether a render reused a turn.
    #[cfg(any(test, feature = "test-support"))]
    pub fn segments(&self) -> &[Arc<[RenderedLine]>] {
        &self.segments
    }

    /// The number of rendered lines in the session.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Copies the lines in `range`, clamped to the session.
    pub fn range(&self, range: Range<usize>) -> Vec<RenderedLine> {
        let end = range.end.min(self.len);
        let mut out = Vec::with_capacity(end.saturating_sub(range.start));
        let mut offset = 0;
        for segment in &self.segments {
            let segment_end = offset + segment.len();
            let from = range.start.max(offset);
            let to = end.min(segment_end);
            if from < to {
                out.extend_from_slice(&segment[from - offset..to - offset]);
            }
            offset = segment_end;
            if offset >= end {
                break;
            }
        }
        out
    }

    /// Copies the last `n` lines.
    pub(crate) fn tail(&self, n: usize) -> Vec<RenderedLine> {
        self.range(self.len.saturating_sub(n)..self.len)
    }

    /// Copies every line.
    #[cfg(any(test, feature = "test-support"))]
    pub fn to_vec(&self) -> Vec<RenderedLine> {
        self.range(0..self.len)
    }
}

/// The width-independent end of the stable (committable) prefix of a session
/// projection. Everything before it belongs to a turn that can no longer be
/// removed, moved or rewritten (done user turns, accepted delegated results,
/// finalized assistant turns, terminal item cards), so it can be located in the
/// live session and re-measured at any width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitBoundary {
    /// The delegated-assignment banner.
    Banner,
    /// The end of projected block `block` of turn `turn` (0 for user and
    /// delegated-result turns). For a streaming Answer, `answer_lines` is the
    /// number of complete logical lines of its response text that are stable.
    Block {
        turn: usize,
        block: usize,
        answer_lines: Option<usize>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LineCommitPlan {
    pub newly_committed: Vec<Line<'static>>,
    pub next_committed_line_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RenderBlock {
    UserBlock(UserBlock),
    ItemCard(ItemCard),
    AnswerBlock(AnswerBlock),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UserBlock {
    /// One text per message, each drawn behind its own `>`. One block holds them all, as User
    /// Items have no id and a second block would share the turn's scroll anchor.
    pub(crate) texts: Vec<String>,
    pub(crate) state: UserBlockState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UserBlockState {
    Sent,
    /// A User Turn still queued for the Provider (Pending, Ready or Submitting) is drawn dimmed,
    /// the last one with a hint under it.
    Queued(Option<QueueHint>),
}

/// How the last queued message waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum QueueHint {
    Queued,
    /// The named key sends it now.
    SendNow(Arc<str>),
    Sending,
}

/// The queued User Turn the hint belongs under, and what it says. It depends on more than that
/// turn, so a kept rendering compares it too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastQueued {
    pub(crate) turn: TurnId,
    pub(crate) hint: QueueHint,
}

impl LastQueued {
    pub(crate) fn is_under(&self, turn: TurnId) -> bool {
        self.turn == turn
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ItemCard {
    pub(crate) marker: CardMarker,
    pub(crate) kind: ItemKind,
    pub(crate) title: String,
    pub(crate) summary: Option<String>,
    pub(crate) badge: Option<BadgeRender>,
    pub(crate) body: Vec<RenderedContentBlock>,
    /// The output of a running shell call, drawn under its header in normal and verbose.
    pub(crate) tail: Option<ShellTail>,
    /// Whether `body` is drawn in `Verbosity::Normal` too: the user's own delegated message.
    pub(crate) body_in_normal: bool,
    pub(crate) repeat: Repeat,
}

/// The glyph that opens a card's header line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CardMarker {
    /// `⏺`: a tool call of the model.
    #[default]
    Item,
    /// `>`: a call the user made.
    User,
}

/// The running shell call's last lines, how many came before them, and how long it has run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ShellTail {
    pub(crate) lines: Vec<String>,
    pub(crate) earlier_lines: usize,
    /// Whole seconds since the command started; `None` when there is no clock to count from.
    pub(crate) elapsed_secs: Option<u64>,
}

/// What a running tool has shown so far: its capped output chunks, and for a shell call how many
/// lines it wrote in all and how long it has run.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveOutput {
    pub(crate) chunks: Vec<ShellOutputChunk>,
    /// Every line the command wrote, including the ones the cap dropped from `chunks`.
    pub(crate) total_lines: Option<usize>,
    pub(crate) elapsed_secs: Option<u64>,
}

impl From<Vec<ShellOutputChunk>> for LiveOutput {
    fn from(chunks: Vec<ShellOutputChunk>) -> Self {
        Self {
            chunks,
            ..Self::default()
        }
    }
}

/// Where a card sits in a run of identical consecutive calls. Normal Mode draws the run as one
/// line; Verbose Mode ignores it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum Repeat {
    #[default]
    Single,
    /// An identical call follows, so the run's last card draws for it.
    Folded,
    /// Ends a run of `count` (at least 2) calls; `tone` is the worst status among them.
    Last { count: usize, tone: BadgeTone },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AnswerBlock {
    pub(crate) blocks: Vec<RenderedContentBlock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ItemKind {
    Thinking,
    Question,
    Shell,
    Search,
    Read,
    Write,
    Edit,
    Web,
    Docs,
    Git,
    Permission,
    Error,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BadgeTone {
    Ok,
    Warn,
    Bad,
    Info,
    #[cfg(test)]
    Edit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BadgeRender {
    pub(crate) text: String,
    pub(crate) tone: BadgeTone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RenderedContentBlock {
    Paragraph(ParagraphBlock),
    Pre(PreBlock),
    /// A file diff, drawn whole: the card's line limit does not cut it.
    Diff(PreBlock),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParagraphBlock {
    pub(crate) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreBlock {
    pub(crate) lines: Vec<RenderedPreLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RenderedPreLineKind {
    Add,
    Delete,
    Hunk,
    #[default]
    Context,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenderedPreLine {
    pub(crate) text: String,
    pub(crate) kind: RenderedPreLineKind,
}

/// A single projected assistant block, paired with how it behaves while its
/// turn is still streaming. See [`AssistantBlockStreaming`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProjectedAssistantBlock {
    /// The first Item it draws.
    pub(super) item: ItemId,
    /// What this block contributes to a quiet Work Group, before repeats are folded.
    pub(super) work: Option<Work>,
    pub(super) block: RenderBlock,
    pub(super) streaming: AssistantBlockStreaming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Work {
    Thinking { since: Option<SystemTime> },
    Thought { elapsed: Option<Duration> },
    Call(ToolItemStatus),
}

/// How a projected assistant block behaves while its turn is still
/// streaming. `Answer` (streamed model prose) carries its own text alongside
/// the rendered block so the stable-prefix logic can measure completed lines
/// directly, and is never judged by `stable_while_streaming` — only one of
/// the two ever applied, so folding them into one field per variant removes
/// the possibility of setting both (or neither).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum AssistantBlockStreaming {
    Answer { response_text: String },
    ItemCard { stable_while_streaming: bool },
}

impl ItemKind {
    pub(super) fn from_tool_name(name: &str) -> Self {
        let normalized = name.trim().to_ascii_lowercase();

        if normalized == "bash"
            || normalized == "shell"
            || normalized.starts_with("bash_")
            || normalized.starts_with("shell_")
        {
            Self::Shell
        } else if normalized.starts_with("search") || normalized.starts_with("grep") {
            Self::Search
        } else if normalized.starts_with("read") || normalized.starts_with("view") {
            Self::Read
        } else if normalized.starts_with("write") {
            Self::Write
        } else if normalized.starts_with("edit") || normalized.starts_with("apply_patch") {
            Self::Edit
        } else if normalized.starts_with("web") || normalized.starts_with("fetch") {
            Self::Web
        } else if normalized.starts_with("docs") || normalized.starts_with("context7") {
            Self::Docs
        } else if normalized.starts_with("git") {
            Self::Git
        } else if normalized.starts_with("permission") || normalized.starts_with("approve") {
            Self::Permission
        } else if normalized.starts_with("error") {
            Self::Error
        } else {
            Self::Unknown
        }
    }
}

impl BadgeRender {
    pub(super) fn new(text: impl Into<String>, tone: BadgeTone) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }

    pub(super) fn from_tool(tool: &miso_core::types::ToolItem) -> Self {
        if tool.is_reviewing() {
            Self::new("reviewing…", BadgeTone::Info)
        } else {
            Self::from_status(tool.status())
        }
    }

    pub(super) fn from_status(status: ToolItemStatus) -> Self {
        match status {
            ToolItemStatus::Pending => Self::new("pending", BadgeTone::Warn),
            ToolItemStatus::AwaitingApproval => Self::new("awaiting approval", BadgeTone::Warn),
            ToolItemStatus::Approved => Self::new("approved", BadgeTone::Info),
            ToolItemStatus::Running => Self::new("running", BadgeTone::Info),
            ToolItemStatus::Completed => Self::new("completed", BadgeTone::Ok),
            ToolItemStatus::Failed => Self::new("failed", BadgeTone::Bad),
            ToolItemStatus::Cancelled => Self::new("cancelled", BadgeTone::Warn),
            ToolItemStatus::Denied => Self::new("denied", BadgeTone::Warn),
            ToolItemStatus::Interrupted => Self::new("interrupted", BadgeTone::Warn),
        }
    }
}

impl RenderedPreLineKind {
    pub(super) fn from_line(line: &str, classify_diff_lines: bool) -> Self {
        if !classify_diff_lines {
            Self::Context
        } else if line.starts_with('+') {
            Self::Add
        } else if line.starts_with('-') {
            Self::Delete
        } else if line.starts_with("@@ ") {
            Self::Hunk
        } else {
            Self::Context
        }
    }
}
