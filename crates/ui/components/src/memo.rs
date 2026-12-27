//! `Memo`: the `useMemo` primitive. It caches one computed value and recomputes only when its dependencies change.

use miso_core::identity::Same;

/// A cached value keyed by dependencies. A false "changed" only wastes a recompute; a false "same" never occurs
/// because `Same` is conservative.
pub struct Memo<D: Same, T> {
    cached: Option<(D, T)>,
}

impl<D: Same, T> Memo<D, T> {
    pub fn new() -> Self {
        Self { cached: None }
    }

    /// Returns the value for `deps`, calling `compute` only on the first call or when `deps` are not `Same`
    /// as the deps of the previous call.
    pub fn get(&mut self, deps: D, compute: impl FnOnce(&D) -> T) -> &T {
        let fresh = matches!(&self.cached, Some((last, _)) if last.same(&deps));
        if !fresh {
            let value = compute(&deps);
            self.cached = Some((deps, value));
        }
        match &self.cached {
            Some((_, value)) => value,
            None => unreachable!("cached was just filled"),
        }
    }

    /// The value as last computed; none before the first [`Memo::get`].
    pub fn cached(&self) -> Option<&T> {
        self.cached.as_ref().map(|(_, value)| value)
    }
}

impl<D: Same, T> Default for Memo<D, T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn first_call_computes() {
        let mut memo = Memo::new();
        assert_eq!(memo.cached(), None);
        let mut calls = 0;
        let v = *memo.get(Arc::new(1), |d| {
            calls += 1;
            **d + 10
        });
        assert_eq!((v, calls), (11, 1));
        assert_eq!(memo.cached(), Some(&11));
    }

    #[test]
    fn same_deps_do_not_recompute() {
        let mut memo = Memo::new();
        let deps = Arc::new(1);
        let mut calls = 0;
        for _ in 0..3 {
            memo.get(Arc::clone(&deps), |d| {
                calls += 1;
                **d
            });
        }
        assert_eq!(calls, 1);
    }

    #[test]
    fn changed_deps_recompute_with_new_value() {
        let mut memo = Memo::new();
        let mut calls = 0;
        let mut run = |memo: &mut Memo<Arc<i32>, i32>, deps: Arc<i32>| {
            *memo.get(deps, |d| {
                calls += 1;
                **d * 2
            })
        };
        let a = Arc::new(1);
        assert_eq!(run(&mut memo, Arc::clone(&a)), 2);
        assert_eq!(run(&mut memo, Arc::new(1)), 2); // equal value, different pointer: not Same
        assert_eq!(run(&mut memo, Arc::new(5)), 10);
        assert_eq!(calls, 3);
    }
}
