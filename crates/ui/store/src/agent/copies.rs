//! What the UI holds of each Subagent's Session, beside the root: a change to one leaves the root
//! as it was.

use miso_core::identity::{Same, same_vec_by};
use miso_core::types::Excerpt;
use uuid::Uuid;

/// The latest Session of each Subagent held, in the order they were first held, so a clone is
/// cheap to pin and two compare with `Same`.
#[derive(Debug, Clone, Default)]
pub struct Copies(imbl::Vector<Excerpt>);

impl Same for Copies {
    fn same(&self, other: &Self) -> bool {
        same_vec_by(&self.0, &other.0, Same::same)
    }
}

impl Copies {
    pub fn get(&self, id: Uuid) -> Option<&Excerpt> {
        self.0.iter().find(|held| held.id() == id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Excerpt> {
        self.0.iter()
    }

    /// Holds the latest Session of a Subagent; one that is not delegated is ignored. An
    /// Assignment never goes back to running once settled, so a late running version of that
    /// Assignment, or of an earlier one, is dropped. The Subagent's next Assignment is not: it
    /// replaces the settled copy.
    pub(crate) fn put(&mut self, child: Excerpt) {
        let Some(delegation) = child.delegation() else {
            return;
        };
        match self.0.iter().position(|held| held.id() == child.id()) {
            Some(index) => {
                let stale = self.0[index].delegation().is_some_and(|held| {
                    held.is_settled()
                        && !delegation.is_settled()
                        && delegation.assignment_number() <= held.assignment_number()
                });
                // A copy that is the same as the held one keeps the held pointer.
                if !stale && !self.0[index].same(&child) {
                    self.0[index] = child;
                }
            }
            None => self.0.push_back(child),
        }
    }

    /// Forgets the copy of `id`, which nothing follows any more.
    pub(crate) fn remove(&mut self, id: Uuid) {
        if let Some(index) = self.0.iter().position(|held| held.id() == id) {
            self.0.remove(index);
        }
    }
}

#[cfg(test)]
mod tests;
