//! What the list of notes shows: their order, what a search finds, a line of a text.

use std::cmp::Reverse;
use std::ops::Range;

use crate::model::vault::{Entry, Note};

/// Letters of a text the list has room for, with some to spare.
const LINE: usize = 160;

/// How far into its line a find may be before the line begins nearer to it.
const FAR: usize = 24;

/// Letters kept before a find.
const BEFORE: usize = 14;

/// The pinned ones first, then the latest; what can't be read stays at the end.
pub(crate) fn sort(entries: &mut [Entry]) {
    entries.sort_by_key(|entry| {
        let note = entry.note();
        let pinned = note.is_some_and(|note| note.pinned);
        Reverse((
            note.is_some(),
            pinned,
            note.map_or(0, |note| note.changed),
            entry.id,
        ))
    });
}

/// The query is in the title or in the text.
pub(crate) fn matches(note: &Note, query: &str) -> bool {
    query.is_empty() || find(&note.title, query).is_some() || find(&note.text, query).is_some()
}

/// Where `query` first is in `text`, whatever the case; «е» finds «ё».
pub(crate) fn find(text: &str, query: &str) -> Option<Range<usize>> {
    let query: Vec<char> = query.chars().flat_map(folded).collect();
    let first = *query.first()?;
    text.char_indices().find_map(|(start, letter)| {
        if folded(letter).next() != Some(first) {
            return None;
        }
        let mut wanted = query.iter();
        for (at, letter) in text[start..].char_indices() {
            for folded in folded(letter) {
                match wanted.next() {
                    Some(&wanted) if wanted == folded => {}
                    Some(_) => return None,
                    // The query ends inside a letter that folds into several.
                    None => break,
                }
            }
            if wanted.len() == 0 {
                return Some(start..start + at + letter.len_utf8());
            }
        }
        None
    })
}

fn folded(letter: char) -> impl Iterator<Item = char> {
    letter.to_lowercase().map(|letter| match letter {
        'ё' => 'е',
        letter => letter,
    })
}

/// The beginning of a text in one line — or, for a query deep in it, the place it is found at.
pub(crate) fn line(text: &str, query: &str) -> String {
    let found = match query.is_empty() {
        true => None,
        false => find(text, query).map(|found| found.start),
    };
    if let Some(found) = found {
        let before = text[..found].chars().count();
        if before > FAR {
            let start = text[..found]
                .char_indices()
                .rev()
                .nth(BEFORE - 1)
                .map_or(0, |(at, _)| at);
            return format!("…{}", one_line(&text[start..]));
        }
    }
    one_line(text.trim_start())
}

/// Whitespace of any kind becomes a space.
fn one_line(text: &str) -> String {
    let mut line = String::new();
    let mut letters = 0;
    for letter in text.chars() {
        if letters == LINE {
            break;
        }
        match letter.is_whitespace() {
            true if line.ends_with(' ') => continue,
            true => line.push(' '),
            false => line.push(letter),
        }
        letters += 1;
    }
    line.truncate(line.trim_end().len());
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::vault::{Content, NoteId};

    #[test]
    fn finds_whatever_the_case() {
        let found = |text, query| find(text, query).map(|range| &text[range]);
        assert_eq!(found("Палитра Prism", "ПРИ"), None);
        assert_eq!(found("Палитра Prism", "ЛИТ"), Some("лит"));
        assert_eq!(found("Ещё ёлка", "еще е"), Some("Ещё ё"));
        assert_eq!(found("aab", "ab"), Some("ab"));
        assert_eq!(found("🎄 ёлка 🎄", "🎄"), Some("🎄"));
        assert_eq!(found("text", ""), None);
        assert_eq!(found("İstanbul", "i"), Some("İ"));
    }

    #[test]
    fn a_line_of_a_text() {
        assert_eq!(line("\n\n One\n\ttwo  three \n", ""), "One two three");
        assert_eq!(line("", ""), "");
        assert_eq!(line(&"ы".repeat(500), "").chars().count(), LINE);
        let deep = format!("{} the treasure is here", "word ".repeat(20));
        let line = line(&deep, "Treasure");
        assert!(
            line.starts_with('…') && line.contains("treasure is here"),
            "{line}"
        );
        assert!(line.find("treasure").unwrap() < 30);
    }

    #[test]
    fn the_pinned_come_first_then_the_latest() {
        let entry = |id: u8, changed, pinned| {
            let mut note = Note::default();
            (note.changed, note.pinned) = (changed, pinned);
            Entry {
                id: NoteId::parse(&format!("{id:032x}")).unwrap(),
                revision: None,
                content: Content::Note(note),
            }
        };
        let mut entries = vec![entry(1, 10, false), entry(2, 30, false), entry(3, 5, true)];
        entries.push(Entry {
            content: Content::Unreadable,
            ..entry(4, 0, false)
        });
        sort(&mut entries);
        let order: Vec<_> = entries.iter().map(|entry| entry.id.text()).collect();
        assert_eq!(order, [3, 2, 1, 4].map(|id| format!("{id:032x}")));
    }

    #[test]
    fn searches_titles_and_texts() {
        let mut note = Note::default();
        note.title = "Prism".into();
        note.text = "серебристая рамка".into();
        assert!(matches(&note, "") && matches(&note, "PRI") && matches(&note, "Рамк"));
        assert!(!matches(&note, "золотая"));
    }
}
