//! Agent MCP tools (`[[tools]]` in `flux-plugin.toml`, API 0.7): lets any connected coding agent
//! (Claude Code, Google Gemini, …) read tasks, search Tracker, inspect boards/sprints/columns,
//! list queues, and — with an explicit user confirmation card (`tools::confirm`) — add comments
//! or change task statuses.

use std::collections::HashMap;

use flux_plugin_api::tools::{self, ConfirmChoice, Confirmation, ToolCall, ToolOutput};
#[cfg(not(test))]
use flux_plugin_api::{tr, trf};
use serde::Deserialize;

use crate::auth::Auth;
use crate::board::api as board_api;
use crate::board::model::{self as board_model, BoardInfo, Column, Me, Sprint};
use crate::client;
use crate::settings;
use crate::time;
use crate::tracker::api::{self as tracker_api, Search};
use crate::tracker::model::{
    ChangelogEntry, Comment, Issue, IssueLink, Queue, Transition, value_text,
};

#[cfg(test)]
fn tr(text: &str) -> String {
    text.to_string()
}

#[cfg(test)]
fn trf(template: &str, args: &[&dyn std::fmt::Display]) -> String {
    args.iter()
        .enumerate()
        .fold(template.to_string(), |text, (index, arg)| {
            text.replace(&format!("{{{index}}}"), &arg.to_string())
        })
}

/// Default `my-query` matching `flux-plugin.toml`.
const DEFAULT_MY_QUERY: &str = "Assignee: me() Resolution: empty() \"Sort by\": Updated DESC";
const ALL_MY_QUERY: &str = "Assignee: me() \"Sort by\": Updated DESC";
/// Rich task list fields returned by `my_tasks` and `search_tasks`.
const TOOL_LIST_FIELDS: &[&str] = &[
    "key",
    "summary",
    "status",
    "statusType",
    "type",
    "priority",
    "assignee",
    "sprint",
    "deadline",
    "tags",
    "storyPoints",
    "updatedAt",
];
/// Max tasks shown per list/search call.
const MAX_PER_PAGE: u32 = 100;
/// Max comment characters shown in confirmation preview or excerpt.
const MAX_EXCERPT_LINES: usize = 25;

/// Context passed from `Yandex` when answering tool calls.
pub struct ToolContext<'a> {
    pub active_board: Option<&'a str>,
    pub favorite_boards: &'a [String],
}

/// Pending write action awaiting user confirmation on a chat card.
enum PendingWrite {
    AddComment {
        key: String,
        summary: String,
        text: String,
    },
    TransitionTask {
        key: String,
        summary: String,
        from_status: String,
        transition_id: String,
        target_status: String,
        comment: Option<String>,
    },
}

/// Stateful handler for MCP tool calls and confirmation cards.
#[derive(Default)]
pub struct Tools {
    pending: HashMap<u64, PendingWrite>,
}

impl Tools {
    pub fn handle_call(&mut self, call: ToolCall, auth: &Auth, ctx: &ToolContext<'_>) {
        if let Err(msg) = check_auth(auth) {
            tools::respond(call.id, ToolOutput::error(&msg));
            return;
        }
        match call.tool.as_str() {
            "my_tasks" => self.my_tasks(call, auth),
            "search_tasks" => self.search_tasks(call, auth),
            "get_task" => self.get_task(call, auth),
            "list_boards" => self.list_boards(call, auth, ctx.favorite_boards),
            "get_board" => self.get_board(call, auth, ctx),
            "list_queues" => self.list_queues(call, auth),
            "add_comment" => self.propose_add_comment(call, auth),
            "transition_task" => self.propose_transition_task(call, auth),
            "task_action_prompt" => self.task_action_prompt(call, auth),
            other => tools::respond(
                call.id,
                ToolOutput::error(&format!("Unknown Yandex Tracker tool: {other}")),
            ),
        }
    }

    /// Executes or rejects a confirmed write call. Returns the mutated task key on success so
    /// Tracker and Board views invalidate their caches immediately.
    pub fn handle_confirmed(
        &mut self,
        call: u64,
        choice: ConfirmChoice,
        auth: &Auth,
    ) -> Option<String> {
        let pending = self.pending.remove(&call)?;
        if choice != ConfirmChoice::Confirmed {
            let output = match pending {
                PendingWrite::AddComment { key, .. } => ToolOutput::text(&format!(
                    "The user declined to post the comment on {key}. Do not retry unless asked."
                ))
                .summary(&trf("{0}: comment cancelled", &[&key])),
                PendingWrite::TransitionTask {
                    key, target_status, ..
                } => ToolOutput::text(&format!(
                    "The user declined to change {key} to \"{target_status}\". Do not retry unless asked."
                ))
                .summary(&trf("{0}: status change cancelled", &[&key])),
            };
            tools::respond(call, output);
            return None;
        }
        if let Err(msg) = check_auth(auth) {
            tools::respond(call, ToolOutput::error(&msg));
            return None;
        }
        match pending {
            PendingWrite::AddComment { key, summary, text } => {
                match tracker_api::add_comment(auth, &key, &text) {
                    Ok(comment) => {
                        let cid = crate::tracker::model::id_text(&comment.id);
                        let body = format!(
                            "Comment posted on {key} ({summary}).\nURL: {}\nComment ID: {cid}",
                            client::web_url(&key)
                        );
                        tools::respond(
                            call,
                            ToolOutput::text(&body)
                                .summary(&trf("Commented on {0}", &[&key]))
                                .excerpt(&text),
                        );
                        Some(key)
                    }
                    Err(err) => {
                        tools::respond(call, ToolOutput::error(&err.message()));
                        None
                    }
                }
            }
            PendingWrite::TransitionTask {
                key,
                summary,
                from_status,
                transition_id,
                target_status,
                comment,
            } => match tracker_api::execute_with_comment(
                auth,
                &key,
                &transition_id,
                comment.as_deref(),
            ) {
                Ok(()) => {
                    let mut body = format!(
                        "Changed status of {key} ({summary}): {from_status} -> {target_status}.\nURL: {}",
                        client::web_url(&key)
                    );
                    if comment.is_some() {
                        body.push_str("\nComment was attached.");
                    }
                    tools::respond(
                        call,
                        ToolOutput::text(&body)
                            .summary(&trf("{0} → {1}", &[&key, &target_status]))
                            .detail(&from_status),
                    );
                    Some(key)
                }
                Err(err) => {
                    tools::respond(call, ToolOutput::error(&err.message()));
                    None
                }
            },
        }
    }

    pub fn handle_cancelled(&mut self, call: u64) {
        self.pending.remove(&call);
    }

    // --- Read tools ---

    fn my_tasks(&self, call: ToolCall, auth: &Auth) {
        let args: MyTasksArgs = match call.parse() {
            Ok(args) => args,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err)),
        };
        let limit = args.limit.unwrap_or(50).clamp(1, MAX_PER_PAGE);
        let base_query = if args.include_closed.unwrap_or(false) {
            ALL_MY_QUERY.to_string()
        } else {
            settings::text(settings::MY_QUERY).unwrap_or_else(|| DEFAULT_MY_QUERY.to_string())
        };
        let query = build_my_tasks_query(&base_query, args.queue.as_deref());
        let me = tracker_api::myself(auth).ok();
        match tracker_api::search(auth, Search::Query(&query), limit, TOOL_LIST_FIELDS) {
            Ok((issues, total)) => {
                let mut text = String::new();
                if let Some(me) = me {
                    text.push_str(&format!(
                        "Signed-in user: {} (login: {})\n",
                        me.display, me.login
                    ));
                }
                text.push_str(&format!("Query: `{query}`\n\n"));
                text.push_str(&format_task_list(&issues, total, 1, limit));
                let summary = trf("My tasks — {0}", &[&issues.len()]);
                let detail = (total as usize > issues.len())
                    .then(|| trf("{0} of {1}", &[&issues.len(), &total]));
                let mut out = ToolOutput::text(&text)
                    .summary(&summary)
                    .excerpt(&short_list_excerpt(&issues));
                if let Some(detail) = detail {
                    out = out.detail(&detail);
                }
                tools::respond(call.id, out);
            }
            Err(err) => tools::respond(call.id, ToolOutput::error(&err.message())),
        }
    }

    fn search_tasks(&self, call: ToolCall, auth: &Auth) {
        let args: SearchTasksArgs = match call.parse() {
            Ok(args) => args,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err)),
        };
        let page = args.page.unwrap_or(1).max(1);
        let per_page = args.per_page.unwrap_or(30).clamp(1, MAX_PER_PAGE);
        let keys: Vec<String> = args
            .keys
            .unwrap_or_default()
            .into_iter()
            .map(|k| k.trim().to_ascii_uppercase())
            .filter(|k| !k.is_empty())
            .collect();
        let query = args
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_string);

        let result = if !keys.is_empty() {
            tracker_api::search_page(auth, Search::Keys(&keys), per_page, page, TOOL_LIST_FIELDS)
        } else if let Some(ref q) = query {
            tracker_api::search_page(auth, Search::Query(q), per_page, page, TOOL_LIST_FIELDS)
        } else {
            return tools::respond(
                call.id,
                ToolOutput::error("Provide either `query` or `keys` to search Yandex Tracker."),
            );
        };

        match result {
            Ok((issues, total)) => {
                let mut text = String::new();
                if let Some(ref q) = query {
                    text.push_str(&format!("Query: `{q}`\n\n"));
                } else {
                    text.push_str(&format!("Keys: {}\n\n", keys.join(", ")));
                }
                text.push_str(&format_task_list(&issues, total, page, per_page));
                let summary = trf("Found {0} tasks", &[&total]);
                let mut out = ToolOutput::text(&text)
                    .summary(&summary)
                    .excerpt(&short_list_excerpt(&issues));
                if let Some(ref q) = query {
                    out = out.detail(q);
                }
                tools::respond(call.id, out);
            }
            Err(err) => tools::respond(call.id, ToolOutput::error(&err.message())),
        }
    }

    fn get_task(&self, call: ToolCall, auth: &Auth) {
        let args: GetTaskArgs = match call.parse() {
            Ok(args) => args,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err)),
        };
        let key = args.key.trim().to_ascii_uppercase();
        let issue = match tracker_api::issue(auth, &key) {
            Ok(issue) => issue,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err.message())),
        };
        let links = if args.include_links.unwrap_or(true) {
            tracker_api::links(auth, &issue.key).unwrap_or_default()
        } else {
            Vec::new()
        };
        let comments = if args.include_comments.unwrap_or(true) {
            tracker_api::comments(auth, &issue.key).unwrap_or_default()
        } else {
            Vec::new()
        };
        let transitions = if args.include_transitions.unwrap_or(true) {
            tracker_api::transitions(auth, &issue.key).unwrap_or_default()
        } else {
            Vec::new()
        };
        let changelog = if args.include_changelog.unwrap_or(false) {
            tracker_api::changelog(auth, &issue.key, None, 20).unwrap_or_default()
        } else {
            Vec::new()
        };
        let comments_limit = args.comments_limit.unwrap_or(30).clamp(1, 100);
        let body = format_task_detail(
            &issue,
            &links,
            &comments,
            comments_limit,
            &transitions,
            &changelog,
        );
        let summary = format!("{} — {}", issue.key, issue.summary);
        let mut out = ToolOutput::text(&body).summary(&summary);
        if !issue.status_name().is_empty() {
            out = out.detail(issue.status_name());
        }
        tools::respond(call.id, out);
    }

    /// A task's prompt by the user's agent action (the plugin's settings → Agent actions): the
    /// action's text with the task's data filled in, the way the board hands it to an agent — for
    /// an automation's agent step. Without an action, every action with its prompt.
    fn task_action_prompt(&self, call: ToolCall, auth: &Auth) {
        let args: TaskActionPromptArgs = match call.parse() {
            Ok(args) => args,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err)),
        };
        let key = args.key.trim().to_ascii_uppercase();
        let actions = crate::tracker::actions::actions();
        let wanted = args
            .action
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        let chosen: Vec<&crate::tracker::actions::Action> = match wanted {
            Some(name) => {
                let found = actions.iter().find(|action| {
                    action.name.trim().eq_ignore_ascii_case(name)
                        || action.title().eq_ignore_ascii_case(name)
                });
                let Some(action) = found else {
                    let names = actions
                        .iter()
                        .map(|action| format!("\"{}\"", action.title()))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return tools::respond(
                        call.id,
                        ToolOutput::error(&format!(
                            "No agent action \"{name}\" in the Tracker's settings. The actions: {names}."
                        )),
                    );
                };
                vec![action]
            }
            None => actions.iter().collect(),
        };
        if chosen.is_empty() {
            return tools::respond(
                call.id,
                ToolOutput::error("The Tracker's settings have no agent actions."),
            );
        }
        let issue = match tracker_api::issue(auth, &key) {
            Ok(issue) => issue,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err.message())),
        };
        let links = tracker_api::links(auth, &issue.key).unwrap_or_default();
        let comments = tracker_api::comments(auth, &issue.key).unwrap_or_default();
        let branch = crate::tracker::work::new_branch_name(&issue);
        let data = crate::tracker::actions::PromptData {
            issue: &issue,
            links: &links,
            comments: &comments,
            branch: &branch,
        };
        let fill = |action: &crate::tracker::actions::Action| {
            crate::tracker::actions::fill_prompt(&action.prompt, &data)
        };
        let (body, summary) = match (wanted, chosen.as_slice()) {
            (Some(_), [action]) => (fill(action), format!("{}: {}", issue.key, action.title())),
            _ => (
                chosen
                    .iter()
                    .map(|action| format!("## {}\n\n{}", action.title(), fill(action)))
                    .collect::<Vec<_>>()
                    .join("\n\n"),
                format!("{} — {}", issue.key, issue.summary),
            ),
        };
        tools::respond(call.id, ToolOutput::text(&body).summary(&summary));
    }

    fn list_boards(&self, call: ToolCall, auth: &Auth, favorites: &[String]) {
        match board_api::boards(auth) {
            Ok(boards) => {
                let text = format_boards(&boards, favorites);
                let summary = trf("Boards — {0}", &[&boards.len()]);
                tools::respond(call.id, ToolOutput::text(&text).summary(&summary));
            }
            Err(err) => tools::respond(call.id, ToolOutput::error(&err.message())),
        }
    }

    fn get_board(&self, call: ToolCall, auth: &Auth, ctx: &ToolContext<'_>) {
        let args: GetBoardArgs = match call.parse() {
            Ok(args) => args,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err)),
        };
        let boards = match board_api::boards(auth) {
            Ok(boards) => boards,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err.message())),
        };
        let Some(board) = resolve_board(
            &boards,
            args.board.as_deref(),
            ctx.active_board,
            ctx.favorite_boards,
        ) else {
            return tools::respond(
                call.id,
                ToolOutput::error(
                    "Board not found. Call list_boards first to see available boards and IDs.",
                ),
            );
        };
        let columns = match board_api::columns(auth, &board.key()) {
            Ok(columns) => columns,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err.message())),
        };
        // Not "no sprints" on a failure: the board would come without its sprint's filter.
        let sprints = match board_api::sprints(auth, &board.key()) {
            Ok(sprints) => sprints,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err.message())),
        };
        let selected_sprint = match args.sprint.as_deref().map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("all") => None,
            Some(wanted) if !wanted.is_empty() => match resolve_sprint(&sprints, wanted) {
                Some(found) => Some(found),
                None => {
                    let available: Vec<String> = sprints
                        .iter()
                        .filter(|s| !s.archived)
                        .map(|s| format!("{} (id={}, status={})", s.name, s.key(), s.status))
                        .collect();
                    return tools::respond(
                        call.id,
                        ToolOutput::error(&format!(
                            "Sprint \"{wanted}\" not found on board \"{}\". Available sprints: {}",
                            board.name,
                            if available.is_empty() {
                                "none".to_string()
                            } else {
                                available.join(", ")
                            }
                        )),
                    );
                }
            },
            _ => board_model::current_sprint(&sprints, &today()),
        };
        let (mut tasks, total) = match board_api::tasks(auth, &board, selected_sprint.as_ref()) {
            Ok(res) => res,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err.message())),
        };
        if let Some(sprint) = &selected_sprint
            && tasks.iter().any(|t| t.sprint.is_some())
        {
            tasks.retain(|t| board_model::in_sprint(t, sprint));
        }
        let only_mine = args.only_mine.unwrap_or(false);
        if only_mine && let Ok(me_val) = board_api::myself(auth) {
            let me = Me::from_myself(&me_val);
            tasks.retain(|t| me.owns(t));
        }
        let text = format_board_detail(
            &board,
            &columns,
            selected_sprint.as_ref(),
            &sprints,
            &tasks,
            total,
            only_mine,
        );
        let summary = trf("Board “{0}”: {1} tasks", &[&board.name, &tasks.len()]);
        let mut out = ToolOutput::text(&text).summary(&summary);
        if let Some(sprint) = &selected_sprint {
            out = out.detail(&sprint.name);
        }
        tools::respond(call.id, out);
    }

    fn list_queues(&self, call: ToolCall, auth: &Auth) {
        match tracker_api::queues(auth) {
            Ok(queues) => {
                let text = format_queues(&queues);
                let summary = trf("Queues — {0}", &[&queues.len()]);
                tools::respond(call.id, ToolOutput::text(&text).summary(&summary));
            }
            Err(err) => tools::respond(call.id, ToolOutput::error(&err.message())),
        }
    }

    // --- Write tools (always confirmed via card) ---

    fn propose_add_comment(&mut self, call: ToolCall, auth: &Auth) {
        let args: AddCommentArgs = match call.parse() {
            Ok(args) => args,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err)),
        };
        let text = args.text.trim().to_string();
        if text.is_empty() {
            return tools::respond(call.id, ToolOutput::error("Comment text cannot be empty."));
        }
        let key = args.key.trim().to_ascii_uppercase();
        let issue = match tracker_api::issue(auth, &key) {
            Ok(issue) => issue,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err.message())),
        };
        let card = Confirmation::new(
            &trf("Comment on {0}", &[&issue.key]),
            &text,
            &tr("Post Comment"),
            &tr("Don't Post"),
        )
        .subtitle(&issue.summary);
        match tools::confirm(call.id, &card) {
            Ok(()) => {
                self.pending.insert(
                    call.id,
                    PendingWrite::AddComment {
                        key: issue.key,
                        summary: issue.summary,
                        text,
                    },
                );
            }
            Err(err) => tools::respond(call.id, ToolOutput::error(&err)),
        }
    }

    fn propose_transition_task(&mut self, call: ToolCall, auth: &Auth) {
        let args: TransitionTaskArgs = match call.parse() {
            Ok(args) => args,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err)),
        };
        let key = args.key.trim().to_ascii_uppercase();
        let issue = match tracker_api::issue(auth, &key) {
            Ok(issue) => issue,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err.message())),
        };
        let transitions = match tracker_api::transitions(auth, &issue.key) {
            Ok(list) => list,
            Err(err) => return tools::respond(call.id, ToolOutput::error(&err.message())),
        };
        let Some(chosen) = resolve_transition(&transitions, &args.transition) else {
            let valid: Vec<String> = transitions
                .iter()
                .map(|t| {
                    let to =
                        t.to.as_ref()
                            .map(|n| n.display.as_str())
                            .unwrap_or(&t.display);
                    format!("`{}` -> {to}", t.id)
                })
                .collect();
            return tools::respond(
                call.id,
                ToolOutput::error(&format!(
                    "Transition \"{}\" is not available for {} (current status: {}). Available transitions: {}",
                    args.transition,
                    issue.key,
                    issue.status_name(),
                    if valid.is_empty() {
                        "none".to_string()
                    } else {
                        valid.join(", ")
                    }
                )),
            );
        };
        let from_status = issue.status_name().to_string();
        let target_status = chosen
            .to
            .as_ref()
            .filter(|n| !n.display.is_empty())
            .map(|n| n.display.clone())
            .unwrap_or_else(|| chosen.display.clone());
        let comment = args
            .comment
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        let mut preview = format!("{from_status} → {target_status}");
        if let Some(ref c) = comment {
            preview.push_str("\n\n");
            preview.push_str(c);
        }
        let card = Confirmation::new(
            &trf("Change status of {0}", &[&issue.key]),
            &preview,
            &tr("Change Status"),
            &tr("Cancel"),
        )
        .subtitle(&issue.summary);
        match tools::confirm(call.id, &card) {
            Ok(()) => {
                self.pending.insert(
                    call.id,
                    PendingWrite::TransitionTask {
                        key: issue.key,
                        summary: issue.summary,
                        from_status,
                        transition_id: chosen.id.clone(),
                        target_status,
                        comment,
                    },
                );
            }
            Err(err) => tools::respond(call.id, ToolOutput::error(&err)),
        }
    }
}

// --- Arguments ---

#[derive(Deserialize, Default)]
struct MyTasksArgs {
    queue: Option<String>,
    limit: Option<u32>,
    include_closed: Option<bool>,
}

#[derive(Deserialize, Default)]
struct SearchTasksArgs {
    query: Option<String>,
    keys: Option<Vec<String>>,
    page: Option<u32>,
    per_page: Option<u32>,
}

#[derive(Deserialize)]
struct TaskActionPromptArgs {
    key: String,
    #[serde(default)]
    action: Option<String>,
}

#[derive(Deserialize)]
struct GetTaskArgs {
    key: String,
    include_comments: Option<bool>,
    comments_limit: Option<usize>,
    include_links: Option<bool>,
    include_transitions: Option<bool>,
    include_changelog: Option<bool>,
}

#[derive(Deserialize, Default)]
struct GetBoardArgs {
    board: Option<String>,
    sprint: Option<String>,
    only_mine: Option<bool>,
}

#[derive(Deserialize)]
struct AddCommentArgs {
    key: String,
    text: String,
}

#[derive(Deserialize)]
struct TransitionTaskArgs {
    key: String,
    transition: String,
    comment: Option<String>,
}

// --- Pure helpers ---

fn check_auth(auth: &Auth) -> Result<(), String> {
    if auth.headers().is_none() {
        return Err(
            "Yandex Tracker is not signed in. Sign in via Settings -> Plugins -> Yandex Tracker."
                .to_string(),
        );
    }
    if auth.organization().is_none() {
        return Err(
            "No Yandex Tracker organization is selected. Choose one in Settings -> Plugins -> Yandex Tracker."
                .to_string(),
        );
    }
    Ok(())
}

fn today() -> String {
    let now = time::now();
    let date = time::civil(now, time::offset_at(now));
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

/// Prepends `Queue: <queue>` to a Tracker query while keeping any trailing `"Sort by": ...` clause.
fn build_my_tasks_query(base: &str, queue: Option<&str>) -> String {
    let Some(queue) = queue.map(str::trim).filter(|q| !q.is_empty()) else {
        return base.to_string();
    };
    let clean: String = queue
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect::<String>()
        .to_ascii_uppercase();
    if clean.is_empty() {
        return base.to_string();
    }
    let lower = base.to_ascii_lowercase();
    if let Some(pos) = lower.find("\"sort by\":") {
        let head = base[..pos].trim();
        let tail = base[pos..].trim();
        format!("Queue: {clean} AND ({head}) {tail}")
    } else {
        format!("Queue: {clean} AND ({base})")
    }
}

fn format_task_line(issue: &Issue) -> String {
    let mut meta = Vec::new();
    if !issue.status_name().is_empty() {
        meta.push(issue.status_name().to_string());
    }
    if let Some(p) = &issue.priority
        && !p.display.is_empty()
    {
        meta.push(p.display.clone());
    }
    if let Some(kind) = &issue.kind
        && !kind.display.is_empty()
    {
        meta.push(kind.display.clone());
    }
    if let Some(assignee) = &issue.assignee
        && !assignee.display.is_empty()
    {
        meta.push(format!("assignee: {}", assignee.display));
    }
    let sprint = issue.sprint_name();
    if !sprint.is_empty() {
        meta.push(format!("sprint: {sprint}"));
    }
    if let Some(deadline) = &issue.deadline
        && !deadline.is_empty()
    {
        meta.push(format!("deadline: {deadline}"));
    }
    if let Some(sp) = issue.story_points {
        meta.push(format!("{sp} SP"));
    }
    if !issue.tags.is_empty() {
        meta.push(format!("tags: {}", issue.tags.join(", ")));
    }
    if meta.is_empty() {
        format!("- **{}** — {}", issue.key, issue.summary)
    } else {
        format!(
            "- **{}** — {} ({})",
            issue.key,
            issue.summary,
            meta.join(" · ")
        )
    }
}

fn format_task_list(issues: &[Issue], total: u32, page: u32, per_page: u32) -> String {
    if issues.is_empty() {
        return "No matching tasks found.".to_string();
    }
    let mut out = format!(
        "Showing {} tasks (page {page}, total matching: {total}):\n\n",
        issues.len()
    );
    for issue in issues {
        out.push_str(&format_task_line(issue));
        out.push('\n');
    }
    let shown_so_far = (page.saturating_sub(1) * per_page) + issues.len() as u32;
    if total > shown_so_far {
        out.push_str(&format!(
            "\nMore results available: call search_tasks with page={}.",
            page + 1
        ));
    }
    out.trim_end().to_string()
}

fn short_list_excerpt(issues: &[Issue]) -> String {
    let mut lines: Vec<String> = issues
        .iter()
        .take(MAX_EXCERPT_LINES)
        .map(|issue| {
            if issue.status_name().is_empty() {
                format!("- **{}** — {}", issue.key, issue.summary)
            } else {
                format!(
                    "- **{}** — {} · *{}*",
                    issue.key,
                    issue.summary,
                    issue.status_name()
                )
            }
        })
        .collect();
    if issues.len() > MAX_EXCERPT_LINES {
        lines.push(format!("… and {} more", issues.len() - MAX_EXCERPT_LINES));
    }
    lines.join("\n")
}

fn format_task_detail(
    issue: &Issue,
    links: &[IssueLink],
    comments: &[Comment],
    comments_limit: usize,
    transitions: &[Transition],
    changelog: &[ChangelogEntry],
) -> String {
    fn named(n: &Option<crate::tracker::model::Named>) -> &str {
        n.as_ref().map(|v| v.display.as_str()).unwrap_or("")
    }
    let mut out = format!("# {} — {}\n\n", issue.key, issue.summary);
    out.push_str(&format!("- URL: {}\n", client::web_url(&issue.key)));
    let fields = [
        ("Status", issue.status_name().to_string()),
        ("Type", named(&issue.kind).to_string()),
        ("Priority", named(&issue.priority).to_string()),
        ("Queue", named(&issue.queue).to_string()),
        ("Assignee", named(&issue.assignee).to_string()),
        ("Author", named(&issue.created_by).to_string()),
        ("Resolution", named(&issue.resolution).to_string()),
        ("Sprint", issue.sprint_name()),
        ("Deadline", issue.deadline.clone().unwrap_or_default()),
        (
            "Story points",
            issue
                .story_points
                .map(|sp| sp.to_string())
                .unwrap_or_default(),
        ),
        ("Tags", issue.tags.join(", ")),
        (
            "Components",
            issue
                .components
                .iter()
                .map(|c| c.display.as_str())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        (
            "Parent",
            issue
                .parent
                .as_ref()
                .map(|p| match &p.key {
                    Some(k) if !p.display.is_empty() => format!("{k} — {}", p.display),
                    Some(k) => k.clone(),
                    None => p.display.clone(),
                })
                .unwrap_or_default(),
        ),
        (
            "Updated",
            issue
                .updated_at
                .as_deref()
                .map(|s| s.get(..16).unwrap_or(s).replace('T', " "))
                .unwrap_or_default(),
        ),
    ];
    for (label, value) in fields {
        if !value.is_empty() {
            out.push_str(&format!("- {label}: {value}\n"));
        }
    }

    if let Some(desc) = issue.description.as_deref().map(str::trim)
        && !desc.is_empty()
    {
        out.push_str("\n## Description\n\n");
        out.push_str(desc);
        out.push('\n');
    }

    if !links.is_empty() {
        out.push_str("\n## Links\n\n");
        for link in links {
            let status = link
                .status
                .as_ref()
                .filter(|s| !s.display.is_empty())
                .map(|s| format!(" [{}]", s.display))
                .unwrap_or_default();
            let assignee = link
                .assignee
                .as_ref()
                .filter(|a| !a.display.is_empty())
                .map(|a| format!(" ({})", a.display))
                .unwrap_or_default();
            out.push_str(&format!(
                "- {}: **{}** — {}{status}{assignee}\n",
                link.relation(),
                link.object.key.as_deref().unwrap_or_default(),
                link.object.display
            ));
        }
    }

    if !transitions.is_empty() {
        out.push_str("\n## Available Transitions\n\n");
        for t in transitions {
            let to =
                t.to.as_ref()
                    .filter(|n| !n.display.is_empty())
                    .map(|n| {
                        let key_hint = n
                            .key
                            .as_deref()
                            .map(|k| format!(" ({k})"))
                            .unwrap_or_default();
                        format!("{}{key_hint}", n.display)
                    })
                    .unwrap_or_else(|| t.display.clone());
            out.push_str(&format!("- `{}` → {to}\n", t.id));
        }
    }

    if !comments.is_empty() {
        let skip = comments.len().saturating_sub(comments_limit);
        out.push_str(&format!(
            "\n## Comments (showing {} of {})\n\n",
            comments.len() - skip,
            comments.len()
        ));
        for comment in &comments[skip..] {
            let author = named(&comment.created_by);
            let date = comment
                .created_at
                .as_deref()
                .map(|at| at.get(..16).unwrap_or(at).replace('T', " "))
                .unwrap_or_default();
            out.push_str(&format!(
                "### {author} ({date})\n{}\n\n",
                comment.text.trim()
            ));
        }
    }

    if !changelog.is_empty() {
        out.push_str("\n## Recent Changes\n\n");
        for entry in changelog {
            let author = named(&entry.updated_by);
            let date = entry
                .updated_at
                .as_deref()
                .map(|at| at.get(..16).unwrap_or(at).replace('T', " "))
                .unwrap_or_default();
            let details: Vec<String> = entry
                .fields
                .iter()
                .map(|f| {
                    let from = value_text(&f.from);
                    let to = value_text(&f.to);
                    format!("{}: {} -> {}", f.field.display, from, to)
                })
                .collect();
            if !details.is_empty() {
                out.push_str(&format!("- {date} {author}: {}\n", details.join("; ")));
            }
        }
    }

    out.trim_end().to_string()
}

fn format_boards(boards: &[BoardInfo], favorites: &[String]) -> String {
    if boards.is_empty() {
        return "No boards found in Yandex Tracker.".to_string();
    }
    let mut out = format!("Found {} boards:\n\n", boards.len());
    for board in boards {
        let key = board.key();
        let star = if favorites.contains(&key) { " ★" } else { "" };
        let updated = board
            .updated_at
            .as_deref()
            .and_then(|s| s.get(..10))
            .map(|d| format!(" · updated {d}"))
            .unwrap_or_default();
        out.push_str(&format!("- `{key}` — **{}**{star}{updated}\n", board.name));
    }
    out.trim_end().to_string()
}

fn resolve_board(
    boards: &[BoardInfo],
    wanted: Option<&str>,
    active_board: Option<&str>,
    favorites: &[String],
) -> Option<BoardInfo> {
    if let Some(query) = wanted.map(str::trim).filter(|s| !s.is_empty()) {
        // Exact id match first, then case-insensitive exact name, then substring name match.
        if let Some(found) = boards.iter().find(|b| b.key() == query) {
            return Some(found.clone());
        }
        let lower = query.to_lowercase();
        if let Some(found) = boards.iter().find(|b| b.name.to_lowercase() == lower) {
            return Some(found.clone());
        }
        return boards
            .iter()
            .find(|b| b.name.to_lowercase().contains(&lower))
            .cloned();
    }
    if let Some(key) = active_board
        && let Some(found) = boards.iter().find(|b| b.key() == key)
    {
        return Some(found.clone());
    }
    favorites
        .iter()
        .find_map(|key| boards.iter().find(|b| &b.key() == key))
        .or_else(|| {
            boards
                .iter()
                .filter(|b| b.updated_at.is_some())
                .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        })
        .or_else(|| boards.first())
        .cloned()
}

fn resolve_sprint(sprints: &[Sprint], wanted: &str) -> Option<Sprint> {
    if let Some(found) = sprints.iter().find(|s| s.key() == wanted) {
        return Some(found.clone());
    }
    let lower = wanted.to_lowercase();
    sprints
        .iter()
        .find(|s| s.name.to_lowercase() == lower)
        .or_else(|| {
            sprints
                .iter()
                .find(|s| !s.archived && s.name.to_lowercase().contains(&lower))
        })
        .cloned()
}

fn format_board_detail(
    board: &BoardInfo,
    columns: &[Column],
    sprint: Option<&Sprint>,
    all_sprints: &[Sprint],
    tasks: &[Issue],
    total: usize,
    only_mine: bool,
) -> String {
    let mut out = format!("# Board: {} (id={})\n\n", board.name, board.key());
    out.push_str(&format!(
        "- URL: {}agile/board/{}\n",
        client::WEB,
        board.key()
    ));
    if let Some(sprint) = sprint {
        let dates = match (&sprint.start_date, &sprint.end_date) {
            (Some(s), Some(e)) => format!(
                " ({} .. {})",
                s.get(..10).unwrap_or(s),
                e.get(..10).unwrap_or(e)
            ),
            _ => String::new(),
        };
        out.push_str(&format!(
            "- Sprint: **{}** (id={}, status={}){dates}\n",
            sprint.name,
            sprint.key(),
            sprint.status
        ));
    }
    let active_sprints: Vec<String> = all_sprints
        .iter()
        .filter(|s| !s.archived && !s.status.eq_ignore_ascii_case("released"))
        .map(|s| format!("{} (id={}, {})", s.name, s.key(), s.status))
        .collect();
    if active_sprints.len() > 1 {
        out.push_str(&format!(
            "- Other active/planned sprints: {}\n",
            active_sprints.join(", ")
        ));
    }
    if only_mine {
        out.push_str("- Filter: only tasks assigned to signed-in user\n");
    }
    out.push_str(&format!("- Tasks shown: {}", tasks.len()));
    if total > tasks.len() && !only_mine {
        out.push_str(&format!(" (board total before sprint/page limit: {total})"));
    }
    out.push_str("\n\n");

    let lanes = board_model::arrange(columns, tasks, "Other statuses");
    for lane in lanes {
        out.push_str(&format!("## {} ({})\n\n", lane.name, lane.tasks.len()));
        if lane.tasks.is_empty() {
            out.push_str("_Empty_\n\n");
        } else {
            for task in &lane.tasks {
                out.push_str(&format_task_line(task));
                out.push('\n');
            }
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

fn format_queues(queues: &[Queue]) -> String {
    if queues.is_empty() {
        return "No queues found in Yandex Tracker.".to_string();
    }
    let mut out = format!("Found {} queues:\n\n", queues.len());
    for queue in queues {
        out.push_str(&format!("- `{}` — {}\n", queue.key, queue.name));
    }
    out.trim_end().to_string()
}

/// Resolves a transition by exact id, target status key, transition display name, or target status
/// display name (case-insensitive).
fn resolve_transition<'a>(transitions: &'a [Transition], query: &str) -> Option<&'a Transition> {
    let q = query.trim();
    if q.is_empty() {
        return None;
    }
    let lower = q.to_lowercase();
    transitions
        .iter()
        .find(|t| t.id.eq_ignore_ascii_case(q))
        .or_else(|| {
            transitions.iter().find(|t| {
                t.to.as_ref()
                    .and_then(|to| to.key.as_deref())
                    .is_some_and(|k| k.eq_ignore_ascii_case(q))
            })
        })
        .or_else(|| {
            transitions.iter().find(|t| {
                t.display.to_lowercase() == lower
                    || t.to
                        .as_ref()
                        .is_some_and(|to| to.display.to_lowercase() == lower)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::model::Named;
    use serde_json::json;

    #[test]
    fn prepends_queue_before_sort_by_in_my_tasks_query() {
        assert_eq!(
            build_my_tasks_query(DEFAULT_MY_QUERY, None),
            DEFAULT_MY_QUERY
        );
        assert_eq!(
            build_my_tasks_query(DEFAULT_MY_QUERY, Some("de")),
            "Queue: DE AND (Assignee: me() Resolution: empty()) \"Sort by\": Updated DESC"
        );
        assert_eq!(
            build_my_tasks_query("Assignee: me()", Some("BACK")),
            "Queue: BACK AND (Assignee: me())"
        );
    }

    #[test]
    fn resolves_board_by_id_name_active_or_favorite() {
        let boards = vec![
            BoardInfo {
                id: json!(10),
                name: "Backend Team".into(),
                updated_at: Some("2026-10-01".into()),
                ..BoardInfo::default()
            },
            BoardInfo {
                id: json!(85),
                name: "Frontend".into(),
                updated_at: Some("2026-11-01".into()),
                ..BoardInfo::default()
            },
        ];
        let favs = vec!["10".to_string()];
        assert_eq!(
            resolve_board(&boards, Some("85"), Some("10"), &favs)
                .unwrap()
                .key(),
            "85"
        );
        assert_eq!(
            resolve_board(&boards, Some("backend"), None, &[])
                .unwrap()
                .key(),
            "10"
        );
        assert_eq!(
            resolve_board(&boards, None, Some("85"), &favs)
                .unwrap()
                .key(),
            "85"
        );
        assert_eq!(
            resolve_board(&boards, None, None, &favs).unwrap().key(),
            "10"
        );
    }

    #[test]
    fn resolves_transition_by_id_status_key_or_display() {
        let transitions = vec![
            Transition {
                id: "start_progress".into(),
                display: "Start Progress".into(),
                to: Some(Named {
                    id: json!("2"),
                    key: Some("inProgress".into()),
                    display: "В работе".into(),
                }),
            },
            Transition {
                id: "resolve".into(),
                display: "Resolve".into(),
                to: Some(Named {
                    id: json!("3"),
                    key: Some("resolved".into()),
                    display: "Решён".into(),
                }),
            },
        ];
        assert_eq!(
            resolve_transition(&transitions, "start_progress")
                .unwrap()
                .id,
            "start_progress"
        );
        assert_eq!(
            resolve_transition(&transitions, "inProgress").unwrap().id,
            "start_progress"
        );
        assert_eq!(
            resolve_transition(&transitions, "в работе").unwrap().id,
            "start_progress"
        );
        assert!(resolve_transition(&transitions, "unknown").is_none());
    }

    #[test]
    fn formats_task_detail_with_links_transitions_and_comments() {
        let issue = Issue {
            key: "DE-42".into(),
            summary: "Fix board cache".into(),
            description: Some("Board shows stale tasks.".into()),
            status: Some(Named {
                id: json!("1"),
                key: Some("open".into()),
                display: "Открыт".into(),
            }),
            ..Issue::default()
        };
        let transitions = vec![Transition {
            id: "start".into(),
            display: "Take".into(),
            to: Some(Named {
                id: json!("2"),
                key: Some("inProgress".into()),
                display: "В работе".into(),
            }),
        }];
        let comments = vec![Comment {
            id: json!(1),
            text: "Looks urgent".into(),
            created_by: Some(Named {
                display: "Egor".into(),
                ..Named::default()
            }),
            created_at: Some("2026-12-01T10:00:00.000+0000".into()),
        }];
        let md = format_task_detail(&issue, &[], &comments, 10, &transitions, &[]);
        assert!(md.contains("# DE-42 — Fix board cache"));
        assert!(md.contains("Board shows stale tasks."));
        assert!(md.contains("`start` → В работе (inProgress)"));
        assert!(md.contains("### Egor (2026-12-01 10:00)\nLooks urgent"));
    }
}
