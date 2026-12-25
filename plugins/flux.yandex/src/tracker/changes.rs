//! The changes of a task as Tracker takes them (`PATCH /v3/issues/{key}`), and the days and numbers
//! as people write them: pure, so tests read them.

use serde_json::{Value, json};

use super::fields::EditKind;
use super::model::Issue;
use crate::i18n::tr;
use crate::time;

/// A day: (year, month, day).
pub type Day = (i64, u32, u32);

// --- The changes, as Tracker takes them ---

/// The assignee by a login (or a uid); none — nobody.
pub fn assignee_change(handle: Option<&str>) -> Value {
    json!({ "assignee": handle })
}

/// A priority by its key ("critical").
pub fn priority_change(key: &str) -> Value {
    json!({ "priority": key })
}

/// A type by its key ("bug").
pub fn type_change(key: &str) -> Value {
    json!({ "type": key })
}

/// The deadline, "2026-10-20"; none — no deadline.
pub fn deadline_change(day: Option<Day>) -> Value {
    json!({ "deadline": day.map(date_text) })
}

/// Story points; none — none.
pub fn story_points_change(points: Option<f64>) -> Value {
    json!({ "storyPoints": points })
}

/// The tags, all of them (an empty list removes them).
pub fn tags_change(tags: &[String]) -> Value {
    json!({ "tags": tags })
}

/// A component added or taken away, by its id.
pub fn component_change(id: &str, add: bool) -> Value {
    let operation = if add { "add" } else { "remove" };
    json!({ "components": { operation: [id] } })
}

/// The sprint by its id; none — out of the sprints.
pub fn sprint_change(id: Option<&str>) -> Value {
    match id {
        Some(id) => json!({ "sprint": [{ "id": id }] }),
        None => json!({ "sprint": [] }),
    }
}

/// The title and the description, those that changed; none when nothing did.
pub fn task_change(issue: &Issue, summary: &str, description: &str) -> Option<Value> {
    let mut change = serde_json::Map::new();
    let summary = summary.trim();
    if !summary.is_empty() && summary != issue.summary.trim() {
        change.insert("summary".into(), Value::String(summary.to_string()));
    }
    let before = issue.description.as_deref().unwrap_or_default();
    if description.trim_end() != before.trim_end() {
        change.insert(
            "description".into(),
            Value::String(description.trim_end().to_string()),
        );
    }
    (!change.is_empty()).then_some(Value::Object(change))
}

// --- Days and numbers as people write them ---

/// "2026-10-20".
pub fn date_text((year, month, day): Day) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

/// The day of the week: 0 — Monday … 6 — Sunday.
pub fn weekday((year, month, day): Day) -> i64 {
    (time::days_from_civil(year, month, day) + 3).rem_euclid(7)
}

/// The day `days` after `day`.
pub fn add_days((year, month, day): Day, days: i64) -> Day {
    time::civil_from_days(time::days_from_civil(year, month, day) + days)
}

/// The quick choices of a deadline, from today, in order: today, tomorrow, the end of the week
/// (this Friday, when it is after tomorrow), next week (next Monday), in two weeks — a day that is
/// already among them isn't repeated.
pub fn deadline_choices(today: Day) -> Vec<(&'static str, Day)> {
    let weekday = weekday(today);
    let mut choices = vec![("today", today), ("tomorrow", add_days(today, 1))];
    if weekday < 3 {
        choices.push(("friday", add_days(today, 4 - weekday)));
    }
    choices.push(("monday", add_days(today, 7 - weekday)));
    choices.push(("two-weeks", add_days(today, 14)));
    let mut seen: Vec<Day> = Vec::new();
    choices.retain(|(_, day)| {
        let new = !seen.contains(day);
        seen.push(*day);
        new
    });
    choices
}

/// A day as people write it: "2026-10-20", "20.10.2026", "20.10", "20/10". Without the year — this
/// one, or the next when the date has passed; none when it isn't a real day.
pub fn parse_day(text: &str, today: Day) -> Option<Day> {
    let text = text.trim();
    if let Some(day) = time::parse_date(text).filter(|_| text.len() == 10) {
        return valid(day);
    }
    let parts: Vec<&str> = text.split(['.', '/']).map(str::trim).collect();
    let number = |part: &str| part.parse::<i64>().ok();
    let (day, month, year) = match parts.as_slice() {
        [day, month] => (number(day)?, number(month)?, None),
        [day, month, year] => {
            let year = number(year)?;
            (
                number(day)?,
                number(month)?,
                Some(if year < 100 { 2000 + year } else { year }),
            )
        }
        _ => return None,
    };
    let (month, day) = (u32::try_from(month).ok()?, u32::try_from(day).ok()?);
    match year {
        Some(year) => valid((year, month, day)),
        None => {
            let this_year = valid((today.0, month, day))?;
            if this_year < today {
                valid((today.0 + 1, month, day))
            } else {
                Some(this_year)
            }
        }
    }
}

/// The day, if the calendar has it (no 31 June).
fn valid((year, month, day): Day) -> Option<Day> {
    let real = time::civil_from_days(time::days_from_civil(year, month, day));
    (real == (year, month, day) && (1..=12).contains(&month) && day >= 1).then_some(real)
}

/// Story points as written: "3", "0.5", "1,5"; none when it isn't a sensible number.
pub fn parse_points(text: &str) -> Option<f64> {
    let points: f64 = text.trim().replace(',', ".").parse().ok()?;
    (points.is_finite() && (0.0..=1000.0).contains(&points)).then_some(points)
}

/// Tags as written: by commas, semicolons or lines, trimmed, without repeats, in order.
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in text.split([',', ';', '\n']).map(str::trim) {
        if !tag.is_empty() && !tags.iter().any(|known| known == tag) {
            tags.push(tag.to_string());
        }
    }
    tags
}

/// A change of one of the other fields: `{"<its key in the task>": value}` (a local field's key is
/// `<queue's id>--<key>`, as the task has it); null empties it.
pub fn other_change(field: &str, value: Value) -> Value {
    let mut change = serde_json::Map::new();
    change.insert(field.to_string(), value);
    Value::Object(change)
}

/// A value typed for one of the other fields, as Tracker takes it; empty — null. A number or a day
/// that isn't one says how to write it.
pub fn parse_value(kind: &EditKind, text: &str, today: Day) -> Result<Value, String> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    match kind {
        EditKind::Number { whole } => {
            let wrong = || {
                if *whole {
                    tr("Write a whole number: 3")
                } else {
                    tr("Write a number: 3, 0.5")
                }
            };
            let number: f64 = text.trim().replace(',', ".").parse().map_err(|_| wrong())?;
            if !number.is_finite() || (*whole && number.fract() != 0.0) {
                return Err(wrong());
            }
            Ok(if number.fract() == 0.0 && number.abs() < 1e15 {
                json!(number as i64)
            } else {
                json!(number)
            })
        }
        EditKind::Date => parse_day(text, today)
            .map(|day| Value::String(date_text(day)))
            .ok_or_else(|| tr("Write the date as 2026-10-20 or 20.10")),
        _ => Ok(Value::String(text.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thursday, 15 October 2026.
    const TODAY: Day = (2026, 10, 15);

    #[test]
    fn changes_in_trackers_formats() {
        assert_eq!(assignee_change(Some("egor")), json!({"assignee": "egor"}));
        assert_eq!(assignee_change(None), json!({"assignee": null}));
        assert_eq!(priority_change("critical"), json!({"priority": "critical"}));
        assert_eq!(type_change("bug"), json!({"type": "bug"}));
        assert_eq!(
            deadline_change(Some((2026, 10, 20))),
            json!({"deadline": "2026-10-20"})
        );
        assert_eq!(deadline_change(None), json!({"deadline": null}));
        assert_eq!(story_points_change(Some(3.0)), json!({"storyPoints": 3.0}));
        assert_eq!(story_points_change(None), json!({"storyPoints": null}));
        assert_eq!(
            tags_change(&["a".into(), "b".into()]),
            json!({"tags": ["a", "b"]})
        );
        assert_eq!(
            component_change("11", true),
            json!({"components": {"add": ["11"]}})
        );
        assert_eq!(
            component_change("11", false),
            json!({"components": {"remove": ["11"]}})
        );
        assert_eq!(
            sprint_change(Some("672")),
            json!({"sprint": [{"id": "672"}]})
        );
        assert_eq!(sprint_change(None), json!({"sprint": []}));
    }

    #[test]
    fn edit_task_sends_only_what_changed() {
        let issue = Issue {
            key: "TRACK-1".into(),
            summary: "Title".into(),
            description: Some("Text\n".into()),
            ..Issue::default()
        };
        assert_eq!(task_change(&issue, "Title", "Text"), None);
        assert_eq!(
            task_change(&issue, " New title ", "Text"),
            Some(json!({"summary": "New title"}))
        );
        assert_eq!(
            task_change(&issue, "Title", "More text"),
            Some(json!({"description": "More text"}))
        );
        // An empty title isn't sent: the form asks again.
        assert_eq!(task_change(&issue, "  ", "Text"), None);
    }

    #[test]
    fn deadline_quick_choices() {
        // Wednesday: Friday two days on, next Monday five, two weeks.
        let wednesday = (2026, 10, 14);
        assert_eq!(weekday(wednesday), 2);
        assert_eq!(
            deadline_choices(wednesday),
            vec![
                ("today", (2026, 10, 14)),
                ("tomorrow", (2026, 10, 15)),
                ("friday", (2026, 10, 16)),
                ("monday", (2026, 10, 19)),
                ("two-weeks", (2026, 10, 28)),
            ]
        );
        // Thursday: Friday is tomorrow — not twice.
        assert_eq!(weekday(TODAY), 3);
        let thursday: Vec<&str> = deadline_choices(TODAY)
            .iter()
            .map(|(key, _)| *key)
            .collect();
        assert_eq!(thursday, vec!["today", "tomorrow", "monday", "two-weeks"]);
        // Sunday: next Monday is tomorrow.
        let sunday = (2026, 10, 18);
        assert_eq!(weekday(sunday), 6);
        assert_eq!(
            deadline_choices(sunday),
            vec![
                ("today", (2026, 10, 18)),
                ("tomorrow", (2026, 10, 19)),
                ("two-weeks", (2026, 11, 1)),
            ]
        );
        // Across a year.
        assert_eq!(
            deadline_choices((2026, 12, 31))[1],
            ("tomorrow", (2027, 1, 1))
        );
    }

    #[test]
    fn days_as_people_write_them() {
        assert_eq!(parse_day("2026-10-20", TODAY), Some((2026, 10, 20)));
        assert_eq!(parse_day("20.10", TODAY), Some((2026, 10, 20)));
        assert_eq!(parse_day("20/10", TODAY), Some((2026, 10, 20)));
        assert_eq!(parse_day("20.10.2027", TODAY), Some((2027, 10, 20)));
        assert_eq!(parse_day("1.3.27", TODAY), Some((2027, 3, 1)));
        // A day that has passed this year is next year's.
        assert_eq!(parse_day("10.01", TODAY), Some((2027, 1, 10)));
        assert_eq!(parse_day("15.10", TODAY), Some((2026, 10, 15)));
        assert_eq!(parse_day("31.06", TODAY), None);
        assert_eq!(parse_day("2026-02-30", TODAY), None);
        assert_eq!(parse_day("soon", TODAY), None);
        assert_eq!(parse_day("", TODAY), None);
    }

    #[test]
    fn points_and_tags_as_people_write_them() {
        assert_eq!(parse_points("3"), Some(3.0));
        assert_eq!(parse_points("1,5"), Some(1.5));
        assert_eq!(parse_points(" 0.5 "), Some(0.5));
        assert_eq!(parse_points("-1"), None);
        assert_eq!(parse_points("lots"), None);
        assert_eq!(crate::tracker::facts::points(3.0), "3");
        assert_eq!(crate::tracker::facts::points(0.5), "0.5");
        assert_eq!(
            parse_tags("backend, bff;backend\n qa ,,"),
            vec!["backend".to_string(), "bff".to_string(), "qa".to_string()]
        );
        assert!(parse_tags("  ").is_empty());
    }

    #[test]
    fn other_fields_values_as_tracker_takes_them() {
        let number = EditKind::Number { whole: false };
        let whole = EditKind::Number { whole: true };
        assert_eq!(parse_value(&number, "2,5", TODAY), Ok(json!(2.5)));
        assert_eq!(parse_value(&whole, "120", TODAY), Ok(json!(120)));
        assert!(parse_value(&whole, "2.5", TODAY).is_err());
        assert!(parse_value(&number, "lots", TODAY).is_err());
        assert_eq!(
            parse_value(&EditKind::Date, "20.10", TODAY),
            Ok(json!("2026-10-20"))
        );
        assert!(parse_value(&EditKind::Date, "31.06", TODAY).is_err());
        assert_eq!(
            parse_value(&EditKind::Text, "stage", TODAY),
            Ok(json!("stage"))
        );
        // Empty empties the field.
        assert_eq!(parse_value(&whole, "  ", TODAY), Ok(Value::Null));
        assert_eq!(
            other_change("64f1c0a2e4b0a1b2c3d4e5f6--team", json!("Платежи")),
            json!({"64f1c0a2e4b0a1b2c3d4e5f6--team": "Платежи"})
        );
    }
}
