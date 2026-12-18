//! Process-wide log filter reloading for `/reload`.

use std::sync::OnceLock;

type Reload = Box<dyn Fn(&str) + Send + Sync>;

static RELOAD: OnceLock<Reload> = OnceLock::new();

/// Registers how the process's tracing filter is replaced. Called once at startup; tests without
/// a subscriber leave it unset.
pub fn set_reload_filter(reload: impl Fn(&str) + Send + Sync + 'static) {
    let _ = RELOAD.set(Box::new(reload));
}

/// Replaces the process's tracing filter with `filter`; a no-op when no subscriber was installed.
pub fn reload_filter(filter: &str) {
    if let Some(reload) = RELOAD.get() {
        reload(filter);
    }
}
