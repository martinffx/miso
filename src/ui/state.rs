use std::time::Instant;

#[derive(Debug, Default)]
pub struct State {
    pub composer: Composer,
    pub status: StatusLine,
    pub turn: Turn,
    pub stream: Option<StreamBuf>,
    pub last_interrupt: Option<Instant>,
    pub tick_count: usize,
    pub kbd_enhanced: bool,
}

#[derive(Debug, Default)]
pub struct Composer {
    pub buffer: String,
    pub cursor: (usize, usize),
    pub kill_ring: Vec<String>,
    pub scroll_offset: usize,
}

#[derive(Debug, Default)]
pub struct StatusLine {
    pub mode: StatusMode,
    pub message: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum StatusMode {
    #[default]
    Idle,
    InFlight,
    Error,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum Turn {
    #[default]
    Idle,
    Streaming {
        source: TurnSource,
    },
    AwaitingApproval {
        call: ToolCall,
        id: CallId,
    },
    RunningTool {
        call: ToolCall,
        id: CallId,
    },
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum TurnSource {
    #[default]
    User,
    Tool,
}

#[derive(Debug, Default)]
pub struct StreamBuf {
    pub raw: String,
    pub committed_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CallId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
}
