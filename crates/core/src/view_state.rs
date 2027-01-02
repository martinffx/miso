//! Plain values the UI's stores and drawing code both read.

use crate::types::{ItemId, TurnId};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How much of the Agent's work the Transcript shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verbosity {
    /// Fullscreen Mode summarises thoughts and tool calls.
    Quiet,
    /// Tool cards and delegated results show their header line only.
    #[default]
    Normal,
    /// Tool cards and delegated results also show their body.
    Verbose,
}

impl Verbosity {
    pub const ALL: [Self; 3] = [Self::Quiet, Self::Normal, Self::Verbose];

    /// The `verbosity` value in `miso.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Normal => "normal",
            Self::Verbose => "verbose",
        }
    }
}

/// The shape of the text cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorShape {
    /// The whole cell.
    #[default]
    Block,
    /// A thin vertical line before the character.
    Bar,
    /// A line under the character.
    Underline,
}

impl CursorShape {
    pub const ALL: [Self; 3] = [Self::Block, Self::Bar, Self::Underline];

    /// The `cursor` value in `miso.toml`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Bar => "bar",
            Self::Underline => "underline",
        }
    }
}

/// How the text cursor looks: the `cursor` and `cursor_blink` settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorStyle {
    pub shape: CursorShape,
    pub blink: bool,
}

impl Default for CursorStyle {
    fn default() -> Self {
        Self {
            shape: CursorShape::default(),
            blink: true,
        }
    }
}

/// The Agent Row that the Agent List's cursor highlights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListCursor {
    Main,
    Child(Uuid),
}

impl ListCursor {
    /// The row of `agent`, `None` being main.
    pub fn on(agent: Option<Uuid>) -> Self {
        agent.map_or(Self::Main, Self::Child)
    }

    /// The highlighted child, `None` for main.
    pub fn child(self) -> Option<Uuid> {
        match self {
            Self::Main => None,
            Self::Child(id) => Some(id),
        }
    }
}

crate::identity::same_by_eq!(ListCursor);

pub const EXIT_CONFIRMATION_WINDOW: Duration = Duration::from_millis(1500);

/// The window after a first Ctrl-C on an idle, empty Composer in which a
/// second Ctrl-C quits. It is armed on one draft: any other draft cancels it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ExitConfirmation {
    #[default]
    Disarmed,
    Armed {
        until: Instant,
        draft: Arc<str>,
    },
}

impl ExitConfirmation {
    pub fn arm(&mut self, now: Instant, draft: Arc<str>) {
        *self = Self::Armed {
            until: now + EXIT_CONFIRMATION_WINDOW,
            draft,
        };
    }

    /// Armed at `now` and `draft` is the very draft it was armed on.
    pub fn is_armed_on(&self, now: Instant, draft: &Arc<str>) -> bool {
        matches!(self, Self::Armed { until, draft: armed_on }
            if now < *until && Arc::ptr_eq(armed_on, draft))
    }
}

/// How a copy ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyOutcome {
    /// The system's clipboard has the text.
    Copied,
    /// Only the terminal, or tmux, was given it, and neither says whether it took it.
    SentToTerminal,
    /// Nothing was given the text, for this reason.
    Failed(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Position {
    /// The newest rows show, and new output moves the view.
    #[default]
    Latest,
    /// The text at the anchor stays at the top, whatever arrives.
    Reading(Anchor),
}

/// The text at the top of a view, named so that it is found again after the Session or the width
/// changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    pub entry: EntryKey,
    /// Whether delivery could still move the entry behind later turns.
    pub movable: bool,
    pub place: Place,
    pub neighbour: Option<Neighbour>,
}

/// The entry that says where an anchor was, if its own moves away or is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Neighbour {
    /// The entry after it, which is held instead.
    Next(EntryKey),
    /// The entry before a movable one that nothing else follows; what follows it is held instead.
    Previous(EntryKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKey {
    /// The startup banner, the root's first entry.
    Banner,
    /// A Subagent's Delegated Assignment.
    Assignment,
    Turn {
        turn: TurnId,
        /// The block's first Item; `None` for a block that stands for its whole turn.
        item: Option<ItemId>,
    },
    /// A quiet summary, distinct from the first Item it covers.
    WorkGroup { turn: TurnId, first: ItemId },
    /// A Subagent's error.
    Error,
    /// The line that stands where turns are not held, before this turn.
    Gap(TurnId),
}

impl EntryKey {
    /// The turn the entry is part of, if it is part of one.
    pub fn turn(self) -> Option<TurnId> {
        match self {
            Self::Turn { turn, .. } | Self::WorkGroup { turn, .. } => Some(turn),
            Self::Banner | Self::Assignment | Self::Error | Self::Gap(_) => None,
        }
    }
}

/// How the load of the turns missing at one place has got on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EdgeLoad {
    Loading,
    /// With the reason. It is tried again on the next scroll.
    Failed(Arc<str>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// The blank row above the entry.
    Above,
    /// This many rows above the entry: where turns not held yet belong, which load above it.
    Before(usize),
    /// A line's number and the characters from where that number starts: lines cut to the width
    /// change length with it, so an offset into the whole entry would slide. Not a byte, because
    /// a running thought's pulse changes the line's bytes but not its characters.
    Text { line: usize, character: usize },
    /// A character of a table row, counted over all the lines it is drawn in at `width`. Another
    /// width draws the row in other lines, and there this is the row's start.
    TableRow {
        row: usize,
        character: usize,
        width: u16,
    },
}
