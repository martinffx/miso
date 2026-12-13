//! Cheap change detection for immutable values: `Same` says whether two values are the same one.

use std::sync::Arc;

/// Whether two values are the same value, judged without a deep comparison: shared allocations
/// by pointer, small values by `==`. `same` may say "changed" for values that are equal, but it
/// never says "same" for values that differ, so a caller can skip work when it returns true.
pub trait Same {
    fn same(&self, other: &Self) -> bool;
}

/// Pointer equality means "same value" only when the pointee is never mutated in place once
/// shared; an interior-mutable pointee (Mutex, atomics) must not sit behind an `Arc` compared here.
impl<T: ?Sized> Same for Arc<T> {
    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(self, other)
    }
}

impl<T: Same> Same for Option<T> {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        }
    }
}

impl<A: Same, B: Same> Same for (A, B) {
    fn same(&self, other: &Self) -> bool {
        self.0.same(&other.0) && self.1.same(&other.1)
    }
}

macro_rules! same_by_eq {
    ($($ty:ty),*) => {
        $(impl $crate::identity::Same for $ty {
            fn same(&self, other: &Self) -> bool {
                self == other
            }
        })*
    };
}

pub(crate) use same_by_eq;

same_by_eq!(bool, u16, u64, usize, String, str, uuid::Uuid);

/// Whether two vectors are the same: one allocation, or both small enough to be stored inline
/// (where `Vector::ptr_eq` is always false) with equal length and every pair accepted by `eq`.
pub(crate) fn same_vec_by<T: Clone>(
    a: &imbl::Vector<T>,
    b: &imbl::Vector<T>,
    eq: impl Fn(&T, &T) -> bool,
) -> bool {
    a.ptr_eq(b)
        || (a.is_inline()
            && b.is_inline()
            && a.len() == b.len()
            && a.iter().zip(b.iter()).all(|(x, y)| eq(x, y)))
}

/// [`same_vec_by`] with `==` as the element comparison.
pub(crate) fn same_vec<T: Clone + PartialEq>(a: &imbl::Vector<T>, b: &imbl::Vector<T>) -> bool {
    same_vec_by(a, b, T::eq)
}

/// Whether two maps are the same: one allocation, or both empty.
pub(crate) fn same_map<K, V>(a: &imbl::HashMap<K, V>, b: &imbl::HashMap<K, V>) -> bool
where
    K: Clone,
    V: Clone,
{
    a.ptr_eq(b) || (a.is_empty() && b.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arcs_are_same_only_when_they_share_an_allocation() {
        let a: Arc<str> = Arc::from("x");
        assert!(a.same(&a.clone()));
        assert!(!a.same(&Arc::from("x")));
    }

    #[test]
    fn options_and_tuples_compare_their_parts() {
        let a: Arc<str> = Arc::from("x");
        assert!(Some(a.clone()).same(&Some(a.clone())));
        assert!(!Some(a.clone()).same(&None));
        assert!(None::<Arc<str>>.same(&None));
        assert!((1u64, a.clone()).same(&(1, a.clone())));
        assert!(!(1u64, a.clone()).same(&(2, a)));
    }

    #[test]
    fn inline_vectors_compare_by_element_and_large_ones_by_allocation() {
        let eq = |x: &u32, y: &u32| x == y;
        let small: imbl::Vector<u32> = (0..3).collect();
        assert!(same_vec_by(&small, &(0..3).collect(), eq));
        assert!(!same_vec_by(&small, &(0..4).collect(), eq));
        assert!(!same_vec_by(&small, &[0, 1, 9].into_iter().collect(), eq));

        let large: imbl::Vector<u32> = (0..1000).collect();
        assert!(same_vec_by(&large, &large.clone(), eq));
        assert!(!same_vec_by(&large, &(0..1000).collect(), eq));
    }

    #[test]
    fn maps_are_same_when_shared_or_both_empty() {
        let full: imbl::HashMap<u32, u32> = [(1, 1)].into_iter().collect();
        assert!(same_map(&full, &full.clone()));
        assert!(same_map(
            &imbl::HashMap::<u32, u32>::new(),
            &imbl::HashMap::new()
        ));
        assert!(!same_map(&full, &[(1, 1)].into_iter().collect()));
    }
}
