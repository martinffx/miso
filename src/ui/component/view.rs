//! `View` and `Component<V>`: typed props in, a frame out, with `update` skipped when props are unchanged.

use crate::identity::Same;
use ratatui::{Frame, layout::Rect};

/// Something that draws itself from typed props.
pub trait View {
    type Props: Clone + Same;

    /// Absorb changed props: recompute derived state and caches. Called only when the props changed.
    fn update(&mut self, props: &Self::Props);

    /// Draw into `area`. Takes `&mut self` so a view can keep render caches.
    fn render(&mut self, area: Rect, frame: &mut Frame);
}

/// A view together with the last props it was given.
pub struct Component<V: View> {
    view: V,
    props: Option<V::Props>,
}

impl<V: View> Component<V> {
    pub fn new(view: V) -> Self {
        Self { view, props: None }
    }

    /// Hand the view new props. Returns whether `update` ran: always for the first props, afterwards only
    /// when the props are not `same` as the last ones.
    pub fn set_props(&mut self, props: V::Props) -> bool {
        if self.props.as_ref().is_some_and(|last| props.same(last)) {
            return false;
        }
        self.view.update(&props);
        self.props = Some(props);
        true
    }

    pub fn draw(&mut self, area: Rect, frame: &mut Frame) {
        self.view.render(area, frame);
    }

    /// The concrete view, so layout can ask it questions such as its desired height.
    pub fn view(&self) -> &V {
        &self.view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Counting {
        updates: Vec<u64>,
    }

    impl View for Counting {
        type Props = u64;

        fn update(&mut self, props: &u64) {
            self.updates.push(*props);
        }

        fn render(&mut self, _area: Rect, _frame: &mut Frame) {}
    }

    fn component() -> Component<Counting> {
        Component::new(Counting { updates: vec![] })
    }

    #[test]
    fn first_props_always_update() {
        let mut c = component();
        assert!(c.set_props(0));
        assert_eq!(c.view().updates, [0]);
    }

    #[test]
    fn same_props_skip_update() {
        let mut c = component();
        c.set_props(7);
        assert!(!c.set_props(7));
        assert_eq!(c.view().updates, [7]);
    }

    #[test]
    fn changed_props_update_once() {
        let mut c = component();
        c.set_props(1);
        assert!(c.set_props(2));
        assert!(!c.set_props(2));
        assert_eq!(c.view().updates, [1, 2]);
    }
}
