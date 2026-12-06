//! Log lines tagged with the process's role and pid, so `miso.log` can be read when a TUI and
//! the Daemon write to it at once.

use std::fmt;

use tracing::{Event, Subscriber};
use tracing_subscriber::fmt::format::{Format, Writer};
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::registry::LookupSpan;

/// The default line format, behind `role=<role> pid=<pid>`.
pub struct Tagged {
    role: &'static str,
    pid: u32,
    inner: Format,
}

impl Tagged {
    pub fn new(role: &'static str) -> Self {
        Self {
            role,
            pid: std::process::id(),
            inner: Format::default(),
        }
    }
}

impl<S, N> FormatEvent<S, N> for Tagged
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        write!(writer, "role={} pid={} ", self.role, self.pid)?;
        self.inner.format_event(ctx, writer, event)
    }
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::{Arc, Mutex};

    use super::*;
    use tracing_subscriber::fmt::MakeWriter;

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Buffer {
        type Writer = Buffer;
        fn make_writer(&'a self) -> Buffer {
            self.clone()
        }
    }

    #[test]
    fn a_line_starts_with_the_role_and_pid() {
        let buffer = Buffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(buffer.clone())
            .with_ansi(false)
            .event_format(Tagged::new("daemon"))
            .finish();
        tracing::subscriber::with_default(subscriber, || tracing::info!("listening"));

        let line = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
        let prefix = format!("role=daemon pid={} ", std::process::id());
        assert!(line.starts_with(&prefix), "{line}");
        assert!(line.contains("listening"), "{line}");
    }
}
