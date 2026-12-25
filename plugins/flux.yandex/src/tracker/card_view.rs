//! A task's card, the same in the Tracker window and in a tab: the title; the status with its
//! transitions and the timer of the task in work; a button per agent action; the fields as aligned
//! properties — a click on an editable one changes it ([`super::edit`]) — the main ones, the rest
//! on demand; the description; the links; Comments | History. What is done rarely — Edit, Log
//! Time, Close — is in the menu of the header.

use flux_plugin_api::host::i18n;
use flux_plugin_api::view::*;
use flux_plugin_api::{tr, trf};

use super::card::{Card, Tab};
use super::facts::Field;
use super::list::MORE;
use super::model::{ChangelogEntry, Comment, Issue, Named, StatusKind};
use super::{Tracker, actions, facts, fields};
use crate::auth::Auth;
use crate::people::picture;
use crate::{entry, text as words, time};

/// The text of a tab is no wider than this.
const PAGE: u32 = 700;
/// Who wrote a comment.
const FACE: u32 = 24;
/// The fields every card shows, in this order; the others — on demand.
const MAIN_FIELDS: [&str; 5] = ["type", "priority", "assignee", "deadline", "sprint"];

/// The ids of the card's parts that other code names.
pub(super) const FIELDS: &str = "fields";
pub(super) const LINKS: &str = "links";
pub(super) const PARENT: &str = "parent";

impl Tracker {
    /// The card in the Tracker window.
    pub(super) fn side_view(&self, key: &str) -> Element {
        let mut children = vec![toolbar(
            "toolbar",
            [
                icon_button("back", "arrow-left", &tr("Back to the List")),
                icon_button("open-in-tab", "arrow-up-right", &tr("Open in a Tab")),
                icon_button(MORE, "more", &tr("Task Actions")),
            ],
        )];
        children.extend(self.card(key));
        column("root", children)
    }

    /// The card in a tab of its own.
    pub(super) fn tab_view(&self, key: &str, auth: &Auth) -> Element {
        if let Some(entry) = entry::view(&auth.entry(), None) {
            return column("root", [entry]);
        }
        let head = row(
            "head",
            [
                text("key", [span(key).code().tone(Tone::Muted)]),
                spacer("head-space"),
                icon_button("open-board", "icons/board.svg", &tr("Open Task Board")),
                icon_button(MORE, "more", &tr("Task Actions")),
            ],
        );
        let read = self.cards.get(key).is_some_and(|card| card.issue.is_some());
        if !read {
            return column("root", self.card(key));
        }
        let children = std::iter::once(head).chain(self.card(key));
        page("root", PAGE, children)
    }

    fn card(&self, key: &str) -> Vec<Element> {
        let Some(card) = self.cards.get(key) else {
            return Vec::new();
        };
        let Some(issue) = &card.issue else {
            return vec![match &card.trouble {
                Some(trouble) => entry::state(
                    "warning",
                    &trouble.title,
                    &trouble.hint,
                    Some(button("card-refresh", &tr("Try Again")).icon("refresh")),
                ),
                None => middle("loading", 200, [progress("loading-bar", None)]),
            }];
        };
        let mut children = Vec::new();
        children.extend(
            card.trouble
                .as_ref()
                .map(|trouble| note("problem", &trf("Couldn't refresh: {0}", &[&trouble.title]))),
        );
        children.push(title("title", &issue.summary));
        children.push(self.status_row(issue));
        let working = self.work.active_key().as_deref() == Some(key);
        children.push(self.action_buttons(working));
        children.push(divider("fields-divider"));
        self.fields_view(issue, &mut children);
        children.push(divider("description-divider"));
        children.push(heading("description-title", &tr("Description")));
        children.push(match issue.description.as_deref().map(str::trim) {
            Some(description) if !description.is_empty() => markdown("description", description),
            _ => note("no-description", &tr("No description")),
        });
        links_view(card, issue, &mut children);
        children.push(tabs_view(card));
        match card.tab {
            Tab::Comments => comments_view(card, &mut children),
            Tab::History => history_view(card, &mut children),
        }
        children
    }

    /// The status with its transitions; the task in work — for how long.
    fn status_row(&self, issue: &Issue) -> Element {
        let name = match issue.status_name() {
            "" => tr("No status"),
            name => name.to_string(),
        };
        let mut parts =
            vec![menu_badge("status", &name, status_tone(issue.status_kind())).look(Look::Status)];
        if let Some(task) = self.work.active().filter(|task| task.key == issue.key) {
            let spent = words::format_duration((task.seconds / 60) as u32, &i18n::language());
            let (text, tone) = match task.running {
                true => (trf("In work · {0}", &[&spent]), Tone::Success),
                false => (trf("The timer is paused · {0}", &[&spent]), Tone::Muted),
            };
            parts.push(status("work", &text, tone));
        }
        row("status-row", parts)
    }

    /// A button per action of the settings (or "Connect an agent…" if no agent is enabled); the
    /// one of the board stands out until the task is in work.
    fn action_buttons(&self, working: bool) -> Element {
        let Some(discuss_agent) = self.agents.first_enabled() else {
            let connect = button("connect-agent", &tr("Connect an agent…"))
                .icon("agents")
                .primary();
            return row("actions", [connect.into()]);
        };
        let all = actions::actions();
        let favorite = actions::favorite(&all).map(|action| action.name.clone());
        let mut buttons: Vec<Element> = Vec::new();
        for (index, action) in all.iter().enumerate() {
            let agent = self.agents.resolve(action);
            // Dative: "Sends {0} the prompt" — «Отправляет промпт агенту».
            let name = agent.map_or_else(|| tr("the agent"), |agent| agent.name.clone());
            let button = button(&format!("action-{index}"), &action.title())
                .icon(agent.map_or("agents", |agent| agent.icon.as_str()))
                .tooltip(&action_tooltip(action, &name));
            let next = !working && favorite.as_deref() == Some(action.name.as_str());
            buttons.push(match next {
                true => button.primary().into(),
                false => button.into(),
            });
        }
        buttons.push(
            button("discuss", &tr("Discuss"))
                .look(Look::Quiet)
                .tooltip(&trf(
                    "Discuss with {0}: the task goes along, you write the question",
                    &[&discuss_agent.name],
                ))
                .into(),
        );
        row("actions", buttons)
    }

    /// The main fields; the others — every one the task has, in Tracker's order — when asked for.
    fn fields_view(&self, issue: &Issue, children: &mut Vec<Element>) {
        let now = time::now();
        let offset = time::offset_at(now);
        let language = i18n::language();
        let all = facts::card_fields(issue, now, offset, &language);
        let (mut shown, mut rest) = main_first(all);
        rest.extend(fields::other_fields(
            issue,
            &self.metas_of(issue),
            now,
            offset,
            &language,
        ));
        let more = rest.len();
        if self.all_fields {
            shown.extend(rest);
        }
        let arrow = facts::priority_arrow(issue);
        let lines = shown
            .iter()
            .map(|field| {
                let mut value = Vec::new();
                if field.id == "priority" {
                    value.extend(arrow.map(|(arrow, tone)| span(&format!("{arrow} ")).tone(tone)));
                }
                if !field.value.is_empty() {
                    let tone = match field.id.as_str() {
                        "priority" => Tone::Normal,
                        _ => field.tone,
                    };
                    value.push(span(&field.value).tone(tone));
                }
                match field.editable {
                    true => editable_property(&field.id, &field.name, value),
                    false => property(&field.id, &field.name, value),
                }
            })
            .collect();
        children.push(properties(FIELDS, lines));
        if more > 0 {
            let label = match self.all_fields {
                true => tr("Fewer Fields"),
                false => trf("{0} More Fields", &[&more]),
            };
            children.push(button("more-fields", &label).look(Look::Link).into());
        }
    }
}

/// The main fields in their order, and the rest.
fn main_first(fields: Vec<Field>) -> (Vec<Field>, Vec<Field>) {
    let place = |field: &Field| MAIN_FIELDS.iter().position(|id| *id == field.id);
    let (mut main, rest): (Vec<Field>, Vec<Field>) =
        fields.into_iter().partition(|field| place(field).is_some());
    main.sort_by_key(place);
    (main, rest)
}

/// The tasks linked with this one: how, the key, the title; the parent first.
fn links_view(card: &Card, issue: &Issue, children: &mut Vec<Element>) {
    let line = |id: &str, relation: &str, task: &Named, state: Option<&Named>| {
        let key = task.key.clone().unwrap_or_default();
        let mut value = vec![
            span(&key).code().tone(Tone::Muted),
            span(&format!("  {}", words::ellipsis(&task.display, 80))),
        ];
        value.extend(state.map(|state| {
            let tone = match StatusKind::of(&state.key_or_id()) {
                StatusKind::New => Tone::Dim,
                kind => status_tone(kind),
            };
            span(&format!("  {}", state.display)).tone(tone)
        }));
        editable_property(id, relation, value)
    };
    let parent = issue.parent.as_ref().filter(|parent| parent.key.is_some());
    let mut lines: Vec<_> = parent
        .map(|parent| line(PARENT, &tr("The parent task"), parent, None))
        .into_iter()
        .collect();
    for (index, link) in card.links.iter().enumerate() {
        // Tracker names the parent among the links too.
        if parent.is_some_and(|parent| parent.key == link.object.key) {
            continue;
        }
        lines.push(line(
            &format!("link-{index}"),
            link.relation(),
            &link.object,
            link.status.as_ref(),
        ));
    }
    if !lines.is_empty() {
        children.push(heading("links-title", &tr("Links")));
        children.push(properties(LINKS, lines));
    }
}

fn tabs_view(card: &Card) -> Element {
    let part = |id: &str, label: &str, tab: Tab| {
        let part = button(id, label);
        match card.tab == tab {
            true => part.primary(),
            false => part,
        }
    };
    segments(
        "tabs",
        [
            part(
                "tab-comments",
                &trf("Comments · {0}", &[&card.comments.len()]),
                Tab::Comments,
            ),
            part("tab-history", &tr("History"), Tab::History),
        ],
    )
}

fn comments_view(card: &Card, children: &mut Vec<Element>) {
    if card.comments.is_empty() {
        children.push(note("no-comments", &tr("No comments yet")));
    }
    for (index, comment) in card.comments.iter().enumerate() {
        children.push(comment_view(index, comment));
    }
    children.push(multiline_field(
        "comment",
        &card.draft,
        Some(&tr("Write a comment…")),
    ));
    children.push(row(
        "comment-actions",
        [
            note("comment-hint", &tr("⌘↵ — send")),
            spacer("comment-space"),
            button("send-comment", &tr("Send"))
                .primary()
                .enabled(!card.draft.trim().is_empty())
                .into(),
        ],
    ));
}

fn comment_view(index: usize, comment: &Comment) -> Element {
    let id = format!("comment-{index}");
    said(
        &id,
        comment.created_by.as_ref(),
        comment.created_at.as_deref(),
        [markdown(&format!("{id}-text"), &comment.text)],
    )
}

/// What a person did, and when: their picture beside it.
fn said(
    id: &str,
    who: Option<&Named>,
    when: Option<&str>,
    what: impl IntoIterator<Item = Element>,
) -> Element {
    let name = who.map(|who| who.display.as_str()).unwrap_or_default();
    let now = time::now();
    let when = when
        .and_then(time::parse_iso)
        .map(|at| time::moment(at, now, time::offset_at(at), &i18n::language()))
        .unwrap_or_default();
    let head = text(
        &format!("{id}-head"),
        [
            span(name).bold(),
            span(&format!("  {when}")).tone(Tone::Dim),
        ],
    );
    let body = std::iter::once(head).chain(what);
    row(
        id,
        [
            avatar(&format!("{id}-face"), picture(name)).width(FACE),
            column(&format!("{id}-body"), body),
        ],
    )
}

fn history_view(card: &Card, children: &mut Vec<Element>) {
    if !card.history_loaded {
        children.push(progress("history-loading", None));
        return;
    }
    if card.history.is_empty() {
        children.push(note("no-history", &tr("No changes yet")));
    }
    // Newest first.
    for (index, entry) in card.history.iter().enumerate().rev() {
        children.push(change_view(index, entry));
    }
    if card.history_more {
        children.push(button("history-more", &tr("Show Older Changes")).into());
    }
}

fn change_view(index: usize, entry: &ChangelogEntry) -> Element {
    let id = format!("change-{index}");
    let line =
        |place: usize, words: &str| text(&format!("{id}-{place}"), [span(words).tone(Tone::Muted)]);
    let lines: Vec<Element> = match entry.fields.is_empty() {
        true => vec![line(0, &change_kind(&entry.kind))],
        false => entry
            .fields
            .iter()
            .enumerate()
            .map(|(place, change)| {
                let name = match change.field.display.as_str() {
                    "" => change.field.key_or_id(),
                    name => name.to_string(),
                };
                line(
                    place,
                    &actions::change_line(&name, &change.from, &change.to),
                )
            })
            .collect(),
    };
    said(
        &id,
        entry.updated_by.as_ref(),
        entry.updated_at.as_deref(),
        lines,
    )
}

/// The color of a status by its kind.
pub(crate) fn status_tone(kind: StatusKind) -> Tone {
    match kind {
        StatusKind::New => Tone::Normal,
        StatusKind::InProgress => Tone::Accent,
        StatusKind::Paused => Tone::Warning,
        StatusKind::Done => Tone::Success,
    }
}

/// An action's hint: its mode and whether it takes the task to work.
fn action_tooltip(action: &actions::Action, agent_name: &str) -> String {
    let mut parts = Vec::new();
    if action.start {
        parts.push(trf(
            "Takes the task to work, then sends {0} the prompt",
            &[&agent_name],
        ));
    } else {
        parts.push(trf("Sends {0} the prompt", &[&agent_name]));
    }
    if action.mode == actions::Mode::Plan {
        parts.push(tr("in plan mode"));
    }
    parts.join(" ")
}

/// A change without fields: what happened.
fn change_kind(kind: &str) -> String {
    match kind {
        "IssueCreated" => tr("Created the task"),
        "IssueCommentAdded" => tr("Added a comment"),
        "IssueCommentUpdated" => tr("Edited a comment"),
        "IssueLinked" => tr("Linked a task"),
        "IssueUnlinked" => tr("Removed a link"),
        "IssueAttachmentAdded" => tr("Attached a file"),
        "IssueWorkflow" => tr("Changed the status"),
        "IssueWorklogAdded" => tr("Logged time"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_main_fields_come_first_in_their_order() {
        let field = |id: &str| Field {
            id: id.into(),
            name: id.into(),
            value: String::new(),
            tone: Tone::Normal,
            editable: true,
        };
        let all = [
            "assignee", "tags", "priority", "type", "queue", "sprint", "deadline",
        ];
        let (main, rest) = main_first(all.map(field).into());
        let ids = |fields: &[Field]| -> Vec<String> {
            fields.iter().map(|field| field.id.clone()).collect()
        };
        assert_eq!(ids(&main), MAIN_FIELDS);
        assert_eq!(ids(&rest), ["tags", "queue"]);
    }
}
