//! Stores: shared, typed state the UI's Components read through Selectors.

pub mod agent;
pub mod composer;
pub mod screen;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod turn;
pub mod ui;

pub use agent::AgentStore;
pub use composer::ComposerStore;
pub use ui::UiStore;

use std::cell::{Ref, RefCell, RefMut};
use std::rc::Rc;

/// A cheap-to-clone handle to one store (or other shared UI state), held by the Runtime and by each
/// Component that selects from it. The UI runs on one thread, so a borrow is never contended; a
/// borrow must not be held across a call that borrows the same handle again.
#[derive(Debug)]
pub struct Shared<S>(Rc<RefCell<S>>);

impl<S> Shared<S> {
    pub fn new(state: S) -> Self {
        Self(Rc::new(RefCell::new(state)))
    }

    pub fn borrow(&self) -> Ref<'_, S> {
        self.0.borrow()
    }

    pub fn borrow_mut(&self) -> RefMut<'_, S> {
        self.0.borrow_mut()
    }
}

impl<S> Clone for Shared<S> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<S: Default> Default for Shared<S> {
    fn default() -> Self {
        Self::new(S::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_one_state() {
        let a = Shared::new(1);
        let b = a.clone();
        *a.borrow_mut() += 1;
        assert_eq!(*b.borrow(), 2);
    }
}
