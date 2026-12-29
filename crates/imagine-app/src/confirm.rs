//! Effacements : ce qui demande une confirmation, les touches de la boîte de dialogue et
//! l'exécution, qui ne passe que par `take_confirmed`.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use imagine_core::{Bookmark, BookmarkFolder, InternalPage, PasswordMeta};
use imagine_storage::{Storage, StorageResult};
use imagine_ui::{FrameOutput, MenuNavKey, PendingConfirmation, UiAction, UiState};
use winit::event::KeyEvent;

use super::{contains, WindowContext};
use crate::shortcuts::{map_menu_nav_event, map_shortcut_event, ShortcutCmd};

/// Délai après l'ouverture pendant lequel la boîte ignore les clics : le second clic d'un
/// double-clic ne doit ni confirmer ni annuler à l'insu de l'utilisateur.
pub(super) const CLICK_GUARD: Duration = Duration::from_millis(500);

/// Vrai si ce clic arrive trop tôt après l'ouverture d'une confirmation d'effacement.
pub(super) fn absorbs_click(ui: &UiState, opened_at: Option<Instant>, now: Instant) -> bool {
    ui.pending_confirmation.is_some()
        && opened_at.is_some_and(|opened| now.saturating_duration_since(opened) < CLICK_GUARD)
}

/// Contenu affiché au moment de la demande.
pub(super) struct Contents<'a> {
    pub selected_bookmarks: &'a [i64],
    pub bookmarks: &'a [Bookmark],
    pub folders: &'a [BookmarkFolder],
    pub passwords: &'a [PasswordMeta],
}

/// Traduit une action d'effacement en suppression décrite ; `None` si sa cible n'existe plus.
pub(super) fn describe(action: &UiAction, contents: &Contents<'_>) -> Option<PendingConfirmation> {
    match action {
        UiAction::ClearHistory => Some(PendingConfirmation::ClearHistory),
        UiAction::ClearBrowsingData => Some(PendingConfirmation::ClearBrowsingData),
        UiAction::DeletePassword(id) => contents
            .passwords
            .iter()
            .find(|password| password.id == *id)
            .map(|password| PendingConfirmation::DeletePassword {
                id: *id,
                site: password.origin.clone(),
                username: password.username.clone(),
            }),
        UiAction::DeleteSelectedBookmarks => (!contents.selected_bookmarks.is_empty())
            .then(|| PendingConfirmation::DeleteBookmarks(contents.selected_bookmarks.to_vec())),
        UiAction::DeleteBookmarkFolder(id) => {
            let folder = contents.folders.iter().find(|folder| folder.id == *id)?;
            // La suppression est récursive : le message compte tout ce qui disparaît.
            let mut tree = HashSet::from([*id]);
            loop {
                let before = tree.len();
                tree.extend(
                    contents
                        .folders
                        .iter()
                        .filter(|f| f.parent_id.is_some_and(|parent| tree.contains(&parent)))
                        .map(|f| f.id)
                        .collect::<Vec<_>>(),
                );
                if tree.len() == before {
                    break;
                }
            }
            Some(PendingConfirmation::DeleteBookmarkFolder {
                id: *id,
                name: folder.name.clone(),
                bookmarks: contents
                    .bookmarks
                    .iter()
                    .filter(|b| tree.contains(&b.folder_id))
                    .count(),
                subfolders: tree.len() - 1,
            })
        }
        _ => None,
    }
}

/// Une perte irréversible et non triviale se confirme, comme toute suppression par sélection
/// (une simple touche la déclenche) ; un dossier vide est supprimé directement.
pub(super) fn needs_confirmation(deletion: &PendingConfirmation) -> bool {
    match deletion {
        PendingConfirmation::ClearHistory
        | PendingConfirmation::ClearBrowsingData
        | PendingConfirmation::DeletePassword { .. }
        | PendingConfirmation::DeleteBookmarks(_) => true,
        PendingConfirmation::DeleteBookmarkFolder {
            bookmarks,
            subfolders,
            ..
        } => bookmarks + subfolders > 0,
    }
}

/// Enregistre la demande dans l'interface. Renvoie la suppression seulement si elle peut être
/// exécutée tout de suite, sans confirmation.
pub(super) fn request(
    ui: &mut UiState,
    deletion: PendingConfirmation,
) -> Option<PendingConfirmation> {
    if needs_confirmation(&deletion) {
        ui.request_confirmation(deletion);
        None
    } else {
        Some(deletion)
    }
}

/// Retire la demande confirmée de l'interface ; elle ne peut donc être exécutée qu'une fois.
pub(super) fn take_confirmed(ui: &mut UiState) -> Option<PendingConfirmation> {
    let deletion = ui.pending_confirmation.take();
    ui.close_confirmation();
    deletion
}

/// Partie stockée d'une suppression ; `Ok(false)` si la cible avait déjà disparu.
pub(super) fn erase(storage: &Storage, deletion: &PendingConfirmation) -> StorageResult<bool> {
    match deletion {
        PendingConfirmation::ClearHistory | PendingConfirmation::ClearBrowsingData => {
            storage.clear_history().map(|_| true)
        }
        PendingConfirmation::DeletePassword { id, .. } => storage.delete_password(*id),
        PendingConfirmation::DeleteBookmarks(ids) => {
            storage.delete_bookmarks(ids).map(|deleted| deleted > 0)
        }
        PendingConfirmation::DeleteBookmarkFolder { id, .. } => {
            storage.delete_bookmark_folder(*id).map(|_| true)
        }
    }
}

/// Résultat annoncé après une suppression.
pub(super) fn outcome(deletion: &PendingConfirmation, done: bool) -> String {
    match (deletion, done) {
        (PendingConfirmation::ClearHistory, true) => "Historique effacé".into(),
        (PendingConfirmation::ClearHistory, false) => "Impossible d’effacer l’historique".into(),
        (PendingConfirmation::ClearBrowsingData, true) => "Données de navigation effacées".into(),
        (PendingConfirmation::ClearBrowsingData, false) => {
            "Certaines données de navigation n’ont pas pu être effacées".into()
        }
        (PendingConfirmation::DeletePassword { .. }, true) => "Mot de passe supprimé".into(),
        (PendingConfirmation::DeletePassword { .. }, false) => {
            "Impossible de supprimer le mot de passe".into()
        }
        (PendingConfirmation::DeleteBookmarks(ids), true) => match ids.len() {
            1 => "Favori supprimé".into(),
            n => format!("{n} favoris supprimés"),
        },
        (PendingConfirmation::DeleteBookmarkFolder { .. }, true) => "Dossier supprimé".into(),
        (
            PendingConfirmation::DeleteBookmarks(_)
            | PendingConfirmation::DeleteBookmarkFolder { .. },
            false,
        ) => "Impossible de modifier les favoris".into(),
    }
}

/// Effet d'une touche sur la boîte de confirmation ouverte.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum KeyOutcome {
    /// Aucune boîte de confirmation à l'écran, ou touche étrangère à celle-ci.
    Ignored,
    Updated,
    Trigger(UiAction),
}

/// Échap annule, Tab et les flèches changent de bouton, Entrée ou Espace active le bouton
/// cerclé. L'action n'est déclenchée que si son bouton est réellement affiché.
pub(super) fn handle_key(
    ui: &mut UiState,
    frame: Option<&FrameOutput>,
    key: Option<MenuNavKey>,
) -> KeyOutcome {
    let Some((cancel, confirm)) = ui.confirmation_actions() else {
        return KeyOutcome::Ignored;
    };
    let shown = |action: &UiAction| {
        frame.is_some_and(|f| {
            f.hit_boxes
                .iter()
                .chain(&f.overlay_hit_boxes)
                .any(|hit| hit.action == *action)
        })
    };
    if ui.pending_confirmation.is_none() && !shown(&cancel) {
        // Demande d'une extension laissée sur sa page pendant qu'un autre onglet est affiché.
        return KeyOutcome::Ignored;
    }
    match key {
        Some(MenuNavKey::Escape) => KeyOutcome::Trigger(cancel),
        Some(MenuNavKey::Tab | MenuNavKey::BackTab | MenuNavKey::Left | MenuNavKey::Right)
            if shown(&confirm) =>
        {
            ui.dialog_confirm_focused = !ui.dialog_confirm_focused;
            KeyOutcome::Updated
        }
        Some(MenuNavKey::Activate) if !ui.dialog_confirm_focused || !shown(&confirm) => {
            KeyOutcome::Trigger(cancel)
        }
        Some(MenuNavKey::Activate) => KeyOutcome::Trigger(confirm),
        // Un effacement en attente retient toutes les autres touches.
        _ if ui.pending_confirmation.is_some() => KeyOutcome::Updated,
        _ => KeyOutcome::Ignored,
    }
}

impl WindowContext<'_> {
    /// Touche destinée à la boîte de confirmation ; `true` si elle a été traitée ou retenue.
    pub(super) fn handle_confirmation_key(&mut self, event: &KeyEvent) -> bool {
        if self.win.ui.confirmation_actions().is_none()
            || map_shortcut_event(event, self.win.modifiers) == Some(ShortcutCmd::Quit)
        {
            return false;
        }
        let key = map_menu_nav_event(event, self.win.modifiers);
        match handle_key(&mut self.win.ui, self.win.last_frame.as_ref(), key) {
            KeyOutcome::Ignored => return false,
            KeyOutcome::Updated => self.win.dirty = true,
            KeyOutcome::Trigger(action) => self.dispatch(action),
        }
        true
    }

    /// Le pointeur est sur une zone qu'une boîte de dialogue rend inaccessible.
    pub(super) fn modal_under_cursor(&self) -> bool {
        let ui = &self.win.ui;
        let page_modal = (ui.form_open() && ui.bookmark_popover.is_none())
            || (ui.confirmation_actions().is_some()
                && self.active_page() == Some(InternalPage::Extensions));
        ui.pending_confirmation.is_some()
            || page_modal
                && self
                    .win
                    .last_frame
                    .as_ref()
                    .is_some_and(|frame| contains(frame.content_rect, self.win.cursor))
    }

    /// Point de passage unique des effacements, quelle que soit leur origine : bouton, menu
    /// contextuel, touche Suppr ou raccourci.
    pub(super) fn request_deletion(&mut self, action: &UiAction) {
        let contents = Contents {
            selected_bookmarks: &self.win.ui.bookmarks_selected_ids,
            bookmarks: &self.shared.bookmarks,
            folders: &self.shared.bookmark_folders,
            passwords: &self.win.passwords_cache,
        };
        let Some(deletion) = describe(action, &contents) else {
            return;
        };
        if let Some(deletion) = request(&mut self.win.ui, deletion) {
            self.run_deletion(deletion);
            return;
        }
        self.win.capture_focus_origin();
        self.win.confirmation_opened_at = Some(Instant::now());
        self.leave_fullscreen(true);
        self.shared.tabs.invalidate_focus(self.win.window.id());
        imagine_platform::focus_chrome(&self.win.window);
        self.win.focus_chrome_pending = true;
    }

    pub(super) fn run_confirmed_deletion(&mut self) {
        self.win.confirmation_opened_at = None;
        if let Some(deletion) = take_confirmed(&mut self.win.ui) {
            self.run_deletion(deletion);
        }
        self.schedule_focus_restore_if_idle();
    }

    fn run_deletion(&mut self, deletion: PendingConfirmation) {
        let result = if deletion == PendingConfirmation::ClearBrowsingData {
            self.clear_browsing_data()
        } else {
            erase(&self.shared.storage, &deletion)
                .map(|_| ())
                .map_err(|error| error.to_string())
        };
        if let Err(error) = &result {
            tracing::warn!("suppression : {error}");
        }
        let done = result.is_ok();
        match &deletion {
            PendingConfirmation::ClearHistory => self.shared.history_changed |= done,
            PendingConfirmation::ClearBrowsingData => {}
            PendingConfirmation::DeletePassword { id, .. } => {
                let revealed = &mut self.win.ui.revealed_password;
                if revealed.as_ref().is_some_and(|(shown, _)| shown == id) {
                    *revealed = None;
                }
            }
            PendingConfirmation::DeleteBookmarks(_) => {
                if done {
                    self.shared.reload_bookmarks();
                    self.clear_bookmark_selection();
                }
            }
            PendingConfirmation::DeleteBookmarkFolder { .. } => {
                if done {
                    self.shared.reload_bookmarks();
                }
            }
        }
        let msg = outcome(&deletion, done);
        if done {
            self.show_success_toast(msg);
        } else {
            self.show_error_toast(msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shortcuts::{map_shortcut_for, map_webview_shortcut_for};
    use imagine_core::{BrowserState, ResolvedTheme, BOOKMARKS_BAR_FOLDER_ID};
    use imagine_platform::MemorySnapshot;
    use imagine_ui::{build_frame, PageData, PlatformChrome, RenderInput};
    use winit::keyboard::{Key, ModifiersState, NamedKey};

    /// Profil en mémoire : jamais celui de l'utilisateur.
    fn profile() -> Storage {
        let storage = Storage::open_in_memory().unwrap();
        storage
            .record_visit("https://exemple.fr", "Exemple", 1)
            .unwrap();
        storage
            .save_password("https://exemple.fr", "alice", "secret", 1)
            .unwrap();
        storage
    }

    fn visits(storage: &Storage) -> usize {
        storage.recent_history(10).unwrap().len()
    }

    struct Listed {
        bookmarks: Vec<Bookmark>,
        folders: Vec<BookmarkFolder>,
        passwords: Vec<PasswordMeta>,
    }

    impl Listed {
        fn of(storage: &Storage) -> Self {
            Self {
                bookmarks: storage.list_bookmarks().unwrap(),
                folders: storage.list_bookmark_folders().unwrap(),
                passwords: storage.list_passwords().unwrap(),
            }
        }

        fn describe(&self, action: &UiAction, selected: &[i64]) -> Option<PendingConfirmation> {
            describe(
                action,
                &Contents {
                    selected_bookmarks: selected,
                    bookmarks: &self.bookmarks,
                    folders: &self.folders,
                    passwords: &self.passwords,
                },
            )
        }
    }

    fn frame(ui: &UiState, width: f32, height: f32) -> FrameOutput {
        build_frame(&RenderInput {
            browser: &BrowserState::new_with_defaults(0),
            ui,
            theme: ResolvedTheme::Light,
            chrome_translucent_effective: false,
            platform: PlatformChrome::current(),
            memory: MemorySnapshot {
                app_bytes: 0,
                web_subprocesses_bytes: 0,
                total_bytes: 0,
                subprocess_count: 0,
                pressure: imagine_core::MemoryPressure::Normal,
                metric_name: "test",
            },
            reader_doc: None,
            pane_reader_docs: &[],
            pane_reader_scrolls: &[],
            width,
            height,
            resize_inset: 0.0,
            inline_overlay: true,
            overlay_opaque: false,
            floating_separate_layer: false,
            native_glass_active: false,
            data: PageData::default(),
        })
    }

    #[test]
    fn history_is_erased_only_after_the_confirmation_and_only_once() {
        let storage = profile();
        let listed = Listed::of(&storage);
        let mut ui = UiState::default();
        let deletion = listed.describe(&UiAction::ClearHistory, &[]).unwrap();

        assert_eq!(request(&mut ui, deletion.clone()), None);
        assert_eq!(ui.pending_confirmation, Some(deletion.clone()));
        assert_eq!(visits(&storage), 1);

        // Annuler puis valider : il n'y a plus rien à exécuter.
        ui.close_confirmation();
        assert_eq!(take_confirmed(&mut ui), None);
        assert_eq!(visits(&storage), 1);

        assert_eq!(request(&mut ui, deletion.clone()), None);
        let confirmed = take_confirmed(&mut ui).unwrap();
        assert!(erase(&storage, &confirmed).unwrap());
        assert_eq!(visits(&storage), 0);
        assert_eq!(outcome(&confirmed, true), "Historique effacé");
        assert_eq!(take_confirmed(&mut ui), None);
        assert_eq!(storage.list_passwords().unwrap().len(), 1);
    }

    #[test]
    fn a_double_click_neither_confirms_nor_cancels_a_fresh_confirmation() {
        /// Ce que fait la fenêtre d'un clic gauche sur `action` à l'instant `now`.
        fn click(
            storage: &Storage,
            ui: &mut UiState,
            action: UiAction,
            opened: Instant,
            now: Instant,
        ) {
            if absorbs_click(ui, Some(opened), now) {
                return;
            }
            match action {
                UiAction::ConfirmPendingAction => {
                    if let Some(deletion) = take_confirmed(ui) {
                        assert!(erase(storage, &deletion).unwrap());
                    }
                }
                UiAction::CancelConfirmation => ui.close_confirmation(),
                _ => unreachable!(),
            }
        }

        let storage = profile();
        let listed = Listed::of(&storage);
        let mut ui = UiState::default();
        let deletion = listed.describe(&UiAction::ClearHistory, &[]).unwrap();
        let opened = Instant::now();
        assert!(!absorbs_click(&ui, Some(opened), opened));
        assert_eq!(request(&mut ui, deletion.clone()), None);

        // Second clic d'un double-clic, sur « Effacer » comme sur le voile.
        for delay in [Duration::ZERO, Duration::from_millis(200)] {
            for action in [UiAction::ConfirmPendingAction, UiAction::CancelConfirmation] {
                assert!(absorbs_click(&ui, Some(opened), opened + delay));
                click(&storage, &mut ui, action, opened, opened + delay);
                assert_eq!(ui.pending_confirmation, Some(deletion.clone()));
                assert_eq!(visits(&storage), 1);
            }
        }

        // Le délai écoulé, un clic efface, et une seule fois.
        let later = opened + CLICK_GUARD;
        assert!(!absorbs_click(&ui, Some(opened), later));
        click(
            &storage,
            &mut ui,
            UiAction::ConfirmPendingAction,
            opened,
            later,
        );
        assert_eq!(visits(&storage), 0);
        assert_eq!(take_confirmed(&mut ui), None);
        assert!(!absorbs_click(&ui, Some(opened), opened));
    }

    #[test]
    fn clear_browsing_data_shortcut_asks_for_the_same_confirmation() {
        let storage = profile();
        let shift = ModifiersState::SHIFT;
        for (primary, meta) in [
            (ModifiersState::SUPER, true),
            (ModifiersState::CONTROL, false),
        ] {
            for (name, key) in [
                ("Backspace", NamedKey::Backspace),
                ("Delete", NamedKey::Delete),
            ] {
                let expected = Some(ShortcutCmd::ClearBrowsingData);
                assert_eq!(
                    map_shortcut_for(&Key::Named(key), primary | shift, primary),
                    expected
                );
                // Même raccourci quand une page Web a le focus.
                assert_eq!(
                    map_webview_shortcut_for(name, meta, !meta, true, false, primary),
                    expected
                );
            }
        }
        let mut ui = UiState {
            menu_open: true,
            omnibox_open: true,
            ..UiState::default()
        };
        let deletion = Listed::of(&storage)
            .describe(&UiAction::ClearBrowsingData, &[])
            .unwrap();
        assert_eq!(request(&mut ui, deletion), None);
        assert_eq!(
            ui.pending_confirmation,
            Some(PendingConfirmation::ClearBrowsingData)
        );
        assert!(!ui.menu_open && !ui.omnibox_open);
        assert_eq!(visits(&storage), 1);
    }

    #[test]
    fn keyboard_cancels_by_default_and_never_validates_blindly() {
        let ask = || {
            let mut ui = UiState::default();
            ui.request_confirmation(PendingConfirmation::ClearHistory);
            ui
        };
        let (cancel, confirm) = (UiAction::CancelConfirmation, UiAction::ConfirmPendingAction);

        // Aucune boîte ouverte : la touche suit son chemin habituel.
        assert_eq!(
            handle_key(&mut UiState::default(), None, Some(MenuNavKey::Escape)),
            KeyOutcome::Ignored
        );

        let mut ui = ask();
        let shown = frame(&ui, 480.0, 400.0);
        for key in [MenuNavKey::Escape, MenuNavKey::Activate] {
            assert_eq!(
                handle_key(&mut ui, Some(&shown), Some(key)),
                KeyOutcome::Trigger(cancel.clone()),
                "{key:?}"
            );
        }
        // Une autre touche est retenue sans rien déclencher.
        assert_eq!(handle_key(&mut ui, Some(&shown), None), KeyOutcome::Updated);
        assert!(ui.pending_confirmation.is_some());

        for key in [
            MenuNavKey::Tab,
            MenuNavKey::BackTab,
            MenuNavKey::Left,
            MenuNavKey::Right,
        ] {
            let mut ui = ask();
            assert_eq!(
                handle_key(&mut ui, Some(&shown), Some(key)),
                KeyOutcome::Updated
            );
            assert!(ui.dialog_confirm_focused, "{key:?}");
            assert_eq!(
                handle_key(&mut ui, Some(&shown), Some(MenuNavKey::Activate)),
                KeyOutcome::Trigger(confirm.clone())
            );
            assert_eq!(
                handle_key(&mut ui, Some(&shown), Some(MenuNavKey::Escape)),
                KeyOutcome::Trigger(cancel.clone())
            );
        }

        // Message illisible ou pas encore dessiné : Entrée ne peut qu'annuler.
        let mut ui = ask();
        ui.dialog_confirm_focused = true;
        let tiny = frame(&ui, 150.0, 120.0);
        for frame in [None, Some(&tiny)] {
            assert_eq!(
                handle_key(&mut ui, frame, Some(MenuNavKey::Activate)),
                KeyOutcome::Trigger(cancel.clone())
            );
        }
    }

    #[test]
    fn passwords_and_selected_bookmarks_wait_for_the_confirmation() {
        let storage = profile();
        let kept = storage
            .add_bookmark_in_folder("https://a.fr", "A", BOOKMARKS_BAR_FOLDER_ID, 1)
            .unwrap();
        let removed = storage
            .add_bookmark_in_folder("https://b.fr", "B", BOOKMARKS_BAR_FOLDER_ID, 2)
            .unwrap();
        let listed = Listed::of(&storage);
        let password = listed.passwords[0].id;
        let mut ui = UiState::default();

        for (action, selected, toast) in [
            (
                UiAction::DeletePassword(password),
                vec![],
                "Mot de passe supprimé",
            ),
            (
                UiAction::DeleteSelectedBookmarks,
                vec![removed],
                "Favori supprimé",
            ),
        ] {
            let deletion = listed.describe(&action, &selected).unwrap();
            assert_eq!(request(&mut ui, deletion), None, "{action:?}");
            let before = Listed::of(&storage);
            assert_eq!(before.bookmarks.len(), 2);
            let confirmed = take_confirmed(&mut ui).unwrap();
            assert!(erase(&storage, &confirmed).unwrap());
            assert_eq!(outcome(&confirmed, true), toast);
        }
        let after = Listed::of(&storage);
        assert!(after.passwords.is_empty());
        assert_eq!(
            after.bookmarks.iter().map(|b| b.id).collect::<Vec<_>>(),
            [kept]
        );

        // Cible déjà disparue ou sélection vide : aucune boîte.
        assert_eq!(
            after.describe(&UiAction::DeletePassword(password), &[]),
            None
        );
        assert_eq!(
            after.describe(&UiAction::DeleteSelectedBookmarks, &[]),
            None
        );
    }

    #[test]
    fn folder_confirmation_counts_the_whole_tree_and_skips_empty_folders() {
        let storage = profile();
        let folder = |name: &str, parent| storage.create_bookmark_folder(name, parent, 1).unwrap();
        let root = folder("Travail", BOOKMARKS_BAR_FOLDER_ID);
        let child = folder("Rust", root);
        let empty = folder("Vide", BOOKMARKS_BAR_FOLDER_ID);
        for (url, id) in [("https://a.fr", root), ("https://b.fr", child)] {
            storage.add_bookmark_in_folder(url, "Page", id, 1).unwrap();
        }
        let listed = Listed::of(&storage);
        let mut ui = UiState::default();

        let full = listed
            .describe(&UiAction::DeleteBookmarkFolder(root), &[])
            .unwrap();
        assert_eq!(
            full,
            PendingConfirmation::DeleteBookmarkFolder {
                id: root,
                name: "Travail".into(),
                bookmarks: 2,
                subfolders: 1,
            }
        );
        assert_eq!(request(&mut ui, full), None);
        assert!(ui.pending_confirmation.is_some());
        ui.close_confirmation();

        let direct = listed
            .describe(&UiAction::DeleteBookmarkFolder(empty), &[])
            .and_then(|deletion| request(&mut ui, deletion))
            .unwrap();
        assert_eq!(ui.pending_confirmation, None);
        assert!(erase(&storage, &direct).unwrap());
        let after = Listed::of(&storage);
        assert!(after.folders.iter().all(|f| f.id != empty));
        assert_eq!(after.bookmarks.len(), 2);
    }

    #[test]
    fn a_single_history_entry_is_never_a_confirmed_deletion() {
        let storage = profile();
        let entry = storage.recent_history(1).unwrap()[0].id;
        assert_eq!(
            Listed::of(&storage).describe(&UiAction::DeleteHistoryEntry(entry), &[]),
            None
        );
    }
}
