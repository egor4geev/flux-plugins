//! The list drawn: the header's buttons and menus, the search, the folders' chips, the chats, what
//! an empty one says; the menu of a chat's row.

use flux_plugin_api::conversation::{AvatarSpec, Delivery};
use flux_plugin_api::host::ui::{ElementKind, RowAction, Span, TreeRow, TreeSpec};
use flux_plugin_api::view::*;
use flux_plugin_api::{picker, system, tr, trf};

use super::{
    CHATS, CLAUDE_ITEM, FOLDER, FOLDER_ALL, FOLDER_NEW, Go, List, Naming, RowKind, SEARCH, ask,
    count_text, in_folder, matches, merge, row_anchor, unread, when,
};
use crate::chats::FolderAsk;
use crate::claude::ClaudeAsk;
use crate::model::{AccountView, ChatKey, ChatRow, Connection, Request, account_labels, initials};
use crate::window::MAIN;

/// The header's: the account shown ⌄, Add Chat, ⋯.
pub const ACCOUNTS: &str = "main-accounts";
pub const ADD_CHAT: &str = "main-add-chat";
pub const MORE: &str = "main-more";
/// Add Chat in the middle of an empty list, Add Account of an empty window.
pub const ADD_FIRST_CHAT: &str = "main-add-first-chat";
pub const ADD_ACCOUNT: &str = "main-add";

/// How wide the words of an empty window are.
const EMPTY_WIDTH: u32 = 260;

impl List {
    pub(super) fn draw(&self) -> Element {
        if self.accounts.is_empty() {
            let add = button(ADD_ACCOUNT, &tr("Add Account")).primary();
            return column(
                "main-root",
                [empty(
                    "main-empty",
                    "send",
                    &tr("Add an account"),
                    &tr("Sign in to Telegram to see your chats here."),
                    Some(add),
                )],
            );
        }
        if let Some(adding) = &self.adding {
            return self.draw_adding(adding);
        }
        let open = self.hidden.unlocked.is_some();
        let loading = self.loading();
        let rows = self.rows();
        let mut children = vec![self.header()];
        children.push(bar(
            "main-search-bar",
            [search_field(SEARCH, &self.filter, &tr("Search chats"))],
        ));
        // The folders, once there is something to put in them; a search goes over all of them.
        let folders = !rows.is_empty() || self.all_folders().next().is_some();
        if folders && self.filter.is_empty() && !open {
            children.push(self.chips(&rows));
        }
        children.extend(self.connection_note());
        if open {
            children.extend(self.draw_hidden());
        } else {
            children.push(self.draw_chats(loading));
        }
        column("main-root", children)
    }

    /// The title's account, Add Chat and ⋯, in the window's header.
    fn header(&self) -> Element {
        toolbar(
            "main-header",
            [
                button(ACCOUNTS, &self.account_label())
                    .look(Look::Menu)
                    .tooltip(&tr("Accounts"))
                    .into(),
                icon_button(ADD_CHAT, "plus", &tr("Add Chat…")),
                icon_button(MORE, "more", &tr("More")),
            ],
        )
    }

    /// The account shown, or all of them.
    fn account_label(&self) -> String {
        let shown = match (&self.account, self.accounts.as_slice()) {
            (Some(key), _) => Some(key),
            (None, [only]) => Some(&only.key),
            (None, _) => None,
        };
        shown
            .and_then(|key| account_labels(&self.accounts).remove(key))
            .unwrap_or_else(|| tr("All Accounts"))
    }

    /// No network, or the connection that keeps getting lost.
    fn connection_note(&self) -> Option<Element> {
        let worst = self
            .shown_accounts()
            .map(|account| account.connection)
            .max()?;
        let words = match worst {
            Connection::Ready => return None,
            Connection::Waiting => tr("No network. FluxGram reconnects by itself."),
            Connection::Losing => {
                tr("FluxGram keeps losing its connection. It reconnects by itself.")
            }
        };
        let words = [span(&words).tone(Tone::Warning)];
        Some(text("main-connection", words).look(Look::Note).icon("info"))
    }

    /// The folders' chips: All, the user's folders in their order — each with its unread count
    /// (All's is the launchpad icon's, beside it) — and New Folder (+).
    fn chips(&self, rows: &[(&str, &ChatRow)]) -> Element {
        let current = self.current_folder().map(|folder| folder.id);
        let chip = |id: &str, name: &str, selected: bool, unread: u32| {
            let chip = button(id, name);
            let chip = if selected { chip.primary() } else { chip };
            match unread {
                0 => chip,
                unread => chip.badge(&count_text(unread)),
            }
        };
        let mut folders = vec![chip(FOLDER_ALL, &tr("All"), current.is_none(), 0)];
        for folder in self.all_folders() {
            let rows = rows
                .iter()
                .filter(|(account, row)| in_folder(folder, account, row.chat))
                .map(|(_, row)| *row);
            let id = format!("{FOLDER}{}", folder.id);
            let on = current == Some(folder.id);
            folders.push(chip(&id, &folder.name, on, unread(rows)));
        }
        bar(
            "main-folders",
            [
                chips("main-folder-chips", folders),
                icon_button(FOLDER_NEW, "plus", &tr("New Folder…")),
            ],
        )
    }

    /// The chats of the folder shown — in a search, of every folder — or why there are none.
    fn draw_chats(&self, loading: bool) -> Element {
        let searching = !self.filter.is_empty();
        let folder = self.current_folder().filter(|_| !searching);
        let rows: Vec<(&str, &ChatRow)> = self
            .rows()
            .into_iter()
            .filter(|(account, row)| {
                folder.is_none_or(|folder| in_folder(folder, account, row.chat))
            })
            .filter(|(_, row)| !searching || matches(&row.title, &self.filter))
            .collect();
        if rows.is_empty() && !loading {
            let add = |primary: bool| {
                let add = button(ADD_FIRST_CHAT, &tr("Add Chat…"));
                Some(if primary { add.primary() } else { add })
            };
            return if searching {
                let hint = tr("Try another word or add the chat.");
                empty(
                    "main-none",
                    "search",
                    &tr("No such chats"),
                    &hint,
                    add(false),
                )
            } else if folder.is_some() {
                let hint = tr("In a chat's menu: “Add to Folder…”.");
                empty(
                    "main-none",
                    "folder",
                    &tr("Add chats to this folder"),
                    &hint,
                    None,
                )
            } else {
                let hint = tr("Add the chats you want to see in Flux.");
                empty("main-none", "chat", &tr("No chats yet"), &hint, add(true))
            };
        }
        let kind = match folder {
            Some(_) => RowKind::InFolder,
            None => RowKind::Listed,
        };
        tree(rows, kind)
    }

    /// The hidden chats, while open here: only they, under their heading.
    fn draw_hidden(&self) -> Vec<Element> {
        let rows = self.hidden_rows();
        let title = span(&tr("Hidden Chats"));
        let count = span(&format!("  {}", rows.len())).tone(Tone::Dim);
        let heading = text("main-hidden", [title, count]).look(Look::Heading);
        let list = if rows.is_empty() {
            let hint = tr("Hide a chat from its menu.");
            empty("main-none", "hidden", &tr("No hidden chats"), &hint, None)
        } else {
            tree(rows, RowKind::Hidden)
        };
        vec![heading, list]
    }

    /// The accounts whose chats are shown.
    pub(super) fn shown_accounts(&self) -> impl Iterator<Item = &AccountView> {
        let shown = self.account.as_deref();
        self.accounts
            .iter()
            .filter(move |account| shown.is_none_or(|key| key == account.key))
    }

    /// Not every list has come yet: nothing is said to be empty before.
    fn loading(&self) -> bool {
        self.shown_accounts()
            .any(|account| !self.lists.contains_key(&account.key))
    }

    /// The rows of the accounts shown in one list ([`merge`]).
    pub(super) fn rows(&self) -> Vec<(&str, &ChatRow)> {
        merge(self.shown_accounts().flat_map(|account| {
            let rows = self.lists.get(&account.key).map(Vec::as_slice);
            rows.unwrap_or_default()
                .iter()
                .map(|row| (account.key.as_str(), row))
        }))
    }

    // --- Menus ---

    /// The header's account ⌄: whose chats to show, another account, out of this one.
    pub(super) fn accounts_menu(&mut self) {
        let labels = account_labels(&self.accounts);
        let several = self.accounts.len() > 1;
        let mut items = Vec::new();
        if several {
            let all = picker::item("all", &tr("All Accounts"));
            items.push(match self.account {
                None => all.icon("check"),
                Some(_) => all.icon("chat"),
            });
        }
        for account in &self.accounts {
            let label = labels.get(&account.key).unwrap_or(&account.name);
            let shown = !several || self.account.as_ref() == Some(&account.key);
            let mut item = picker::item(&format!("show/{}", account.key), label);
            item = match shown {
                true => item.icon("check"),
                false => item.avatar(account_avatar(account)),
            };
            let new = unread(self.lists.get(&account.key).into_iter().flatten());
            if new > 0 && several {
                item = item.badge(&count_text(new));
            }
            items.push(item);
        }
        items.push(picker::item("add", &tr("Add Account…")).icon("plus"));
        for account in self.shown_accounts() {
            let label = labels.get(&account.key).unwrap_or(&account.name);
            let title = trf("Sign Out of “{0}”…", &[label]);
            items.push(
                picker::item(&format!("out/{}", account.key), &title).icon("icons/sign-out.svg"),
            );
        }
        let menu = picker::Picker::menu().items(items).under(MAIN, ACCOUNTS);
        self.header_menu = Some(menu.open());
    }

    /// The header's ⋯.
    pub(super) fn more_menu(&mut self) {
        let mut items = vec![
            picker::item("add-chat", &tr("Add Chat…")).icon("plus"),
            picker::item("new-folder", &tr("New Folder…")).icon("folder-plus"),
        ];
        if self.current_folder().is_some() {
            items.push(picker::item("rename-folder", &tr("Rename Folder…")).icon("pencil"));
            items.push(picker::item("delete-folder", &tr("Delete Folder…")).icon("trash"));
        }
        items.extend([
            picker::item("add", &tr("Add Account…")).icon("phone"),
            picker::item("hidden", &tr("Hidden Chats…")).icon("hidden"),
            picker::item("settings", &tr("Plugin Settings…")).icon("settings"),
        ]);
        let menu = picker::Picker::menu().items(items).under(MAIN, MORE);
        self.header_menu = Some(menu.open());
    }

    /// What was chosen in the header's menus.
    pub(super) fn header_chosen(&mut self, choice: &str) -> Vec<Go> {
        let folder = self.current_folder().map(|folder| folder.id);
        match (choice, folder) {
            ("add-chat", _) => self.add_chat(),
            ("new-folder", _) => self.ask_name(Naming::New(None)),
            ("rename-folder", Some(folder)) => self.ask_name(Naming::Rename(folder)),
            ("delete-folder", Some(folder)) => self.confirm_delete(folder),
            ("add", _) => return vec![Go::AddAccount],
            // Their phrase is in the plugin's settings, and what it does.
            ("settings" | "hidden", _) => system::open_settings(),
            ("all", _) => self.show_account(None),
            (choice, _) => {
                if let Some(key) = choice.strip_prefix("show/") {
                    let several = self.accounts.len() > 1;
                    self.show_account(several.then(|| key.to_string()));
                } else if let Some(key) = choice.strip_prefix("out/") {
                    return vec![Go::SignOut(key.to_string())];
                }
            }
        }
        Vec::new()
    }

    fn show_account(&mut self, account: Option<String>) {
        if self.account != account {
            self.account = account;
            self.render();
        }
    }

    /// A row's ⋯ (part 5): its menu under the row.
    pub(super) fn row_menu(&mut self, key: &ChatKey) {
        let hidden = self.is_hidden_row(key);
        let Some(row) = self.row(key) else {
            return;
        };
        let mut items = Vec::new();
        // Available to agents: never a hidden chat; ✓ while it is on.
        if !hidden {
            let icon = if row.claude { "check" } else { "agents" };
            items.push(picker::item(CLAUDE_ITEM, &tr("Available to agents")).icon(icon));
        }
        items.push(match row.muted {
            true => picker::item("unmute", &tr("Unmute")).icon("volume"),
            false => picker::item("mute", &tr("Mute…")).icon("volume-off"),
        });
        items.push(match row.unread > 0 {
            true => picker::item("read", &tr("Mark as Read")).icon("check-all"),
            false => picker::item("unread", &tr("Mark as Unread")).icon("icons/unread.svg"),
        });
        // The folders are plaintext: a hidden chat never goes into one.
        if !hidden {
            let shown = self.current_folder();
            if shown.is_some_and(|folder| in_folder(folder, &key.account, key.chat)) {
                let out = picker::item("unfolder", &tr("Remove from Folder"));
                items.push(out.icon("icons/folder-minus.svg"));
            }
            items.push(picker::item("folder", &tr("Add to Folder…")).icon("folder-plus"));
        }
        items.push(picker::item("profile", &tr("Profile")).icon("info"));
        if crate::memory::enabled() {
            items.push(picker::item("memory", &tr("Agent Memory…")).icon("note"));
        }
        if row.bot {
            items.push(match row.blocked {
                true => picker::item("restart-bot", &tr("Restart Bot")).icon("refresh"),
                false => picker::item("stop-bot", &tr("Stop Bot")).icon("stop"),
            });
        }
        items.push(match hidden {
            true => picker::item("unhide", &tr("Unhide Chat")).icon("eye"),
            false => picker::item("hide", &tr("Hide Chat")).icon("hidden"),
        });
        items.push(picker::item("remove", &tr("Remove from FluxGram")).icon("close"));
        let menu = picker::Picker::menu()
            .items(items)
            .under(MAIN, &row_anchor(key));
        self.row_menu = Some((menu.open(), key.clone()));
    }

    /// What was chosen in a row's menu.
    pub(super) fn row_chosen(&mut self, chat: ChatKey, choice: &str) -> Vec<Go> {
        match choice {
            "read" | "unread" => ask(Request::MarkRead {
                key: chat,
                read: choice == "read",
            }),
            "mute" => self.mute_menu(&chat),
            "unmute" => return vec![Go::Mute(chat, None)],
            "folder" => self.folder_menu(&chat, false),
            "unfolder" => {
                if let Some(id) = self.current_folder().map(|folder| folder.id) {
                    ask(Request::Folders(FolderAsk::Remove { id, key: chat }));
                }
            }
            CLAUDE_ITEM => {
                let on = !self.claude_on(&chat);
                ask(Request::Claude(ClaudeAsk::Set { key: chat, on }))
            }
            "profile" => return vec![Go::Profile(chat)],
            "memory" => return vec![Go::Memory(chat)],
            // A bot's (part 5): Stop asks first, as the tab's ⋯ does.
            "stop-bot" => return vec![Go::StopBot(chat)],
            "restart-bot" => ask(Request::BotStart {
                key: chat,
                restart: true,
            }),
            "hide" => self.hide(&chat),
            "unhide" => self.unhide(&chat),
            "remove" => ask(Request::RemoveChat { key: chat }),
            _ => {}
        }
        Vec::new()
    }

    /// The chat's row, in the list or among the hidden ones open here.
    fn row(&self, key: &ChatKey) -> Option<&ChatRow> {
        let listed = self
            .lists
            .get(&key.account)
            .and_then(|rows| rows.iter().find(|row| row.chat == key.chat));
        listed.or_else(|| {
            self.hidden
                .rows
                .iter()
                .find(|found| found.account == key.account && found.row.chat == key.chat)
                .map(|found| &found.row)
        })
    }
}

fn account_avatar(account: &AccountView) -> AvatarSpec {
    let avatar = AvatarSpec::initials(&initials(&account.name), account.color);
    match &account.photo {
        Some(photo) => avatar.picture(photo),
        None => avatar,
    }
}

/// Words in the middle of an empty window: what is not here and what to do about it.
pub(super) fn empty(
    id: &str,
    icon: &str,
    name: &str,
    hint: &str,
    action: Option<Button>,
) -> Element {
    let mut children = vec![
        title(&format!("{id}-title"), name),
        note(&format!("{id}-hint"), hint),
    ];
    children.extend(action.map(|action| row(&format!("{id}-actions"), [action.into()])));
    middle(id, EMPTY_WIDTH, children).icon(icon)
}

pub(super) fn two_line_tree(rows: Vec<TreeRow>) -> Element {
    let spec = TreeSpec {
        rows,
        empty_text: None,
        cards: false,
        two_line: true,
    };
    Element::raw(CHATS, ElementKind::Tree(spec))
}

fn tree(rows: Vec<(&str, &ChatRow)>, kind: RowKind) -> Element {
    let now = system::now();
    let rows = rows
        .into_iter()
        .map(|(account, row)| tree_row(account, row, now, kind));
    two_line_tree(rows.collect())
}

/// A chat's row: the picture, the title with its marks and the time; the last message (or the
/// draft) with the unread count; ⋯.
fn tree_row(account: &str, chat: &ChatRow, now: i64, kind: RowKind) -> TreeRow {
    let hidden = kind == RowKind::Hidden;
    // A mention is Flux's own "@" mark before the count.
    let badge = match (chat.unread, chat.mentions) {
        (0, 0) => None,
        (unread, _) => Some(count_text(unread.max(1))),
    };
    let marks = [
        (hidden, "hidden"),
        (chat.pinned, "icons/pin.svg"),
        (chat.muted, "volume-off"),
        (chat.claude && !hidden, "agents"),
    ];
    let label_icons = marks
        .into_iter()
        .filter(|(shown, _)| *shown)
        .map(|(_, icon)| icon.to_string());
    TreeRow {
        key: ChatKey::new(account, chat.chat).tab(),
        parent: None,
        icon: None,
        label: vec![span(&chat.title)],
        detail: when(chat.date, now, system::utc_offset).map(|when| when.text()),
        badge,
        expanded: false,
        subtitle: Some(last_message(chat)),
        tags: Vec::new(),
        actions: vec![RowAction {
            id: "more".to_string(),
            label: None,
            icon: Some("more".to_string()),
            tooltip: Some(tr("Chat Actions")),
            primary: false,
        }],
        avatar: Some(chat.avatar.clone()),
        badge_tone: Some(match chat.muted {
            true => Tone::Muted,
            false => Tone::Accent,
        }),
        label_icons: label_icons.collect(),
        mention: chat.mentions > 0,
    }
}

/// The draft, or the last message with what became of it.
fn last_message(chat: &ChatRow) -> Vec<Span> {
    if let Some(draft) = &chat.draft {
        let label = span(&format!("{} ", tr("Draft:"))).tone(Tone::Error);
        return vec![label, span(draft)];
    }
    let mark = match chat.delivery {
        Some(Delivery::Sent) => Some(span("✓ ").tone(Tone::Dim)),
        Some(Delivery::Read) => Some(span("✓✓ ").tone(Tone::Accent)),
        Some(Delivery::Failed) => Some(span("! ").tone(Tone::Error)),
        Some(Delivery::Sending) | None => None,
    };
    let last = match &chat.last {
        Some(last) => last.clone(),
        None => tr("No messages here yet"),
    };
    mark.into_iter().chain([span(&last)]).collect()
}
