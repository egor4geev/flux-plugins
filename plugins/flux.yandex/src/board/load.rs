//! Reading the board: from the cache at once, then from Tracker, one request at a time; what is
//! read goes back to the cache for the other windows.

use std::time::SystemTime;

use flux_plugin_api::{log, storage};
use serde_json::Value;

use super::model::{BoardInfo, Me};
use super::{
    Board, CACHED_BOARDS, CACHED_MYSELF, CachedBoard, LAST_BOARD, META_REFRESH_AGE, Phase, RETRY,
    Scope, api, board_name, opening_board, sprint_after, today,
};
use crate::auth::Auth;
use crate::cache::MAX_FILES;
use crate::client::ClientError;
use crate::time;
use crate::trouble::Trouble;

impl Board {
    /// The board the tab opens, from the cache: shown at once, then refreshed over its columns.
    pub(super) fn load_cached(&mut self) -> bool {
        if self.me.is_none() {
            self.me = self
                .cache
                .load::<Value>(CACHED_MYSELF)
                .map(|saved| Me::from_myself(&saved.data));
        }
        if self.boards.is_none() {
            self.boards = self
                .cache
                .load::<Vec<BoardInfo>>(CACHED_BOARDS)
                .map(|saved| saved.data);
        }
        let Some(boards) = self.boards.as_deref() else {
            return false;
        };
        let wanted = self
            .current
            .as_ref()
            .map(BoardInfo::key)
            .or_else(|| storage::get::<String>(LAST_BOARD));
        let Some(key) =
            opening_board(boards, wanted.as_deref(), &self.favorites).map(BoardInfo::key)
        else {
            return false;
        };
        let file = board_name(&key);
        let stamp = self.cache.stamp(&file);
        let Some(saved) = self.cache.load::<CachedBoard>(&file) else {
            return false;
        };
        // Its `meta_at` says whether the board's columns and sprint are due a read: changes made
        // while Flux was closed show at the first refresh.
        self.apply(saved.data, saved.saved, stamp);
        true
    }

    /// Picks up a snapshot written by another Flux window if it is strictly newer than ours.
    pub(super) fn sync_from_newer_cache(&mut self) -> bool {
        let Some(key) = self.current.as_ref().map(BoardInfo::key) else {
            return false;
        };
        let file = board_name(&key);
        let stamp = self.cache.stamp(&file);
        if stamp.is_none() || stamp == self.board_stamp {
            return false;
        }
        self.board_stamp = stamp;
        let Some(saved) = self.cache.load::<CachedBoard>(&file) else {
            return false;
        };
        if saved.saved <= self.saved_at {
            return false;
        }
        self.apply(saved.data, saved.saved, stamp);
        if self.shown {
            self.render();
        }
        true
    }

    pub(super) fn apply(&mut self, cached: CachedBoard, saved: i64, stamp: Option<SystemTime>) {
        self.columns_of = Some(cached.board.key());
        self.current = Some(cached.board);
        self.columns = cached.columns;
        self.sprint = cached.sprint;
        self.tasks = cached.tasks;
        self.total = cached.total;
        self.meta_loaded_at = cached.meta_at;
        self.saved_at = saved;
        self.board_stamp = stamp;
        self.phase = Phase::Ready;
    }

    /// The board just read, into the cache (the newest boards kept).
    pub(super) fn save(&mut self) {
        let Some(board) = &self.current else {
            return;
        };
        let now = time::now();
        let file = board_name(&board.key());
        let cached = CachedBoard {
            board: board.clone(),
            columns: self.columns.clone(),
            sprint: self.sprint.clone(),
            tasks: self.tasks.clone(),
            total: self.total,
            meta_at: self.meta_loaded_at,
        };
        if self.cache.save(&file, &cached, now) {
            self.board_stamp = self.cache.stamp(&file);
            self.cache.prune("board-", MAX_FILES);
        }
        self.saved_at = now;
    }

    /// Reads what `scope` says and draws the result. Over shown columns any refresh keeps them
    /// visible (a thin progress bar) and shows a stale banner if it fails.
    pub(super) fn refresh(&mut self, auth: &Auth, scope: Scope) {
        if auth.headers().is_none() {
            self.phase = Phase::SignedOut;
            self.render();
            return;
        }
        let over_columns = matches!(self.phase, Phase::Ready) && !self.columns.is_empty();
        if over_columns {
            self.refreshing = true;
        } else {
            self.phase = Phase::Loading;
        }
        self.render();
        let result = self.load(auth, scope);
        self.refreshing = false;
        match result {
            Ok(()) => {
                self.save();
                self.stale = None;
                self.phase = if self.current.is_some() {
                    Phase::Ready
                } else {
                    Phase::NoBoards
                };
            }
            Err(ClientError::SignedOut) => self.phase = Phase::SignedOut,
            Err(err) if over_columns => {
                self.stale = Some(Trouble::of(&err));
                self.retry_at = time::now() + RETRY;
            }
            Err(err) => self.phase = Phase::Failed(Trouble::of(&err)),
        }
        self.render();
    }

    pub(super) fn load(&mut self, auth: &Auth, scope: Scope) -> Result<(), ClientError> {
        let now = time::now();
        let meta_due = self.meta_loaded_at == 0 || now - self.meta_loaded_at >= META_REFRESH_AGE;
        let effective = if meta_due && scope < Scope::All {
            Scope::All
        } else {
            scope
        };
        if self.me.is_none() {
            match api::myself(auth) {
                Ok(value) => {
                    self.cache.save(CACHED_MYSELF, &value, now);
                    self.me = Some(Me::from_myself(&value));
                }
                Err(err @ (ClientError::SignedOut | ClientError::Unauthorized)) => return Err(err),
                // Only Mine waits for the next refresh; the board shows.
                Err(err) => log::warn(&format!(
                    "Couldn't learn who the user is: {}",
                    err.message()
                )),
            }
        }
        if effective == Scope::All || self.boards.is_none() {
            let boards = api::boards(auth)?;
            self.cache.save(CACHED_BOARDS, &boards, now);
            self.boards = Some(boards);
        }
        let boards = self.boards.as_deref().unwrap_or_default();
        let wanted = self
            .current
            .as_ref()
            .map(BoardInfo::key)
            .or_else(|| storage::get::<String>(LAST_BOARD));
        let Some(board) = opening_board(boards, wanted.as_deref(), &self.favorites).cloned() else {
            self.current = None;
            return Ok(());
        };
        let another_board = self.columns_of.as_deref() != Some(board.key().as_str());
        if effective >= Scope::Board || another_board {
            self.columns = api::columns(auth, &board.key())?;
            self.columns_of = Some(board.key());
            self.meta_loaded_at = now;
        }
        if effective >= Scope::Board || another_board || self.sprints_due {
            // A kanban board has no sprints (the API answers so: an empty list).
            let read = match api::sprints(auth, &board.key()) {
                Ok(sprints) => Some(sprints),
                Err(err @ (ClientError::SignedOut | ClientError::Unauthorized)) => return Err(err),
                Err(err) => {
                    log::warn(&format!(
                        "Couldn't read the board's sprints: {}",
                        err.message()
                    ));
                    None
                }
            };
            (self.sprint, self.sprints_due) =
                sprint_after(self.sprint.take(), read.as_deref(), another_board, &today());
        }
        let (tasks, total) = api::tasks(auth, &board, self.sprint.as_ref())?;
        self.tasks = tasks;
        self.total = total;
        self.current = Some(board);
        Ok(())
    }
}
