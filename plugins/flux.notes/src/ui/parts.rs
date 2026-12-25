//! What the windows' views have in common.

use flux_plugin_api::view::*;
use flux_plugin_api::{system, tr, trf};

use crate::model::when::{When, when};

/// A field's id: with another number it is another field, empty of the last one's text.
pub(crate) fn field(name: &str, fresh: u32) -> String {
    format!("{name}-{fresh}")
}

/// What [`field`] made the id of; an id of another kind stays.
pub(crate) fn name_of(id: &str) -> &str {
    match id.rsplit_once('-') {
        Some((name, number)) if number.bytes().all(|digit| digit.is_ascii_digit()) => name,
        _ => id,
    }
}

/// The id was made by [`field`] with this number.
pub(crate) fn is_field_of(id: &str, fresh: u32) -> bool {
    id == field(name_of(id), fresh)
}

/// A note's title as it is told.
pub(crate) fn name(title: &str) -> String {
    match title.trim() {
        "" => tr("Untitled"),
        title => title.to_string(),
    }
}

/// A secret's field under its name.
pub(super) fn secret(name: &str, title: &str, fresh: u32) -> Element {
    labelled(name, title, password_field(&field(name, fresh), "", None))
}

pub(super) fn labelled(name: &str, title: &str, below: Element) -> Element {
    column(
        &format!("{name}-part"),
        [
            text(&format!("{name}-name"), [span(&tr(title)).bold()]),
            below,
        ],
    )
}

/// A new password, twice.
pub(super) fn new_password(title: &str, fresh: u32) -> [Element; 2] {
    [
        secret("password", title, fresh),
        secret("again", "Once more", fresh),
    ]
}

pub(super) fn error(error: &str) -> Element {
    column(
        "error-part",
        [text("error", [span(&tr(error)).tone(Tone::Error)])],
    )
}

/// A recovery code, to be written down.
pub(super) fn code(code: &str) -> Element {
    group(
        "code-box",
        [row(
            "code-line",
            [
                text("code", [span(code).code()]),
                spacer("code-gap"),
                icon_button("copy", "copy", &tr("Copy the Code")),
            ],
        )],
    )
}

/// "14:05", "yesterday", "23 Dec".
pub(super) fn told(at: i64) -> String {
    let now = system::now();
    match when((at, system::local_time(at)), (now, system::local_time(now))) {
        When::Now => tr("now"),
        When::Today { hour, minute } => format!("{hour:02}:{minute:02}"),
        When::Yesterday => tr("yesterday"),
        When::Day { day, month, year } => {
            const MONTHS: [&str; 12] = [
                "{0} Jan", "{0} Feb", "{0} Mar", "{0} Apr", "{0} May", "{0} Jun", "{0} Jul",
                "{0} Aug", "{0} Sep", "{0} Oct", "{0} Nov", "{0} Dec",
            ];
            let month = MONTHS[(month as usize).clamp(1, 12) - 1];
            let day = trf(month, &[&day]);
            match year {
                Some(year) => format!("{day} {year}"),
                None => day,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_has_a_name_and_a_number() {
        assert_eq!(name_of(&field("password", 12)), "password");
        assert!(is_field_of(&field("text", 12), 12));
        assert!(!is_field_of(&field("text", 11), 12));
        assert!(!is_field_of("text", 12));
        assert_eq!(name_of("way-key"), "way-key");
        assert_eq!(name_of("copy"), "copy");
    }
}
