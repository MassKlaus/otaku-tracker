//! The shelves of the library: the five that come with the app, and the reader's own categories.

use rune::TextEdit;
use serde::{Deserialize, Serialize};

use crate::app::{Act, State};
use crate::store::Shelf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub id: u64,
    pub name: String,
}

/// Naming a category: a new one, or one that is there.
pub struct Naming {
    pub category: Option<u64>,
    /// The series to put in it.
    pub series: Option<i64>,
    pub name: TextEdit,
}

impl State {
    /// Every shelf there is, the reader's own last.
    pub fn shelves(&self) -> Vec<Shelf> {
        Shelf::ALL.into_iter().chain(self.settings.categories.iter().map(|c| Shelf::Own(c.id))).collect()
    }

    pub fn shelf_label(&self, shelf: Shelf) -> String {
        let own = self.settings.categories.iter().find(|c| Shelf::Own(c.id) == shelf);
        own.map_or(shelf.label().to_string(), |c| c.name.clone())
    }

    pub fn shelf_named(&self, name: &str) -> Option<Shelf> {
        let name = name.trim().to_lowercase();
        self.shelves().into_iter().find(|shelf| self.shelf_label(*shelf).to_lowercase() == name)
    }

    /// Finds a shelf by its name, or makes it.
    pub fn shelf_for(&mut self, name: &str) -> Shelf {
        self.shelf_named(name).unwrap_or_else(|| {
            let id = self.settings.categories.iter().map(|c| c.id).max().unwrap_or(0) + 1;
            self.settings.categories.push(Category { id, name: name.trim().to_string() });
            self.save_settings();
            Shelf::Own(id)
        })
    }

    pub fn name_category(&mut self, category: Option<u64>, series: Option<i64>) {
        self.menu = None;
        let name = category.map_or(String::new(), |id| self.shelf_label(Shelf::Own(id)));
        self.naming = Some(Naming { category, series, name: TextEdit::new(&name) });
    }

    /// Takes over the name that was typed.
    pub fn category_named(&mut self) {
        let Some(naming) = &self.naming else { return };
        let (name, category, series) = (naming.name.text.trim().to_string(), naming.category, naming.series);
        if name.is_empty() {
            return;
        }
        let taken = self.shelf_named(&name);
        if let Some(id) = category {
            if taken.is_some_and(|shelf| shelf != Shelf::Own(id)) {
                self.say(format!("There is a category called {name} already"));
                return;
            }
            if let Some(own) = self.settings.categories.iter_mut().find(|c| c.id == id) {
                own.name = name;
            }
            self.save_settings();
        } else {
            let shelf = self.shelf_for(&name);
            match series {
                Some(series) => self.set_shelf(series, Some(shelf)),
                None => self.shelf = Some(shelf),
            }
        }
        self.naming = None;
    }

    pub fn ask_delete_category(&mut self, id: u64) {
        self.naming = None;
        let name = self.shelf_label(Shelf::Own(id));
        let body = "Its series stay in your library, under Reading.";
        self.ask(format!("Delete {name}?"), body, "Delete", Act::DeleteCategory(id));
    }

    pub fn delete_category(&mut self, id: u64) {
        let shelf = Shelf::Own(id);
        let inside: Vec<i64> = self.records.iter().filter(|(_, r)| r.shelf == shelf).map(|(id, _)| *id).collect();
        for series in inside {
            if let Some(record) = self.records.get_mut(&series) {
                record.shelf = Shelf::Reading;
            }
            self.save_record(series);
        }
        self.settings.categories.retain(|c| c.id != id);
        self.save_settings();
        if self.shelf == Some(shelf) {
            self.shelf = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Manga;
    use crate::store::Record;

    #[test]
    fn a_category_is_made_filled_renamed_and_deleted() {
        let mut s = State::empty();
        s.records.insert(1, Record::new(Manga { id: 1, ..Default::default() }));
        let mut name = |s: &mut State, category, series, name: &str| {
            s.name_category(category, series);
            s.naming.as_mut().unwrap().name = TextEdit::new(name);
            s.category_named();
        };
        name(&mut s, None, Some(1), "Night reads");
        assert_eq!(s.records[&1].shelf, Shelf::Own(1));
        assert!(s.records[&1].in_library);
        name(&mut s, Some(1), None, "reading");
        assert_eq!(s.shelf_label(Shelf::Own(1)), "Night reads", "a name is only used once");
        name(&mut s, Some(1), None, "Late reads");
        assert_eq!(s.shelf_named("late reads"), Some(Shelf::Own(1)));
        let saved = serde_json::to_string(&s.records[&1]).unwrap();
        assert_eq!(serde_json::from_str::<Record>(&saved).unwrap().shelf, Shelf::Own(1));
        s.delete_category(1);
        assert_eq!((s.records[&1].shelf, s.shelves().len()), (Shelf::Reading, 5));
    }
}
