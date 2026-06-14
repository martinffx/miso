#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Commands,
    Help,
    Models,
    Themes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerItem {
    pub value: String,
    pub label: String,
    pub description: String,
    pub current: bool,
}

impl PickerItem {
    pub fn new(
        value: impl Into<String>,
        label: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            description: description.into(),
            current: false,
        }
    }

    pub fn current(mut self, current: bool) -> Self {
        self.current = current;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerState {
    kind: PickerKind,
    query: String,
    selected: usize,
    items: Vec<PickerItem>,
}

impl PickerState {
    pub fn new(kind: PickerKind, items: Vec<PickerItem>) -> Self {
        Self {
            kind,
            query: String::new(),
            selected: 0,
            items,
        }
    }

    pub fn kind(&self) -> PickerKind {
        self.kind
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn visible_items(&self) -> Vec<&PickerItem> {
        let query = self.query.trim().to_ascii_lowercase();
        self.items
            .iter()
            .filter(|item| {
                query.is_empty()
                    || item.value.to_ascii_lowercase().contains(&query)
                    || item.label.to_ascii_lowercase().contains(&query)
                    || item.description.to_ascii_lowercase().contains(&query)
            })
            .collect()
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
        self.selected = 0;
    }

    pub fn append_query(&mut self, ch: char) {
        self.query.push(ch);
        self.selected = 0;
    }

    pub fn pop_query(&mut self) {
        self.query.pop();
        self.selected = 0;
    }

    pub fn select_next(&mut self) {
        let visible_len = self.visible_items().len();
        if visible_len == 0 {
            self.selected = 0;
            return;
        }

        self.selected = (self.selected + 1) % visible_len;
    }

    pub fn select_previous(&mut self) {
        let visible_len = self.visible_items().len();
        if visible_len == 0 {
            self.selected = 0;
            return;
        }

        self.selected = if self.selected == 0 {
            visible_len - 1
        } else {
            self.selected - 1
        };
    }

    pub fn reset(&mut self) {
        self.query.clear();
        self.selected = 0;
    }

    pub fn selected_item(&self) -> Option<&PickerItem> {
        self.visible_items().get(self.selected).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<PickerItem> {
        vec![
            PickerItem::new("help", "/help", "Show help"),
            PickerItem::new("clear", "/clear", "Start fresh"),
            PickerItem::new("theme", "/theme", "Switch theme").current(true),
        ]
    }

    #[test]
    fn command_picker_starts_with_first_item_selected() {
        let picker = PickerState::new(PickerKind::Commands, items());
        assert_eq!(picker.selected(), 0);
        assert_eq!(picker.visible_items()[0].value, "help");
    }

    #[test]
    fn filtering_narrows_items_predictably() {
        let mut picker = PickerState::new(PickerKind::Commands, items());
        picker.set_query("theme");

        let visible = picker.visible_items();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].value, "theme");
    }

    #[test]
    fn selection_movement_behaves_consistently() {
        let mut picker = PickerState::new(PickerKind::Commands, items());

        picker.select_next();
        assert_eq!(picker.selected(), 1);

        picker.select_next();
        assert_eq!(picker.selected(), 2);

        picker.select_next();
        assert_eq!(picker.selected(), 0);

        picker.select_previous();
        assert_eq!(picker.selected(), 2);
    }

    #[test]
    fn current_item_marking_is_preserved() {
        let picker = PickerState::new(PickerKind::Themes, items());
        let current = picker.visible_items().into_iter().find(|item| item.current).unwrap();
        assert_eq!(current.value, "theme");
    }
}
