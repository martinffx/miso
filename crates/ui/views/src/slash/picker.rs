use miso_ui_store::ui::PickerKind;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PickerItem {
    pub value: String,
    pub label: String,
    pub description: String,
    pub current: bool,
    /// The parts of `label` the query matched, as byte ranges in order.
    pub(crate) marks: Vec<Range<usize>>,
    pub(crate) agent_badge: Option<(String, Option<miso_core::types::AgentColor>)>,
}

impl PickerItem {
    pub(crate) fn new(
        value: impl Into<String>,
        label: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            description: description.into(),
            current: false,
            marks: Vec::new(),
            agent_badge: None,
        }
    }

    pub(crate) fn current(mut self, current: bool) -> Self {
        self.current = current;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PickerState {
    kind: PickerKind,
    query: String,
    selected: usize,
    items: Vec<PickerItem>,
}

impl PickerState {
    pub(crate) fn new(kind: PickerKind, items: Vec<PickerItem>) -> Self {
        let selected = Self::default_selected(kind, &items);
        Self {
            kind,
            query: String::new(),
            selected,
            items,
        }
    }

    fn default_selected(kind: PickerKind, items: &[PickerItem]) -> usize {
        match kind {
            PickerKind::Models | PickerKind::Modes | PickerKind::Themes => {
                items.iter().position(|item| item.current).unwrap_or(0)
            }
            PickerKind::Agents | PickerKind::Commands | PickerKind::Help | PickerKind::Files => 0,
        }
    }

    fn reset_selection(&mut self) {
        self.selected = if self.query.is_empty() {
            Self::default_selected(self.kind, &self.items)
        } else {
            0
        };
    }

    pub(crate) fn replace_items(&mut self, items: Vec<PickerItem>) {
        let selected = self.selected_item().map(|item| item.value.clone());
        self.items = items;
        self.selected = selected
            .and_then(|id| {
                self.visible_items()
                    .iter()
                    .position(|item| item.value == id)
            })
            .unwrap_or(0);
    }

    pub(crate) fn kind(&self) -> PickerKind {
        self.kind
    }

    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    pub(crate) fn selected(&self) -> usize {
        self.selected
    }

    pub(crate) fn visible_items(&self) -> Vec<&PickerItem> {
        // The Composer Pickers hand over their rows already ranked.
        if matches!(self.kind, PickerKind::Files | PickerKind::Commands) {
            return self.items.iter().collect();
        }

        let query = self.query.trim().to_ascii_lowercase();
        let mut matches: Vec<&PickerItem> = self
            .items
            .iter()
            .filter(|item| {
                query.is_empty()
                    || item.value.to_ascii_lowercase().contains(&query)
                    || item.label.to_ascii_lowercase().contains(&query)
                    || item.description.to_ascii_lowercase().contains(&query)
                    || item
                        .agent_badge
                        .as_ref()
                        .is_some_and(|(name, _)| name.to_ascii_lowercase().contains(&query))
            })
            .collect();
        if !query.is_empty() {
            // Stable: rows of one rank keep their order.
            matches.sort_by_key(|item| name_rank(item, &query));
        }
        matches
    }

    pub(crate) fn append_query(&mut self, ch: char) {
        self.query.push(ch);
        self.reset_selection();
    }

    /// Replaces the query, as if it had been typed whole. The same query changes nothing.
    pub(crate) fn set_query(&mut self, query: &str) {
        if self.query != query {
            self.query = query.to_string();
            self.reset_selection();
        }
    }

    pub(crate) fn pop_query(&mut self) {
        self.query.pop();
        self.reset_selection();
    }

    pub(crate) fn select_next(&mut self) {
        let visible_len = self.visible_items().len();
        if visible_len == 0 {
            self.selected = 0;
            return;
        }

        self.selected = (self.selected + 1) % visible_len;
    }

    pub(crate) fn select_previous(&mut self) {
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

    pub(crate) fn selected_item(&self) -> Option<&PickerItem> {
        self.visible_items().get(self.selected).copied()
    }
}

/// How well `query` (lowercase) names `item`: 0 exact, 1 prefix, 2 anything else. The name is the
/// value or the label without its leading `/`.
fn name_rank(item: &PickerItem, query: &str) -> u8 {
    [item.value.as_str(), item.label.as_str()]
        .into_iter()
        .map(|name| {
            let name = name.trim().trim_start_matches('/').to_ascii_lowercase();
            if name == query {
                0
            } else if name.starts_with(query) {
                1
            } else {
                2
            }
        })
        .min()
        .unwrap_or(2)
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
        let mut picker = PickerState::new(PickerKind::Themes, items());
        for ch in "theme".chars() {
            picker.append_query(ch);
        }

        let visible = picker.visible_items();
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].value, "theme");
    }

    #[test]
    fn a_name_that_starts_with_a_slash_is_ranked_without_it() {
        let rows = vec![
            PickerItem::new("1", "Audit src errors", ""),
            PickerItem::new("2", "/src cleanup", ""),
        ];
        let mut picker = PickerState::new(PickerKind::Agents, rows);

        picker.set_query("src");

        assert_eq!(picker.visible_items()[0].value, "2");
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
        let current = picker
            .visible_items()
            .into_iter()
            .find(|item| item.current)
            .unwrap();
        assert_eq!(current.value, "theme");
    }

    #[test]
    fn current_item_starts_selected_when_present() {
        let picker = PickerState::new(PickerKind::Themes, items());

        assert_eq!(picker.selected(), 2);
        assert_eq!(picker.selected_item().unwrap().value, "theme");
    }

    #[test]
    fn clearing_query_restores_current_item_selection() {
        let mut picker = PickerState::new(PickerKind::Themes, items());

        picker.append_query('c');
        assert_eq!(picker.selected(), 0);

        picker.pop_query();
        assert_eq!(picker.selected(), 2);
        assert_eq!(picker.selected_item().unwrap().value, "theme");
    }

    #[test]
    fn selected_index_remains_valid_for_visible_items() {
        let mut picker = PickerState::new(PickerKind::Themes, items());

        picker.append_query('c');
        assert!(picker.selected() < picker.visible_items().len());

        picker.pop_query();
        assert!(picker.selected() < picker.visible_items().len());
    }

    #[test]
    fn set_query_filters_like_typing_and_the_same_query_keeps_the_selection() {
        let mut picker = PickerState::new(PickerKind::Themes, items());
        picker.set_query("e");
        picker.select_next();
        let moved = picker.selected();

        picker.set_query("e");
        assert_eq!(picker.selected(), moved);

        picker.set_query("theme");
        assert_eq!(picker.query(), "theme");
        assert_eq!(picker.selected(), 0);
        assert_eq!(picker.visible_items().len(), 1);
    }

    #[test]
    fn file_picker_preserves_ranked_items_without_local_filtering() {
        let mut picker = PickerState::new(
            PickerKind::Files,
            vec![
                PickerItem::new("src/file_reference.rs", "src/file_reference.rs", "file"),
                PickerItem::new("README.md", "README.md", "file"),
            ],
        );

        picker.append_query('f');
        picker.append_query('r');
        picker.append_query('f');

        let visible = picker.visible_items();
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].value, "src/file_reference.rs");
        assert_eq!(visible[1].value, "README.md");
    }
}
