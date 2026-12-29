//! Actions du popover, des dossiers et du gestionnaire de favoris.

use imagine_core::{classify_input, Bookmark, InputIntent, BOOKMARKS_BAR_FOLDER_ID};
use imagine_storage::StorageResult;
use imagine_ui::{counted, search_key, BookmarkPopoverState};

use super::{Shared, WindowCommand, WindowContext};

impl Shared {
    pub(super) fn reload_bookmarks(&mut self) {
        match (
            self.storage.list_bookmarks(),
            self.storage.list_bookmark_folders(),
        ) {
            (Ok(bookmarks), Ok(folders)) => {
                self.bookmarks = bookmarks;
                self.bookmark_folders = folders;
                self.bookmarks_changed = true;
            }
            (Err(e), _) | (_, Err(e)) => tracing::warn!("chargement des favoris : {e}"),
        }
    }
}

impl WindowContext<'_> {
    pub(super) fn bookmark_result<T>(&mut self, result: StorageResult<T>) -> bool {
        match result {
            Ok(_) => {
                self.shared.reload_bookmarks();
                true
            }
            Err(e) => {
                tracing::warn!("modification des favoris : {e}");
                self.show_error_toast("Impossible de modifier les favoris");
                false
            }
        }
    }

    pub(super) fn open_bookmark_popover(&mut self, now: u64) {
        let Some(tab) = self
            .win
            .browser
            .active_tab_meta()
            .filter(|t| is_web_url(&t.url))
        else {
            return;
        };
        let existing = self.shared.bookmarks.iter().find(|b| b.url == tab.url);
        let (bookmark, is_new) = if let Some(bookmark) = existing {
            (bookmark.clone(), false)
        } else {
            let result = self
                .shared
                .storage
                .add_bookmark(&tab.url, &tab.title, None, now);
            let Ok(bookmark) = result else {
                self.bookmark_result(result);
                return;
            };
            self.shared.reload_bookmarks();
            (bookmark, true)
        };
        self.show_bookmark_popover(bookmark, is_new);
    }

    pub(super) fn open_edit_bookmark_popover(&mut self, id: i64) {
        if let Some(bookmark) = self.shared.bookmarks.iter().find(|b| b.id == id) {
            self.show_bookmark_popover(bookmark.clone(), false);
        }
    }

    fn show_bookmark_popover(&mut self, bookmark: Bookmark, is_new: bool) {
        self.win.close_popups();
        self.win.ui.move_bookmarks_menu_open = false;
        self.win.ui.bookmark_popover = Some(BookmarkPopoverState {
            bookmark_id: bookmark.id,
            folder_id: folder_of(&bookmark),
            title: bookmark.title,
            is_new,
            folder_menu_open: false,
        });
        self.win.focus_chrome_pending = true;
    }

    pub(super) fn save_bookmark_popover(&mut self) -> bool {
        let Some(p) = self.win.ui.bookmark_popover.as_ref() else {
            return true;
        };
        let result = self
            .shared
            .storage
            .update_bookmark(p.bookmark_id, &p.title, p.folder_id);
        if self.bookmark_result(result) {
            self.win.ui.bookmark_popover = None;
            self.win.ui.hovered_action = None;
            true
        } else {
            false
        }
    }

    pub(super) fn remove_popover_bookmark(&mut self) {
        if let Some(id) = self.win.ui.bookmark_popover.as_ref().map(|p| p.bookmark_id) {
            let result = self.shared.storage.remove_bookmark(id);
            if self.bookmark_result(result) {
                self.win.close_popups();
                self.show_success_toast("Favori supprimé");
            }
        }
    }

    pub(super) fn bookmark_all_tabs(&mut self, now: u64) {
        let mut added = 0;
        for tab in &self.win.browser.tabs {
            if is_web_url(&tab.url) && !self.shared.storage.is_bookmarked(&tab.url) {
                match self
                    .shared
                    .storage
                    .add_bookmark(&tab.url, &tab.title, None, now)
                {
                    Ok(_) => added += 1,
                    Err(e) => tracing::warn!("ajout aux favoris : {e}"),
                }
            }
        }
        self.shared.reload_bookmarks();
        match added {
            0 => self.show_toast("Aucun nouvel onglet à ajouter aux favoris"),
            n => self.show_success_toast(counted(n, "favori ajouté", "favoris ajoutés")),
        }
    }

    pub(super) fn open_folder_urls(&mut self, folder: i64, new_window: bool, now: u64) {
        let urls = self
            .shared
            .bookmarks
            .iter()
            .filter(|b| folder_of(b) == folder)
            .map(|b| b.url.clone())
            .collect();
        self.open_bookmark_urls(urls, new_window, self.win.is_private, now);
    }

    pub(super) fn selected_bookmark_urls(&self) -> Vec<String> {
        self.shared
            .bookmarks
            .iter()
            .filter(|b| self.win.ui.bookmarks_selected_ids.contains(&b.id))
            .map(|b| b.url.clone())
            .collect()
    }

    pub(super) fn open_bookmark_urls(
        &mut self,
        urls: Vec<String>,
        new_window: bool,
        private: bool,
        now: u64,
    ) {
        if urls.is_empty() {
            return;
        }
        if new_window {
            self.command = Some(WindowCommand::Open { urls, private });
            return;
        }
        let previous = self.win.browser.active_tab;
        for url in urls {
            self.open_url_in_new_tab(&url, now);
        }
        if let Some(id) = previous {
            self.win.browser.activate_tab(id, now);
        }
    }

    pub(super) fn select_bookmark_folder(&mut self, id: i64) {
        let ui = &mut self.win.ui;
        ui.bookmarks_selected_folder = id;
        ui.bookmarks_search.clear();
        ui.bookmarks_search_focused = false;
        ui.page_scroll_y = 0.0;
        self.clear_bookmark_selection();
    }

    pub(super) fn clear_bookmark_selection(&mut self) {
        self.win.ui.bookmarks_selected_ids.clear();
        self.win.ui.move_bookmarks_menu_open = false;
    }

    pub(super) fn toggle_select_all_bookmarks(&mut self) {
        let ui = &mut self.win.ui;
        let folder = selected_folder(ui.bookmarks_selected_folder);
        let query = search_key(&ui.bookmarks_search);
        let terms: Vec<_> = query.split_whitespace().collect();
        let visible: Vec<_> = self
            .shared
            .bookmarks
            .iter()
            .filter(|b| {
                if terms.is_empty() {
                    folder_of(b) == folder
                } else {
                    let key = search_key(&format!("{} {}", b.title, b.url));
                    terms.iter().all(|term| key.contains(term))
                }
            })
            .map(|b| b.id)
            .collect();
        if visible
            .iter()
            .all(|id| ui.bookmarks_selected_ids.contains(id))
        {
            ui.bookmarks_selected_ids.retain(|id| !visible.contains(id));
        } else {
            ui.bookmarks_selected_ids = visible;
        }
        ui.move_bookmarks_menu_open = false;
    }

    pub(super) fn submit_add_bookmark(&mut self, now: u64) {
        let InputIntent::DirectUrl(url) = classify_input(self.win.ui.add_bookmark_url.trim())
        else {
            self.show_warning_toast("Saisissez une adresse Web valide");
            return;
        };
        let Ok(url) = imagine_engine_webview::normalize_url(&url) else {
            self.show_warning_toast("Saisissez une adresse Web valide");
            return;
        };
        let result = self.shared.storage.add_bookmark_in_folder(
            &url,
            &self.win.ui.add_bookmark_title,
            selected_folder(self.win.ui.bookmarks_selected_folder),
            now,
        );
        if self.bookmark_result(result) {
            self.win.ui.add_bookmark_modal_open = false;
            self.show_success_toast("Favori ajouté");
        }
    }

    pub(super) fn submit_new_folder(&mut self, now: u64) {
        let result = self.shared.storage.create_bookmark_folder(
            &self.win.ui.new_folder_name,
            selected_folder(self.win.ui.bookmarks_selected_folder),
            now,
        );
        if let Ok(id) = result.as_ref() {
            let id = *id;
            self.win.ui.new_folder_modal_open = false;
            if self.win.ui.move_bookmarks_menu_open
                && !self.win.ui.bookmarks_selected_ids.is_empty()
            {
                self.move_selected_bookmarks(id);
            } else {
                self.select_bookmark_folder(id);
                self.show_success_toast("Dossier créé");
            }
        }
        self.bookmark_result(result);
    }

    pub(super) fn move_selected_bookmarks(&mut self, folder: i64) {
        let result = self
            .shared
            .storage
            .move_bookmarks(&self.win.ui.bookmarks_selected_ids, folder);
        if self.bookmark_result(result) {
            let moved = self.win.ui.bookmarks_selected_ids.len();
            self.select_bookmark_folder(folder);
            self.show_success_toast(counted(moved, "favori déplacé", "favoris déplacés"));
        }
    }
}

pub(super) fn selected_folder(id: i64) -> i64 {
    if id > 0 {
        id
    } else {
        BOOKMARKS_BAR_FOLDER_ID
    }
}

fn folder_of(bookmark: &Bookmark) -> i64 {
    selected_folder(bookmark.folder_id)
}

pub(super) fn is_web_url(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}
