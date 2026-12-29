//! Where a run writes, and how its answer is written.

use std::io::{self, Write};

use miso_core::text::sanitize_terminal_text;

/// Where a run writes.
pub struct Output<O, E> {
    pub stdout: O,
    /// A terminal gets the answer without control characters; anything else exactly as written.
    pub stdout_is_terminal: bool,
    pub stderr: E,
}

/// Writes `answer`, the only thing that goes to stdout.
pub(crate) fn print_answer(
    mut stdout: impl Write,
    is_terminal: bool,
    answer: &str,
) -> Result<(), String> {
    let written = if is_terminal {
        // The sanitizer turns tabs into spaces, so it is given what lies between them.
        let lines: Vec<_> = answer.split('\t').map(sanitize_terminal_text).collect();
        let answer = lines.join("\t");
        // The resume line must not join the answer's last line on the terminal.
        let end = if answer.ends_with('\n') { "" } else { "\n" };
        write!(stdout, "{answer}{end}")
    } else {
        stdout.write_all(answer.as_bytes())
    };
    match written.and_then(|()| stdout.flush()) {
        // Whoever read it has seen enough, as with `| head -1`.
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        written => written.map_err(|error| format!("could not write the answer: {error}")),
    }
}
