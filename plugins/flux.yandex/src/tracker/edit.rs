//! Changing a task's fields from its card: a click on an editable property opens a picker under
//! it (the assignee — the organization's people; the priority, the type, the sprint, the
//! components — what Tracker offers; the deadline and story points — quick choices) or a form (the
//! tags; a date or points of one's own; the title and the description), and the change goes to
//! Tracker as `PATCH /v3/issues/{key}` in its formats. The other fields of the task
//! ([`super::fields`]) change the same way by their type: a person — the people; a day — quick
//! choices; one of a list — the list; a line, several lines or a number — a form. The card shows
//! the task as Tracker returns it after the change; the board and the list hear of it.

use flux_plugin_api::dialog::{Form, Values};
use flux_plugin_api::picker::{self, Picker};
use flux_plugin_api::view::{SpanStyle, Tone, span};
use flux_plugin_api::{log, notify};
use serde_json::Value;

use super::changes::*;
use super::fields::{self, EditKind};
use super::model::{Component, Issue, Myself, Named, Priority, Sprint, User, id_text};
use super::{Asked, PickerPurpose, Tracker, api, facts};
use crate::auth::Auth;
use crate::i18n::{tr, trf};
use crate::time;

/// The card being changed: its window, where a picker opens, and its task.
struct Place<'a> {
    window: &'a str,
    key: &'a str,
}

/// The properties of the card the user can change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditField {
    Assignee,
    Priority,
    Type,
    Deadline,
    StoryPoints,
    Sprint,
    Tags,
    Components,
}

impl EditField {
    /// By the property's id on the card (`facts::card_fields`).
    pub fn of(id: &str) -> Option<EditField> {
        Some(match id {
            "assignee" => EditField::Assignee,
            "priority" => EditField::Priority,
            "type" => EditField::Type,
            "deadline" => EditField::Deadline,
            "story-points" => EditField::StoryPoints,
            "sprint" => EditField::Sprint,
            "tags" => EditField::Tags,
            "components" => EditField::Components,
            _ => return None,
        })
    }

    /// The property's id: a picker opens under `fields/<id>`.
    pub fn id(self) -> &'static str {
        match self {
            EditField::Assignee => "assignee",
            EditField::Priority => "priority",
            EditField::Type => "type",
            EditField::Deadline => "deadline",
            EditField::StoryPoints => "story-points",
            EditField::Sprint => "sprint",
            EditField::Tags => "tags",
            EditField::Components => "components",
        }
    }
}

/// A person's field: an id as Tracker gives it (`{"id": …}`), or a login.
fn person_id(value: &Value) -> Option<String> {
    match value {
        Value::Object(person) => person.get("id").map(id_text),
        Value::String(login) if !login.is_empty() => Some(login.clone()),
        _ => None,
    }
}

/// The picker of a person's field (the assignee, a QA engineer): you first, then `nobody` (No
/// assignee), then the people; the current one (by id; none — `nobody`) checked.
fn people_picker(
    me: Option<&Myself>,
    users: &[User],
    current: Option<&str>,
    nobody: &str,
) -> Picker {
    let check = |item: picker::Item, on: bool| if on { item.icon("check") } else { item };
    let mut picker = Picker::new(&tr("Find a person"));
    if let Some(me) = me {
        let mine = current == Some(id_text(&me.uid).as_str()) || current == Some(me.login.as_str());
        picker = picker.item(check(
            person("me", &me.display, &me.login).detail(&tr("you")),
            mine,
        ));
    }
    picker = picker.item(check(picker::item("none", nobody), current.is_none()));
    let people = tr("People");
    for user in users {
        if me.is_some_and(|me| id_text(&me.uid) == id_text(&user.uid)) {
            continue;
        }
        let on =
            current == Some(id_text(&user.uid).as_str()) || current == Some(user.login.as_str());
        let key = format!("user:{}", user.handle());
        picker = picker.item(check(
            person(&key, &user.display, &user.login).group(&people),
            on,
        ));
    }
    picker
}

/// A person of the assignee picker: the login is a part of the label, so Flux finds people by
/// their name or their login.
fn person(key: &str, display: &str, login: &str) -> picker::Item {
    picker::item(key, display).spans([span(display), span(&format!("  {login}")).tone(Tone::Dim)])
}

/// A sprint's state, in words.
fn sprint_state(status: &str) -> String {
    match status {
        "in_progress" | "inProgress" => tr("in progress"),
        "draft" => tr("planned"),
        other => other.to_string(),
    }
}

impl Tracker {
    /// A click on an editable property of the card.
    pub(super) fn edit_field(&mut self, window: &str, key: &str, id: &str, auth: &Auth) {
        let Some(issue) = self.issue_of(key) else {
            return;
        };
        // Where its picker opens.
        let at = &Place { window, key };
        let Some(field) = EditField::of(id) else {
            return self.edit_other_field(at, &issue, id, auth);
        };
        match field {
            EditField::Assignee => self.assignee_picker(at, &issue, auth),
            EditField::Priority => self.priority_picker(at, &issue, auth),
            EditField::Type => self.type_picker(at, &issue, auth),
            EditField::Deadline => self.deadline_picker(at, &issue),
            EditField::StoryPoints => self.points_picker(at, &issue),
            EditField::Sprint => self.sprint_picker(at, &issue, auth),
            EditField::Tags => {
                let id = tags_form(&issue.tags.join(", "), None).send();
                self.asked.insert(id, Asked::Tags(key.to_string()));
            }
            EditField::Components => self.components_picker(at, &issue, auth),
        }
    }

    fn open_field_picker(&mut self, at: &Place, field: EditField, picker: Picker) {
        let id = picker
            .under(at.window, &format!("fields/{}", field.id()))
            .open();
        self.pickers.insert(
            id,
            PickerPurpose::Field {
                task: at.key.to_string(),
                field,
            },
        );
    }

    /// The organization's people, read once.
    fn learn_users(&mut self, auth: &Auth) {
        if self.users.is_none() {
            match api::users(auth) {
                Ok(mut users) => {
                    users.sort_by_key(|user| user.display.to_lowercase());
                    self.users = Some(users);
                }
                Err(err) => log::warn(&format!("Users: {}", err.message())),
            }
        }
    }

    fn assignee_picker(&mut self, at: &Place, issue: &Issue, auth: &Auth) {
        self.learn_users(auth);
        let current = issue
            .assignee
            .as_ref()
            .map(|assignee| id_text(&assignee.id));
        let users = self.users.as_deref().unwrap_or_default();
        let picker = people_picker(
            self.me.as_ref(),
            users,
            current.as_deref(),
            &tr("No assignee"),
        );
        self.open_field_picker(at, EditField::Assignee, picker);
    }

    fn priority_picker(&mut self, at: &Place, issue: &Issue, auth: &Auth) {
        if self.priorities.is_empty() {
            match api::priorities(auth) {
                Ok(mut priorities) => {
                    priorities.sort_by_key(|priority| std::cmp::Reverse(priority.order));
                    self.priorities = priorities;
                }
                Err(err) => {
                    notify::warning(&tr("Couldn't read the priorities"), Some(&err.message()));
                    return;
                }
            }
        }
        let current = issue.priority.as_ref().map(Named::key_or_id);
        let items = self.priorities.iter().map(|priority: &Priority| {
            let item = picker::item(&format!("priority:{}", priority.key), &priority.display());
            let tone = super::facts::priority_tag(&Named {
                key: Some(priority.key.clone()),
                display: priority.display(),
                ..Named::default()
            })
            .map(|(_, tone)| tone)
            .unwrap_or(Tone::Normal);
            let item = item.spans([span(&priority.display()).tone(tone)]);
            if current.as_deref() == Some(priority.key.as_str()) {
                item.icon("check")
            } else {
                item
            }
        });
        let picker = Picker::menu().items(items);
        self.open_field_picker(at, EditField::Priority, picker);
    }

    fn type_picker(&mut self, at: &Place, issue: &Issue, auth: &Auth) {
        let Some(queue) = issue.queue.as_ref().and_then(|queue| queue.key.clone()) else {
            return;
        };
        if !self.issue_types.contains_key(&queue) {
            match api::issue_types(auth, &queue) {
                Ok(types) => {
                    self.issue_types.insert(queue.clone(), types);
                }
                Err(err) => {
                    notify::warning(&tr("Couldn't read the queue's types"), Some(&err.message()));
                    return;
                }
            }
        }
        let current = issue.kind.as_ref().map(Named::key_or_id);
        let types = self.issue_types.get(&queue).cloned().unwrap_or_default();
        if types.is_empty() {
            notify::info(&tr("The queue offers no other types"));
            return;
        }
        let items = types.iter().map(|kind| {
            let key = kind.key_or_id();
            let item = picker::item(&format!("type:{key}"), &kind.display);
            if current.as_deref() == Some(key.as_str()) {
                item.icon("check")
            } else {
                item
            }
        });
        let picker = Picker::menu().items(items);
        self.open_field_picker(at, EditField::Type, picker);
    }

    fn deadline_picker(&mut self, at: &Place, issue: &Issue) {
        let current = issue.deadline.as_deref().and_then(time::parse_date);
        let mut picker = date_menu(current);
        if current.is_some() {
            picker = picker.item(picker::item("clear", &tr("No Deadline")));
        }
        self.open_field_picker(at, EditField::Deadline, picker);
    }

    fn points_picker(&mut self, at: &Place, issue: &Issue) {
        let mut picker = Picker::menu();
        for points in [1.0, 2.0, 3.0, 5.0, 8.0, 13.0] {
            let text = facts::points(points);
            let item = picker::item(&format!("points:{text}"), &text);
            picker = picker.item(if issue.story_points == Some(points) {
                item.icon("check")
            } else {
                item
            });
        }
        picker = picker.item(picker::item("other", &tr("Other…")));
        if issue.story_points.is_some() {
            picker = picker.item(picker::item("clear", &tr("No Story Points")));
        }
        self.open_field_picker(at, EditField::StoryPoints, picker);
    }

    fn sprint_picker(&mut self, at: &Place, issue: &Issue, auth: &Auth) {
        let mut sprints: Vec<Sprint> = Vec::new();
        for board in &issue.boards {
            match api::sprints(auth, &id_text(&board.id)) {
                Ok(found) => {
                    // A finished sprint takes no tasks.
                    let finished = |sprint: &Sprint| {
                        sprint.archived || matches!(sprint.status.as_str(), "released" | "archived")
                    };
                    sprints.extend(found.into_iter().filter(|sprint| !finished(sprint)));
                }
                Err(err) => log::warn(&format!("Sprints: {}", err.message())),
            }
        }
        sprints.dedup_by(|a, b| id_text(&a.id) == id_text(&b.id));
        let current: Vec<String> = match &issue.sprint {
            Some(Value::Array(list)) => list.iter().map(|sprint| id_text(&sprint["id"])).collect(),
            Some(sprint) => vec![id_text(&sprint["id"])],
            None => Vec::new(),
        };
        if sprints.is_empty() && current.is_empty() {
            notify::info(&tr("The task's boards have no sprints to plan it into"));
            return;
        }
        let mut picker = Picker::menu();
        for sprint in &sprints {
            let id = id_text(&sprint.id);
            let item = picker::item(&format!("sprint:{id}"), &sprint.name)
                .detail(&sprint_state(&sprint.status));
            picker = picker.item(if current.contains(&id) {
                item.icon("check")
            } else {
                item
            });
        }
        if !current.is_empty() {
            picker = picker.item(picker::item("none", &tr("Out of the Sprint")));
        }
        self.open_field_picker(at, EditField::Sprint, picker);
    }

    fn components_picker(&mut self, at: &Place, issue: &Issue, auth: &Auth) {
        let Some(queue) = issue.queue.as_ref().and_then(|queue| queue.key.clone()) else {
            return;
        };
        if !self.components.contains_key(&queue) {
            match api::components(auth, &queue) {
                Ok(components) => {
                    self.components.insert(queue.clone(), components);
                }
                Err(err) => {
                    notify::warning(
                        &tr("Couldn't read the queue's components"),
                        Some(&err.message()),
                    );
                    return;
                }
            }
        }
        let components: Vec<Component> = self.components.get(&queue).cloned().unwrap_or_default();
        if components.is_empty() {
            notify::info(&tr("The queue has no components"));
            return;
        }
        let chosen: Vec<String> = issue.components.iter().map(|c| id_text(&c.id)).collect();
        let items = components.iter().map(|component| {
            let id = id_text(&component.id);
            let item = picker::item(&format!("component:{id}"), &component.name);
            if chosen.contains(&id) {
                item.icon("check").detail(&tr("click to remove"))
            } else {
                item
            }
        });
        let picker = if components.len() > 8 {
            Picker::new(&tr("Find a component")).items(items)
        } else {
            Picker::menu().items(items)
        };
        self.open_field_picker(at, EditField::Components, picker);
    }

    /// A click on one of the other fields of the card: a picker under it or a form, by its type.
    fn edit_other_field(&mut self, at: &Place, issue: &Issue, field: &str, auth: &Auth) {
        let metas = self.metas_of(issue);
        let Some(meta) = fields::find_meta(&metas, field) else {
            return;
        };
        let Some(kind) = fields::edit_kind(meta) else {
            return;
        };
        let name = meta.display();
        let current = issue.other.get(field).cloned().unwrap_or(Value::Null);
        let picker = match &kind {
            EditKind::User => {
                self.learn_users(auth);
                let users = self.users.as_deref().unwrap_or_default();
                let current = person_id(&current);
                people_picker(self.me.as_ref(), users, current.as_deref(), &tr("No One"))
            }
            EditKind::Date => {
                let current = current.as_str().and_then(time::parse_date);
                let picker = date_menu(current);
                if current.is_some() && !meta.schema.required {
                    picker.item(picker::item("clear", &tr("No Date")))
                } else {
                    picker
                }
            }
            EditKind::Choice(options) => {
                let current = crate::tracker::model::value_text(&current);
                let mut picker = Picker::menu();
                for option in options {
                    let item = picker::item(&format!("option:{option}"), option);
                    picker = picker.item(if *option == current {
                        item.icon("check")
                    } else {
                        item
                    });
                }
                if !current.is_empty() && !meta.schema.required {
                    picker = picker.item(picker::item("clear", &tr("None")));
                }
                picker
            }
            EditKind::Text | EditKind::Multiline | EditKind::Number { .. } => {
                let text = match &current {
                    Value::Number(number) => number.as_f64().map(facts::points).unwrap_or_default(),
                    other => crate::tracker::model::value_text(other),
                };
                let id = value_form(&name, &kind, &text, None).send();
                self.asked.insert(
                    id,
                    Asked::OtherField {
                        task: at.key.to_string(),
                        field: field.to_string(),
                        kind,
                    },
                );
                return;
            }
        };
        let id = picker.under(at.window, &format!("fields/{field}")).open();
        self.pickers.insert(
            id,
            PickerPurpose::OtherField {
                task: at.key.to_string(),
                field: field.to_string(),
            },
        );
    }

    /// What was chosen in the picker of one of the other fields.
    pub(super) fn other_field_picked(
        &mut self,
        task: &str,
        field: &str,
        choice: &str,
        auth: &Auth,
    ) {
        let value = match choice {
            "me" => match &self.me {
                Some(me) if !me.login.is_empty() => Value::String(me.login.clone()),
                Some(me) => Value::String(id_text(&me.uid)),
                None => return,
            },
            "none" | "clear" => Value::Null,
            "pick" => {
                let issue = self.issue_of(task);
                let current = issue
                    .as_ref()
                    .and_then(|issue| issue.other.get(field)?.as_str().map(str::to_string))
                    .unwrap_or_default();
                let name = issue
                    .as_ref()
                    .and_then(|issue| {
                        let metas = self.metas_of(issue);
                        fields::find_meta(&metas, field).map(|meta| meta.display())
                    })
                    .unwrap_or_else(|| field.to_string());
                let id = value_form(&name, &EditKind::Date, &current, None).send();
                self.asked.insert(
                    id,
                    Asked::OtherField {
                        task: task.to_string(),
                        field: field.to_string(),
                        kind: EditKind::Date,
                    },
                );
                return;
            }
            choice => {
                if let Some(handle) = choice.strip_prefix("user:") {
                    Value::String(handle.to_string())
                } else if let Some(day) = choice.strip_prefix("day:") {
                    Value::String(day.to_string())
                } else if let Some(option) = choice.strip_prefix("option:") {
                    Value::String(option.to_string())
                } else {
                    return;
                }
            }
        };
        self.apply_change(task, &other_change(field, value), auth);
    }

    /// The answer to the form of one of the other fields: the value, or the form again with what
    /// was wrong.
    pub(super) fn other_field_answered(
        &mut self,
        task: String,
        field: String,
        kind: EditKind,
        values: Values,
        auth: &Auth,
    ) {
        let now = time::now();
        let today = super::facts::today(now, time::offset_at(now));
        let text = match kind {
            EditKind::Multiline => values
                .get("value")
                .unwrap_or_default()
                .trim_end()
                .to_string(),
            _ => values.text("value"),
        };
        match parse_value(&kind, &text, today) {
            Ok(value) => self.apply_change(&task, &other_change(&field, value), auth),
            Err(error) => {
                let name = self
                    .issue_of(&task)
                    .and_then(|issue| {
                        let metas = self.metas_of(&issue);
                        fields::find_meta(&metas, &field).map(|meta| meta.display())
                    })
                    .unwrap_or_else(|| field.clone());
                let id = value_form(&name, &kind, &text, Some(&error)).send();
                self.asked
                    .insert(id, Asked::OtherField { task, field, kind });
            }
        }
    }

    /// What was chosen in a property's picker.
    pub(super) fn field_picked(&mut self, task: &str, field: EditField, choice: &str, auth: &Auth) {
        let issue = self.issue_of(task);
        let change = match (field, choice) {
            (EditField::Assignee, "me") => match &self.me {
                Some(me) if !me.login.is_empty() => assignee_change(Some(&me.login)),
                Some(me) => assignee_change(Some(&id_text(&me.uid))),
                None => return,
            },
            (EditField::Assignee, "none") => assignee_change(None),
            (EditField::Assignee, user) => match user.strip_prefix("user:") {
                Some(handle) => assignee_change(Some(handle)),
                None => return,
            },
            (EditField::Priority, priority) => match priority.strip_prefix("priority:") {
                Some(key) => priority_change(key),
                None => return,
            },
            (EditField::Type, kind) => match kind.strip_prefix("type:") {
                Some(key) => type_change(key),
                None => return,
            },
            (EditField::Deadline, "pick") => {
                let current = issue.and_then(|issue| issue.deadline).unwrap_or_default();
                let id = date_form(&current, None).send();
                self.asked.insert(id, Asked::Deadline(task.to_string()));
                return;
            }
            (EditField::Deadline, "clear") => deadline_change(None),
            (EditField::Deadline, day) => match day.strip_prefix("day:").and_then(time::parse_date)
            {
                Some(day) => deadline_change(Some(day)),
                None => return,
            },
            (EditField::StoryPoints, "other") => {
                let current = issue
                    .and_then(|issue| issue.story_points)
                    .map(facts::points)
                    .unwrap_or_default();
                let id = points_form(&current, None).send();
                self.asked.insert(id, Asked::StoryPoints(task.to_string()));
                return;
            }
            (EditField::StoryPoints, "clear") => story_points_change(None),
            (EditField::StoryPoints, points) => {
                match points.strip_prefix("points:").and_then(parse_points) {
                    Some(points) => story_points_change(Some(points)),
                    None => return,
                }
            }
            (EditField::Sprint, "none") => sprint_change(None),
            (EditField::Sprint, sprint) => match sprint.strip_prefix("sprint:") {
                Some(id) => sprint_change(Some(id)),
                None => return,
            },
            (EditField::Components, component) => {
                let Some(id) = component.strip_prefix("component:") else {
                    return;
                };
                let chosen = issue.is_some_and(|issue| {
                    issue
                        .components
                        .iter()
                        .any(|known| id_text(&known.id) == id)
                });
                component_change(id, !chosen)
            }
            (EditField::Tags, _) => return,
        };
        self.apply_change(task, &change, auth);
    }

    /// The answer to a property's form, or to Edit Task.
    pub(super) fn edit_form_answered(&mut self, asked: Asked, values: Values, auth: &Auth) {
        let now = time::now();
        let today = super::facts::today(now, time::offset_at(now));
        match asked {
            Asked::Deadline(key) => {
                let text = values.text("date");
                if text.is_empty() {
                    return self.apply_change(&key, &deadline_change(None), auth);
                }
                match parse_day(&text, today) {
                    Some(day) => self.apply_change(&key, &deadline_change(Some(day)), auth),
                    None => {
                        let error = tr("Write the date as 2026-10-20 or 20.10");
                        let id = date_form(&text, Some(&error)).send();
                        self.asked.insert(id, Asked::Deadline(key));
                    }
                }
            }
            Asked::StoryPoints(key) => {
                let text = values.text("points");
                if text.is_empty() {
                    return self.apply_change(&key, &story_points_change(None), auth);
                }
                match parse_points(&text) {
                    Some(points) => {
                        self.apply_change(&key, &story_points_change(Some(points)), auth)
                    }
                    None => {
                        let error = tr("Write a number: 3, 0.5");
                        let id = points_form(&text, Some(&error)).send();
                        self.asked.insert(id, Asked::StoryPoints(key));
                    }
                }
            }
            Asked::Tags(key) => {
                let tags = parse_tags(&values.text("tags"));
                self.apply_change(&key, &tags_change(&tags), auth);
            }
            Asked::EditTask(key) => {
                let Some(issue) = self.issue_of(&key) else {
                    return;
                };
                let summary = values.text("summary");
                let description = values.get("description").unwrap_or_default().to_string();
                if summary.is_empty() {
                    let id = task_form(&issue, Some(&summary), Some(&description))
                        .error(&tr("The task needs a title"))
                        .send();
                    self.asked.insert(id, Asked::EditTask(key));
                    return;
                }
                if let Some(change) = task_change(&issue, &summary, &description) {
                    self.apply_change(&key, &change, auth);
                }
            }
            Asked::OtherField { task, field, kind } => {
                self.other_field_answered(task, field, kind, values, auth)
            }
            Asked::CustomQuery | Asked::Close(_) | Asked::LogTime(_) => {}
        }
    }

    /// Edit Task: the title and the description in a form.
    pub(super) fn edit_task(&mut self, key: &str) {
        let Some(issue) = self.issue_of(key) else {
            return;
        };
        let id = task_form(&issue, None, None).send();
        self.asked.insert(id, Asked::EditTask(key.to_string()));
    }

    /// Sends a change of the task and shows it as Tracker returns it; the board and the list hear
    /// of it. A refusal is told, and the card stays as it was.
    fn apply_change(&mut self, key: &str, change: &Value, auth: &Auth) {
        match api::update(auth, key, change) {
            Ok(issue) => {
                let mut history_shown = false;
                if let Some(card) = self.cards.get_mut(key) {
                    card.issue = Some(issue);
                    card.history_loaded = false;
                    history_shown = card.tab == super::card::Tab::History;
                }
                if history_shown {
                    self.load_history(key, auth, false);
                }
                self.mark_changed(key);
            }
            Err(err) => {
                notify::warning(&trf("Couldn't change {0}", &[&key]), Some(&err.message()));
            }
        }
        self.render(auth);
    }
}

/// The quick choices of a day, from today (the current one checked), and Pick a Date…; a field
/// that can be emptied adds its own item.
fn date_menu(current: Option<Day>) -> Picker {
    let now = time::now();
    let today = super::facts::today(now, time::offset_at(now));
    let language = flux_plugin_api::host::i18n::language();
    let day_text = |day: Day| time::day_month(day.0, day.1, day.2, today.0, &language);
    let label = |choice: &str| match choice {
        "today" => tr("Today"),
        "tomorrow" => tr("Tomorrow"),
        "friday" => tr("End of the week"),
        "monday" => tr("Next week"),
        _ => tr("In two weeks"),
    };
    let mut picker = Picker::menu();
    for (choice, day) in deadline_choices(today) {
        let item =
            picker::item(&format!("day:{}", date_text(day)), &label(choice)).detail(&day_text(day));
        picker = picker.item(if current == Some(day) {
            item.icon("check")
        } else {
            item
        });
    }
    picker.item(picker::item("pick", &tr("Pick a Date…")))
}

/// The form of a value of one's own for one of the other fields, by its type.
fn value_form(name: &str, kind: &EditKind, text: &str, error: Option<&str>) -> Form {
    let form = Form::new(name, &tr("Set"));
    let form = match kind {
        EditKind::Multiline => form.multiline("value", name, text),
        EditKind::Number { .. } => form
            .text("value", name, text)
            .placeholder("3")
            .note("value-note", &tr("Empty — no value")),
        EditKind::Date => form
            .text("value", name, text)
            .placeholder(&tr("2026-10-20 or 20.10"))
            .note("value-note", &tr("Empty — no date")),
        _ => form
            .text("value", name, text)
            .note("value-note", &tr("Empty — no value")),
    };
    match error {
        Some(error) => form.error(error),
        None => form,
    }
}

/// The form of a date of one's own.
fn date_form(text: &str, error: Option<&str>) -> Form {
    let form = Form::new(&tr("Deadline"), &tr("Set"))
        .text("date", &tr("Date"), text)
        .placeholder(&tr("2026-10-20 or 20.10"))
        .note("date-note", &tr("Empty — no deadline"));
    match error {
        Some(error) => form.error(error),
        None => form,
    }
}

/// The form of story points of one's own.
fn points_form(text: &str, error: Option<&str>) -> Form {
    let form = Form::new(&tr("Story Points"), &tr("Set"))
        .text("points", &tr("Story points"), text)
        .placeholder("3")
        .note("points-note", &tr("Empty — no story points"));
    match error {
        Some(error) => form.error(error),
        None => form,
    }
}

/// The form of the tags.
fn tags_form(text: &str, error: Option<&str>) -> Form {
    let form = Form::new(&tr("Tags"), &tr("Save"))
        .text("tags", &tr("Tags"), text)
        .placeholder(&tr("backend, frontend"))
        .note(
            "tags-note",
            &tr("Separate the tags with commas; empty — no tags"),
        );
    match error {
        Some(error) => form.error(error),
        None => form,
    }
}

/// Edit Task: the title and the description (Markdown).
fn task_form(issue: &Issue, summary: Option<&str>, description: Option<&str>) -> Form {
    Form::new(&trf("Edit {0}", &[&issue.key]), &tr("Save"))
        .text("summary", &tr("Title"), summary.unwrap_or(&issue.summary))
        .multiline(
            "description",
            &tr("Description"),
            description.unwrap_or(issue.description.as_deref().unwrap_or_default()),
        )
        .placeholder(&tr("Markdown"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn properties_by_id() {
        for field in [
            EditField::Assignee,
            EditField::Priority,
            EditField::Type,
            EditField::Deadline,
            EditField::StoryPoints,
            EditField::Sprint,
            EditField::Tags,
            EditField::Components,
        ] {
            assert_eq!(EditField::of(field.id()), Some(field));
        }
        assert_eq!(EditField::of("author"), None);
    }

    #[test]
    fn people_are_found_by_name_or_login() {
        let person = |uid: u64, login: &str, display: &str| User {
            uid: json!(uid),
            login: login.into(),
            display: display.into(),
            ..User::default()
        };
        let me = Myself {
            uid: json!(1),
            login: "egor".into(),
            display: "Егор Агеев".into(),
            ..Myself::default()
        };
        let users = [
            person(1, "egor", "Егор Агеев"),
            person(2, "anna.petrova", "Анна Петрова"),
        ];
        let picker = people_picker(Some(&me), &users, Some("2"), "No assignee");
        let items = &picker.spec().items;
        // You first, then No assignee, then the others — you aren't among them twice.
        let keys: Vec<&str> = items.iter().map(|item| item.key.as_str()).collect();
        assert_eq!(keys, ["me", "none", "user:anna.petrova"]);
        // Flux's search matches the label: the name and the login are both in it.
        let label: String = items[2]
            .label
            .iter()
            .map(|span| span.text.as_str())
            .collect();
        assert_eq!(label, "Анна Петрова  anna.petrova");
        let checked: Vec<bool> = items.iter().map(|item| item.icon.is_some()).collect();
        assert_eq!(checked, [false, false, true]);
        let unassigned = people_picker(Some(&me), &users, None, "No assignee");
        assert_eq!(unassigned.spec().items[1].icon.as_deref(), Some("check"));
    }

    #[test]
    fn a_user_is_named_by_login() {
        let user = User {
            uid: json!(1120000000016772u64),
            login: "egor".into(),
            ..User::default()
        };
        assert_eq!(user.handle(), "egor");
        let user = User {
            uid: json!(1120000000016772u64),
            ..User::default()
        };
        assert_eq!(user.handle(), "1120000000016772");
    }
}
