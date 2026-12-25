//! The board's menus: the boards (the favorite ones first), the values of each filter, the filters
//! saved for the board; and the filter they change.

use flux_plugin_api::picker::{self, Picker};
use flux_plugin_api::{storage, tr, trf};

use super::filter::{self, BoardFilter, Facet, SavedFilter};
use super::model::BoardInfo;
use super::{Board, FAVORITES, FILTERS, SAVED_FILTERS, WINDOW, view};

impl Board {
    /// The boards' menu under the board's badge: the favorites first (in the order added), then
    /// all the others by name; the shown one ✓.
    pub(super) fn open_picker(&mut self) {
        let Some(boards) = &self.boards else {
            return;
        };
        let current = self.current.as_ref().map(BoardInfo::key);
        let item = |board: &BoardInfo, group: &str| {
            let item = picker::item(&board.key(), &board.name).group(group);
            if current.as_deref() == Some(board.key().as_str()) {
                item.badge("✓")
            } else {
                item
            }
        };
        let favorites = tr("Favorites");
        let all = tr("All Boards");
        let mut items: Vec<picker::Item> = self
            .favorites
            .iter()
            .filter_map(|key| boards.iter().find(|board| &board.key() == key))
            .map(|board| item(board, &favorites).icon("star-filled"))
            .collect();
        let mut others: Vec<&BoardInfo> = boards
            .iter()
            .filter(|board| !self.favorites.contains(&board.key()))
            .collect();
        others.sort_by_key(|board| board.name.to_lowercase());
        items.extend(others.into_iter().map(|board| item(board, &all)));
        let picker = Picker::new(&tr("Find a board"))
            .items(items)
            .empty_text(&tr("No boards"))
            .under(WINDOW, view::BOARD_PICKER);
        self.picker = Some(picker.open());
    }

    /// ☆ in the toolbar: the shown board joins the favorite boards, or leaves them.
    pub(super) fn toggle_favorite(&mut self) {
        let Some(key) = self.current.as_ref().map(BoardInfo::key) else {
            return;
        };
        match self.favorites.iter().position(|favorite| *favorite == key) {
            Some(index) => {
                self.favorites.remove(index);
            }
            None => self.favorites.push(key),
        }
        storage::set(FAVORITES, &self.favorites);
        self.render();
    }

    /// Only Mine or a filter changed: the cards change, the selection may go.
    pub(super) fn after_filter(&mut self) {
        self.render();
    }

    /// The shown board's filter.
    pub(super) fn filter(&self) -> BoardFilter {
        self.current
            .as_ref()
            .and_then(|board| self.filters.get(&board.key()))
            .cloned()
            .unwrap_or_default()
    }

    /// Sets the shown board's filter, keeps it, shows the cards it lets through.
    pub(super) fn set_filter(&mut self, filter: BoardFilter) {
        let Some(board) = self.current.as_ref().map(BoardInfo::key) else {
            return;
        };
        if filter.is_empty() {
            self.filters.remove(&board);
        } else {
            self.filters.insert(board, filter);
        }
        storage::set(FILTERS, &self.filters);
        self.after_filter();
    }

    /// The shown board's saved filters.
    pub(super) fn saved_filters(&self) -> &[SavedFilter] {
        self.current
            .as_ref()
            .and_then(|board| self.saved.get(&board.key()))
            .map_or(&[], Vec::as_slice)
    }

    /// A facet's menu under its badge: the values the board's tasks have, with how many tasks have
    /// each (the chosen ones ✓), Show All while it filters.
    pub(super) fn open_facet_picker(&mut self, facet: Facet) {
        let filter = self.filter();
        let chosen = filter.chosen(facet);
        let values = filter::options(&self.facet_tasks(facet), facet, chosen, self.me.as_ref());
        let mut items = Vec::new();
        if !chosen.is_empty() {
            items.push(picker::item("clear", &tr("Show All")).icon("close"));
        }
        for value in &values {
            let mut item = picker::item(&format!("value:{}", value.key), &value.name)
                .detail(&value.count.to_string());
            if value.mine {
                item = item.spans([
                    flux_plugin_api::view::span(&value.name),
                    flux_plugin_api::view::SpanStyle::tone(
                        flux_plugin_api::view::span(&format!("  {}", tr("you"))),
                        flux_plugin_api::view::Tone::Dim,
                    ),
                ]);
            }
            if chosen.iter().any(|choice| choice.key == value.key) {
                item = item.icon("check");
            }
            items.push(item);
        }
        if values.is_empty() {
            items.push(picker::item("nothing", &tr("The board's tasks have none")));
        }
        let picker = if values.len() > 8 {
            Picker::new(&trf("Find: {0}", &[&facet.title()]))
        } else {
            Picker::menu()
        };
        let id = picker.items(items).under(WINDOW, facet.id()).open();
        self.facet_picker = Some((id, facet));
    }

    /// A value chosen in a facet's menu: it joins the filter or leaves it, and the menu opens again
    /// for the next one; Show All clears the facet.
    pub(super) fn facet_chosen(&mut self, facet: Facet, choice: &str) {
        let mut filter = self.filter();
        if choice == "clear" {
            filter.clear(facet);
            self.set_filter(filter);
            return;
        }
        let Some(key) = choice.strip_prefix("value:") else {
            return;
        };
        let name = filter::options(
            &self.board_tasks(),
            facet,
            filter.chosen(facet),
            self.me.as_ref(),
        )
        .into_iter()
        .find(|value| value.key == key)
        .map_or_else(|| key.to_string(), |value| value.name);
        filter.toggle(facet, key, &name);
        self.set_filter(filter);
        self.open_facet_picker(facet);
    }

    /// The saved filters' menu: the board's saved filters (the one shown ✓), Save Current
    /// Filter…, Delete, Clear Filters.
    pub(super) fn open_saved_picker(&mut self) {
        let filter = self.filter();
        let saved = self.saved_filters();
        let current = saved.iter().position(|saved| saved.filter.same_as(&filter));
        let group = tr("Saved Filters");
        let mut items: Vec<picker::Item> = saved
            .iter()
            .enumerate()
            .map(|(index, saved)| {
                let mut item = picker::item(&format!("saved:{index}"), &saved.name).group(&group);
                // What it filters, unless its name says just that.
                let words = saved.filter.describe();
                if words != saved.name {
                    item = item.detail(&words);
                }
                if current == Some(index) {
                    item.icon("check")
                } else {
                    item
                }
            })
            .collect();
        let actions = tr("Filters");
        if !filter.is_empty() && current.is_none() {
            items.push(picker::item("save", &tr("Save Current Filter…")).group(&actions));
        }
        if let Some(index) = current {
            items.push(
                picker::item(
                    &format!("delete:{index}"),
                    &trf("Delete “{0}”", &[&saved[index].name]),
                )
                .icon("trash")
                .group(&actions),
            );
        }
        if !filter.is_empty() {
            items.push(picker::item("clear", &tr("Clear Filters")).group(&actions));
        }
        if items.is_empty() {
            items.push(picker::item(
                "nothing",
                &tr("Choose filters — then save them here under a name"),
            ));
        }
        let id = Picker::menu()
            .items(items)
            .under(WINDOW, view::SAVED)
            .open();
        self.saved_picker = Some(id);
    }

    pub(super) fn saved_chosen(&mut self, choice: &str) {
        let Some(board) = self.current.as_ref().map(BoardInfo::key) else {
            return;
        };
        if choice == "save" {
            let filter = self.filter();
            let id = flux_plugin_api::dialog::AskText::new(&tr("Save Filter"), &tr("Save"))
                .message(&tr(
                    "The filter is kept for this board, in the saved filters' menu.",
                ))
                .text(&filter::suggested_name(&filter))
                .placeholder(&tr("A name"))
                .send();
            self.naming = Some(id);
        } else if choice == "clear" {
            self.set_filter(BoardFilter::default());
        } else if let Some(index) = choice.strip_prefix("saved:").and_then(|i| i.parse().ok()) {
            if let Some(saved) = self.saved_filters().get::<usize>(index).cloned() {
                self.set_filter(saved.filter);
            }
        } else if let Some(index) = choice
            .strip_prefix("delete:")
            .and_then(|index| index.parse::<usize>().ok())
            && let Some(list) = self.saved.get_mut(&board)
            && index < list.len()
        {
            list.remove(index);
            if list.is_empty() {
                self.saved.remove(&board);
            }
            storage::set(SAVED_FILTERS, &self.saved);
            self.render();
        }
    }

    /// Saves the shown board's filter under `name` (one of the same name is replaced).
    pub(super) fn save_filter(&mut self, name: &str) {
        let name = name.trim();
        let filter = self.filter();
        let Some(board) = self.current.as_ref().map(BoardInfo::key) else {
            return;
        };
        if name.is_empty() || filter.is_empty() {
            return;
        }
        let list = self.saved.entry(board).or_default();
        let saved = SavedFilter {
            name: name.to_string(),
            filter,
        };
        match list.iter_mut().find(|known| known.name == name) {
            Some(known) => *known = saved,
            None => list.push(saved),
        }
        storage::set(SAVED_FILTERS, &self.saved);
        self.render();
    }
}
