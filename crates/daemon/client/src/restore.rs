//! What a reload of a Session loses and a Client asks for again. A reloaded root opens in the
//! configured Mode unless it has work to continue, and one with no turns logs no Model. What the
//! Client showed is asked for again only over what the reload gave: a Mode logged or picked since
//! was set on purpose.

use miso_core::config::ModelId;
use miso_core::session_log::stored_model;
use miso_core::types::Session;

/// Whether the Mode a Client showed, `shown`, with `logged` the one the Session had logged then,
/// is to be asked for again on `root`.
pub fn reload_lost_mode(root: &Session, shown: &str, logged: Option<&str>) -> bool {
    let given = root.live().mode();
    // A root whose loop has not yet said its Mode is about to open in the configured one.
    let reloaded = given.is_empty()
        || root
            .live()
            .config()
            .is_none_or(|config| given == config.saved.mode);
    given != shown && reloaded && root.logged_mode() == logged && !root.has_work_to_continue()
}

/// Whether the Model a Client showed for a Session with no turns is to be asked for again. Only
/// over the configured one, which is what a reload gives.
pub fn reload_lost_model(root: &Session, shown: &ModelId) -> bool {
    let given = stored_model(root);
    given != Some(shown)
        && root.is_root_without_turns()
        && root
            .live()
            .config()
            .is_none_or(|config| given.is_some_and(|given| *given == config.effective_model()))
}
