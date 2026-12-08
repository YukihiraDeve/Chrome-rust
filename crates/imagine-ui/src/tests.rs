use imagine_core::{BrowserState, LayoutMode, Lifecycle, MemoryPressure, ResolvedTheme, TabId};
use imagine_engine::{ReaderBlock, ReaderDocument};
use imagine_platform::MemorySnapshot;
use imagine_search::{Suggestion, SuggestionKind};

use crate::draw::contains;
use crate::layout::{address_bar_rect, build_frame, FrameOutput, PageData, RenderInput};
use crate::state::{PlatformChrome, UiAction, UiState};

fn mem() -> MemorySnapshot {
    MemorySnapshot {
        app_bytes: 40 << 20,
        web_subprocesses_bytes: 200 << 20,
        total_bytes: 240 << 20,
        subprocess_count: 3,
        pressure: MemoryPressure::Normal,
        metric_name: "test",
    }
}

fn frame(
    b: &BrowserState,
    ui: &UiState,
    theme: ResolvedTheme,
    platform: PlatformChrome,
    inline: bool,
    doc: Option<&ReaderDocument>,
) -> FrameOutput {
    build_frame(&RenderInput {
        browser: b,
        ui,
        theme,
        platform,
        memory: mem(),
        reader_doc: doc,
        width: 1280.0,
        height: 800.0,
        inline_overlay: inline,
        overlay_opaque: false,
        data: PageData::default(),
    })
}

fn browser(layout: LayoutMode) -> BrowserState {
    let mut b = BrowserState::new_with_defaults(0);
    b.settings.layout = layout;
    b
}

fn center(r: &imagine_engine::Rect) -> (f32, f32) {
    (r.x + r.width / 2.0, r.y + r.height / 2.0)
}

fn find(f: &FrameOutput, a: &UiAction) -> imagine_engine::Rect {
    f.hit_boxes.iter().rev().find(|h| &h.action == a).unwrap_or_else(|| panic!("hitbox {a:?} absente")).rect
}

fn sugg(p: &str, c: &str) -> Suggestion {
    Suggestion {
        kind: SuggestionKind::Autocomplete,
        primary: p.into(),
        secondary: Some("google.com".into()),
        target_url: format!("https://x/{p}"),
        completion_text: c.into(),
    }
}

#[test]
fn content_rect_all_combinations() {
    let b0 = browser(LayoutMode::Horizontal);
    let b1 = browser(LayoutMode::Vertical);
    let ui = UiState::default();
    for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
        for plat in [PlatformChrome::MacOs, PlatformChrome::Windows] {
            let f = frame(&b0, &ui, theme, plat, true, None);
            assert_eq!((f.content_rect.x, f.content_rect.y, f.content_rect.width, f.content_rect.height), (0.0, 82.0, 1280.0, 718.0));
            let f = frame(&b1, &ui, theme, plat, true, None);
            assert_eq!((f.content_rect.x, f.content_rect.y, f.content_rect.width, f.content_rect.height), (248.0, 8.0, 1024.0, 784.0));
            // La chrome (sidebar) ne chevauche pas le contenu.
            assert!(f.content_rect.x >= 240.0);
        }
    }
}

#[test]
fn horizontal_hit_testing_mac_and_windows() {
    let mut b = browser(LayoutMode::Horizontal);
    let t2 = b.open_url_in_new_tab("github.com", 1);
    let ui = UiState::default();
    let f = frame(&b, &ui, ResolvedTheme::Dark, PlatformChrome::MacOs, true, None);
    let (x, y) = center(&find(&f, &UiAction::ActivateTab(TabId(1))));
    assert_eq!(f.hit_test_main(x, y), Some(UiAction::ActivateTab(TabId(1))));
    let (x, y) = center(&find(&f, &UiAction::CloseTab(t2)));
    assert_eq!(f.hit_test_main(x, y), Some(UiAction::CloseTab(t2)));
    let (x, y) = center(&find(&f, &UiAction::NewTab));
    assert_eq!(f.hit_test_main(x, y), Some(UiAction::NewTab));
    let bar = address_bar_rect(1280.0, true);
    let (x, y) = center(&bar);
    assert_eq!(f.hit_test_main(x, y), Some(UiAction::OpenOmnibox));
    // Zone de drag, feux tricolores réservés (aucune bouton Windows sur macOS).
    assert_eq!(f.hit_test_main(20.0, 20.0), Some(UiAction::StartWindowDrag));
    assert!(f.hit_boxes.iter().all(|h| h.action != UiAction::WindowClose));
    let first = find(&f, &UiAction::ActivateTab(TabId(1)));
    assert!(first.x >= 78.0);

    let f = frame(&b, &ui, ResolvedTheme::Light, PlatformChrome::Windows, true, None);
    assert_eq!(f.hit_test_main(1280.0 - 21.0, 21.0), Some(UiAction::WindowClose));
    assert_eq!(f.hit_test_main(1280.0 - 63.0, 21.0), Some(UiAction::WindowMaximize));
    assert_eq!(f.hit_test_main(1280.0 - 105.0, 21.0), Some(UiAction::WindowMinimize));
}

#[test]
fn vertical_hit_testing() {
    let b = browser(LayoutMode::Vertical);
    let ui = UiState::default();
    for plat in [PlatformChrome::MacOs, PlatformChrome::Windows] {
        let f = frame(&b, &ui, ResolvedTheme::Dark, plat, true, None);
        let (x, y) = center(&find(&f, &UiAction::ToggleLayout));
        assert_eq!(f.hit_test_main(x, y), Some(UiAction::ToggleLayout));
        let (x, y) = center(&find(&f, &UiAction::OpenOmnibox));
        assert_eq!(f.hit_test_main(x, y), Some(UiAction::OpenOmnibox));
        let (x, y) = center(&find(&f, &UiAction::OpenUrl("https://github.com".into())));
        assert_eq!(f.hit_test_main(x, y), Some(UiAction::OpenUrl("https://github.com".into())));
        let (x, y) = center(&find(&f, &UiAction::NewTab));
        assert_eq!(f.hit_test_main(x, y), Some(UiAction::NewTab));
        // La sidebar ne déborde pas sur le contenu.
        for h in &f.hit_boxes {
            if h.action != UiAction::StartWindowDrag {
                assert!(h.rect.x + h.rect.width <= 240.1 || h.rect.x >= 248.0, "{:?}", h.action);
            }
        }
    }
    let f = frame(&b, &ui, ResolvedTheme::Light, PlatformChrome::Windows, true, None);
    assert_eq!(f.hit_test_main(240.0 - 19.0, 20.0), Some(UiAction::WindowClose));
    assert_eq!(f.hit_test_main(240.0 - 57.0, 20.0), Some(UiAction::WindowMaximize));
    assert_eq!(f.hit_test_main(240.0 - 95.0, 20.0), Some(UiAction::WindowMinimize));
}

#[test]
fn omnibox_hit_inline_and_overlay() {
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let b = browser(layout);
        let mut ui = UiState::default();
        ui.open_omnibox("rus");
        ui.omnibox_suggestions = vec![sugg("rust", "rust"), sugg("rustup", "rustup")];

        let f = frame(&b, &ui, ResolvedTheme::Dark, PlatformChrome::MacOs, true, None);
        assert!(f.overlay_list.is_none() && f.overlay_rect.is_none());
        let (x, y) = center(&find(&f, &UiAction::SelectSuggestion(1)));
        assert_eq!(f.hit_test_main(x, y), Some(UiAction::SelectSuggestion(1)));
        assert_eq!(f.hit_test_main(1.0, 799.0), Some(UiAction::CloseOmnibox));

        let f = frame(&b, &ui, ResolvedTheme::Light, PlatformChrome::Windows, false, None);
        let rect = f.overlay_rect.expect("overlay_rect");
        assert!(f.overlay_list.as_ref().is_some_and(|l| !l.quads.is_empty() && !l.texts.is_empty()));
        assert!(f.hit_boxes.iter().all(|h| h.action != UiAction::SelectSuggestion(0)));
        let local = f.overlay_hit_boxes.iter().find(|h| h.action == UiAction::SelectSuggestion(0)).unwrap().rect;
        let (lx, ly) = center(&local);
        assert_eq!(f.hit_test_overlay(lx, ly), Some(UiAction::SelectSuggestion(0)));
        assert!(contains(&imagine_engine::Rect { x: 0.0, y: 0.0, width: rect.width, height: rect.height }, lx, ly));
    }
}

#[test]
fn omnibox_geometry_matches_spec() {
    let ui_with = |n: usize| {
        let mut ui = UiState::default();
        ui.open_omnibox("");
        ui.omnibox_suggestions = (0..n).map(|i| sugg(&format!("s{i}"), "")).collect();
        ui
    };
    let b = browser(LayoutMode::Vertical);
    let f = frame(&b, &ui_with(3), ResolvedTheme::Dark, PlatformChrome::MacOs, false, None);
    let rect = f.overlay_rect.unwrap();
    let local = f.overlay_hit_boxes.iter().find(|h| h.action == UiAction::NoOp).unwrap().rect;
    assert!((rect.x + local.x - 320.0).abs() < 0.5 && (local.width - 640.0).abs() < 0.5);
    assert!((rect.y + local.y - 800.0 * 0.18).abs() < 0.5);
    let b = browser(LayoutMode::Horizontal);
    let f = frame(&b, &ui_with(3), ResolvedTheme::Dark, PlatformChrome::MacOs, false, None);
    let rect = f.overlay_rect.unwrap();
    let local = f.overlay_hit_boxes.iter().find(|h| h.action == UiAction::NoOp).unwrap().rect;
    let bar = address_bar_rect(1280.0, false);
    assert!((rect.x + local.x - bar.x).abs() < 0.5 && (local.width - bar.width).abs() < 0.5);
    assert!((rect.y + local.y - (crate::layout::TAB_BAR_H + 4.0)).abs() < 0.5);
}

#[test]
fn omnibox_utf8_editing() {
    let mut ui = UiState::default();
    ui.open_omnibox("été");
    assert_eq!(ui.omnibox_cursor, 3);
    assert!(ui.omnibox_all_selected);
    ui.omnibox_move_end();
    ui.omnibox_insert_str("àç");
    assert_eq!(ui.omnibox_input, "étéàç");
    assert_eq!(ui.omnibox_text_before_cursor(), "étéàç");
    ui.omnibox_move_left();
    ui.omnibox_move_left();
    assert_eq!(ui.omnibox_text_before_cursor(), "été");
    ui.omnibox_insert_str("é");
    assert_eq!(ui.omnibox_input, "étééàç");
    ui.omnibox_backspace();
    assert_eq!(ui.omnibox_input, "étéàç");
    ui.omnibox_delete();
    assert_eq!(ui.omnibox_input, "étéç");
    ui.omnibox_move_home();
    ui.omnibox_backspace();
    assert_eq!(ui.omnibox_input, "étéç");
    ui.omnibox_move_end();
    ui.omnibox_move_right();
    assert_eq!(ui.omnibox_cursor, 4);
    ui.omnibox_delete();
    assert_eq!(ui.omnibox_input.chars().count(), 4);
    ui.omnibox_insert_str("a\nb");
    assert_eq!(ui.omnibox_input, "étéçab");
    ui.close_omnibox();
    assert!(!ui.omnibox_open && ui.omnibox_input.is_empty() && ui.omnibox_cursor == 0);
}

#[test]
fn omnibox_navigation_and_completion() {
    let mut ui = UiState::default();
    ui.open_omnibox("ru");
    assert!(!ui.omnibox_apply_tab_completion());
    assert_eq!(ui.omnibox_selected_target(), None);
    ui.omnibox_select_next();
    assert_eq!(ui.omnibox_selected, 0);
    ui.omnibox_suggestions = vec![sugg("rust", "rust"), sugg("rustup", "rustup")];
    ui.omnibox_select_next();
    assert_eq!(ui.omnibox_selected, 1);
    ui.omnibox_select_next();
    assert_eq!(ui.omnibox_selected, 0);
    ui.omnibox_select_prev();
    assert_eq!(ui.omnibox_selected, 1);
    assert_eq!(ui.omnibox_selected_target().as_deref(), Some("https://x/rustup"));
    assert!(ui.omnibox_apply_tab_completion());
    assert_eq!(ui.omnibox_input, "rustup");
    assert_eq!(ui.omnibox_cursor, 6);
    assert!(!ui.omnibox_apply_tab_completion());
}

#[test]
fn add_shortcut_editing() {
    let mut ui = UiState::default();
    ui.open_add_shortcut();
    ui.add_shortcut_insert("Wikipédia");
    ui.add_shortcut_backspace();
    assert_eq!(ui.add_shortcut_title, "Wikipédi");
    ui.add_shortcut_focus_url = true;
    ui.add_shortcut_insert("fr.wikipedia.org");
    assert_eq!(ui.add_shortcut_url, "fr.wikipedia.org");
    ui.close_add_shortcut();
    assert!(!ui.add_shortcut_open && ui.add_shortcut_url.is_empty());
}

fn assert_drawn(f: &FrameOutput) {
    assert!(!f.main_list.quads.is_empty());
    assert!(!f.main_list.texts.is_empty());
}

#[test]
fn internal_pages_render() {
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        let mut ui = UiState::default();
        let f = frame(&b, &ui, ResolvedTheme::Dark, PlatformChrome::MacOs, true, None);
        assert_drawn(&f);
        assert!(f.main_list.texts.iter().any(|t| t.text.contains("Rechercher avec Google")));
        assert!(f.main_list.quads.iter().any(|q| q.dashed_border));
        assert!(f.hit_boxes.iter().any(|h| h.action == UiAction::OpenAddShortcut));
        ui.open_add_shortcut();
        let f = frame(&b, &ui, ResolvedTheme::Light, PlatformChrome::Windows, true, None);
        assert!(f.hit_boxes.iter().any(|h| h.action == UiAction::SubmitAddShortcut));
        assert!(f.hit_boxes.iter().any(|h| h.action == UiAction::FocusAddShortcutUrl));

        let bg = b.open_url_in_new_tab("github.com", 1);
        b.open_url_in_new_tab("b.com", 1);
        assert!(b.mark_tab_hibernated(bg));
        b.navigate_active("imagine://memory", 2);
        let f = frame(&b, &UiState::default(), ResolvedTheme::Dark, PlatformChrome::MacOs, true, None);
        assert_drawn(&f);
        assert!(f.main_list.texts.iter().any(|t| t.text.contains("Moniteur Mémoire")));
        assert!(f.main_list.texts.iter().any(|t| t.text == "Hiberné"));
        assert!(f.hit_boxes.iter().any(|h| h.action == UiAction::TogglePinTab(bg)));
        assert_eq!(b.tab(bg).unwrap().lifecycle, Lifecycle::Hibernated);

        b.navigate_active("imagine://settings", 3);
        let f = frame(&b, &UiState::default(), ResolvedTheme::Light, PlatformChrome::MacOs, true, None);
        assert_drawn(&f);
        for a in [
            UiAction::ToggleLayout,
            UiAction::CycleTheme,
            UiAction::AdjustMaxLiveWebviews(1),
            UiAction::AdjustMaxLiveWebviews(-1),
            UiAction::ToggleAdblock,
            UiAction::ToggleGoogleSuggestions,
        ] {
            assert!(f.hit_boxes.iter().any(|h| h.action == a), "{a:?}");
        }
    }
}

#[test]
fn reader_mode_renders() {
    let mut b = browser(LayoutMode::Horizontal);
    b.open_url_in_new_tab("example.com", 1);
    b.switch_active_engine(imagine_core::EngineKind::Reader);
    let ui = UiState::default();
    let f = frame(&b, &ui, ResolvedTheme::Dark, PlatformChrome::MacOs, true, None);
    assert!(f.main_list.texts.iter().any(|t| t.text.contains("Chargement en Mode Lecture")));

    let doc = ReaderDocument {
        url: "https://example.com".into(),
        title: "Titre".into(),
        byline: Some("Auteur".into()),
        blocks: vec![
            ReaderBlock::Heading { level: 2, text: "Intro".into() },
            ReaderBlock::Paragraph("Un paragraphe.".into()),
            ReaderBlock::Link { text: "lien".into(), href: "https://a.com".into() },
        ],
        word_count: 42,
        estimated_bytes: 2048,
    };
    let f = frame(&b, &ui, ResolvedTheme::Light, PlatformChrome::Windows, true, Some(&doc));
    assert_drawn(&f);
    assert!(f.main_list.texts.iter().any(|t| t.text.starts_with("Mode Lecture · Rust pur · 42 mots")));
    assert!(f.hit_boxes.iter().any(|h| h.action == UiAction::OpenUrl("https://a.com".into())));
    assert!(f.hit_boxes.iter().any(|h| h.action == UiAction::ToggleReaderMode));
}

#[test]
fn menu_overlay() {
    let b = browser(LayoutMode::Horizontal);
    let ui = UiState { menu_open: true, ..Default::default() };
    let f = frame(&b, &ui, ResolvedTheme::Dark, PlatformChrome::MacOs, false, None);
    assert!(f.overlay_list.is_some());
    assert!(f.overlay_hit_boxes.iter().any(|h| h.action == UiAction::OpenInternalPage(imagine_core::InternalPage::Settings)));
    // Omnibox prioritaire sur le menu.
    let mut ui = ui;
    ui.open_omnibox("");
    ui.menu_open = true;
    let f = frame(&b, &ui, ResolvedTheme::Dark, PlatformChrome::MacOs, false, None);
    assert!(f.overlay_hit_boxes.iter().all(|h| h.action != UiAction::ToggleLayout));
}

#[test]
fn theme_palettes_and_platform() {
    use crate::theme::ThemePalette;
    let d = ThemePalette::for_theme(ResolvedTheme::Dark);
    let l = ThemePalette::for_theme(ResolvedTheme::Light);
    assert_eq!(d.accent, l.accent);
    assert_ne!(d.chrome_bg, l.chrome_bg);
    assert_eq!(d.content_bg, imagine_gpu::Color::from_hex(0x18181B));
    let _ = PlatformChrome::current();
}

#[test]
fn inline_overlay_goes_to_overlay_layer() {
    let b = browser(LayoutMode::Horizontal);
    let mut ui = UiState::default();
    ui.open_omnibox("rus");
    ui.omnibox_suggestions = vec![sugg("rust-unique-row", "rust")];
    let f = frame(&b, &ui, ResolvedTheme::Dark, PlatformChrome::MacOs, true, None);
    assert!(!f.main_list.overlay_quads.is_empty());
    assert!(f.main_list.overlay_texts.iter().any(|t| t.text.contains("rust-unique-row")));
    assert!(f.main_list.texts.iter().all(|t| !t.text.contains("rust-unique-row")));
    assert!(f.main_list.texts.iter().all(|t| !t.text.contains("Rechercher sur Google ou saisir")));
    // Un clic dans le panneau hors d'une ligne ne fait rien (NoOp).
    let panel = f.hit_boxes.iter().rev().find(|h| h.action == UiAction::NoOp).unwrap().rect;
    assert_eq!(f.hit_test_main(panel.x + 4.0, panel.y + 4.0), Some(UiAction::NoOp));
}

#[test]
fn short_host_and_loading_toggle() {
    assert_eq!(crate::draw::short_host("https://www.youtube.com/watch?v=1"), "youtube.com");
    assert_eq!(crate::draw::short_host("http://a.b:8080/x"), "a.b");
    let mut b = browser(LayoutMode::Horizontal);
    let id = b.open_url_in_new_tab("https://example.com/a", 1);
    let _ = id;
    let ui = UiState { load_progress: 0.5, ..UiState::default() };
    let f = frame(&b, &ui, ResolvedTheme::Dark, PlatformChrome::MacOs, true, None);
    assert!(f.hit_boxes.iter().any(|h| h.action == UiAction::StopLoading));
    assert!(f.hit_boxes.iter().all(|h| h.action != UiAction::Reload));
}

fn frame_data(b: &BrowserState, ui: &UiState, inline: bool, data: PageData<'_>) -> FrameOutput {
    build_frame(&RenderInput {
        browser: b,
        ui,
        theme: ResolvedTheme::Light,
        platform: PlatformChrome::MacOs,
        memory: mem(),
        reader_doc: None,
        width: 1280.0,
        height: 800.0,
        inline_overlay: inline,
        overlay_opaque: false,
        data,
    })
}

fn has(f: &FrameOutput, a: &UiAction) -> bool {
    f.hit_boxes.iter().any(|h| &h.action == a)
}

#[test]
fn new_internal_pages_render_and_empty_states() {
    use imagine_core::{Bookmark, DownloadItem, DownloadStatus, PasswordMeta};
    use imagine_search::HistoryEntry;
    let hist = [HistoryEntry { id: 7, url: "https://www.rust-lang.org/".into(), title: "Rust".into(), visit_count: 3, last_visited_ms: 1 }];
    let bms = [Bookmark { id: 4, url: "https://a.com/x".into(), title: "A".into(), folder: "Dev".into(), created_at_ms: 1 }];
    let pws = [PasswordMeta { id: 9, origin: "https://a.com".into(), username: "me".into(), updated_at_ms: 1 }];
    let dls = [DownloadItem { id: 1, url: "https://a.com/f".into(), filename: "f.zip".into(), path: "/tmp/f.zip".into(), status: DownloadStatus::InProgress, started_at_ms: 1 }];
    let data = PageData { history: &hist, bookmarks: &bms, passwords: &pws, downloads: &dls, ..PageData::default() };
    let ui = UiState::default();
    for (url, expected) in [
        ("imagine://history", UiAction::DeleteHistoryEntry(7)),
        ("imagine://bookmarks", UiAction::DeleteBookmark(4)),
        ("imagine://passwords", UiAction::DeletePassword(9)),
    ] {
        let mut b = browser(LayoutMode::Horizontal);
        b.navigate_active(url, 2);
        let f = frame_data(&b, &ui, true, data);
        assert!(has(&f, &expected), "{url}");
        assert_drawn(&f);
    }
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active("imagine://history", 2);
    let f = frame_data(&b, &ui, true, data);
    assert!(has(&f, &UiAction::OpenUrl("https://www.rust-lang.org/".into())));
    assert!(has(&f, &UiAction::ClearHistory) && has(&f, &UiAction::FocusHistorySearch));
    b.navigate_active("imagine://passwords", 3);
    let f = frame_data(&b, &ui, true, data);
    assert!(has(&f, &UiAction::OpenAddPassword) && has(&f, &UiAction::CopyPassword(9)) && has(&f, &UiAction::ToggleRevealPassword(9)));
    b.navigate_active("imagine://downloads", 4);
    let f = frame_data(&b, &ui, true, data);
    assert!(f.main_list.texts.iter().any(|t| t.text.contains("En cours")));
    // États vides.
    let f = frame_data(&b, &ui, true, PageData::default());
    assert!(f.main_list.texts.iter().any(|t| t.text.contains("Aucun téléchargement")));
    b.navigate_active("imagine://history", 5);
    let f = frame_data(&b, &ui, true, PageData::default());
    assert!(f.main_list.texts.iter().any(|t| t.text.contains("Aucun historique")));
    // Modale d'ajout : en couche overlay.
    b.navigate_active("imagine://passwords", 6);
    let mut ui = UiState::default();
    ui.open_add_password("https://a.com");
    let f = frame_data(&b, &ui, true, data);
    assert!(has(&f, &UiAction::SubmitAddPassword) && has(&f, &UiAction::FocusAddPasswordField(2)));
    assert!(!f.main_list.overlay_quads.is_empty());
}

#[test]
fn bookmark_star_zoom_and_autofill_button() {
    use imagine_core::PasswordMeta;
    let mut b = browser(LayoutMode::Horizontal);
    b.open_url_in_new_tab("https://example.com/", 1);
    let ui = UiState::default();
    let f = frame_data(&b, &ui, true, PageData::default());
    assert!(has(&f, &UiAction::ToggleBookmark));
    assert!(!f.hit_boxes.iter().any(|h| matches!(h.action, UiAction::AutofillPassword(_))));
    assert!(!has(&f, &UiAction::ResetZoom));
    assert!(f.main_list.texts.iter().any(|t| t.text == "☆"));
    let pw = [PasswordMeta { id: 5, origin: "https://example.com".into(), username: "u".into(), updated_at_ms: 1 }];
    let f = frame_data(&b, &ui, true, PageData { active_bookmarked: true, matching_passwords: &pw, ..PageData::default() });
    assert!(f.main_list.texts.iter().any(|t| t.text == "★"));
    let fill = find(&f, &UiAction::AutofillPassword(5));
    let star = find(&f, &UiAction::ToggleBookmark);
    assert!(fill.x + fill.width <= star.x);
    b.set_active_zoom(1.1);
    let f = frame_data(&b, &ui, true, PageData::default());
    assert!(has(&f, &UiAction::ResetZoom));
    assert!(f.main_list.texts.iter().any(|t| t.text == "110%"));
    // Pas d'étoile sur une page interne.
    let mut b2 = browser(LayoutMode::Horizontal);
    b2.navigate_active("imagine://history", 2);
    assert!(!has(&frame_data(&b2, &ui, true, PageData::default()), &UiAction::ToggleBookmark));
}

#[test]
fn find_bar_and_pending_password_are_docked_in_chrome() {
    let b = browser(LayoutMode::Horizontal);
    let base = frame_data(&b, &UiState::default(), false, PageData::default()).content_rect;
    let mut ui = UiState::default();
    ui.open_find();
    for inline in [true, false] {
        let f = frame_data(&b, &ui, inline, PageData::default());
        for a in [UiAction::FindPrev, UiAction::FindNext, UiAction::CloseFindInPage] {
            assert!(has(&f, &a), "{a:?}");
        }
        assert!(f.overlay_list.is_none() && f.overlay_rect.is_none());
        assert_eq!(f.content_rect.y, base.y + 38.0);
        assert_eq!(f.content_rect.height, base.height - 38.0);
    }

    let ui = UiState {
        pending_password: Some(crate::PendingPassword { origin: "https://a.com".into(), username: "me".into(), password: "x".into() }),
        ..UiState::default()
    };
    let f = frame_data(&b, &ui, false, PageData::default());
    assert!(has(&f, &UiAction::SavePendingPassword) && has(&f, &UiAction::DismissPendingPassword));
    assert!(f.overlay_list.is_none());
    assert!(f.main_list.texts.iter().any(|t| t.text.contains("me · a.com")));
    assert_eq!(f.content_rect.y, base.y + 42.0);
    assert_eq!(f.content_rect.height, base.height - 42.0);
}

#[test]
fn opaque_overlay_has_no_margin() {
    let b = browser(LayoutMode::Horizontal);
    let ui = UiState { menu_open: true, ..UiState::default() };
    let f = frame_data(&b, &ui, false, PageData::default());
    let (rect, panel) = (f.overlay_rect.unwrap(), f.overlay_panel_rect.unwrap());
    assert!(rect.width > panel.width);
    let f = build_frame(&RenderInput {
        browser: &b,
        ui: &ui,
        theme: ResolvedTheme::Light,
        platform: PlatformChrome::Windows,
        memory: mem(),
        reader_doc: None,
        width: 1280.0,
        height: 800.0,
        inline_overlay: false,
        overlay_opaque: true,
        data: PageData::default(),
    });
    let (rect, panel) = (f.overlay_rect.unwrap(), f.overlay_panel_rect.unwrap());
    assert_eq!((rect.x, rect.y, rect.width, rect.height), (panel.x, panel.y, panel.width, panel.height));
}

#[test]
fn menu_has_ten_items() {
    let b = browser(LayoutMode::Horizontal);
    let ui = UiState { menu_open: true, ..UiState::default() };
    let f = frame_data(&b, &ui, false, PageData::default());
    for a in [
        UiAction::OpenFindInPage,
        UiAction::OpenInternalPage(imagine_core::InternalPage::History),
        UiAction::OpenInternalPage(imagine_core::InternalPage::Bookmarks),
        UiAction::OpenInternalPage(imagine_core::InternalPage::Passwords),
        UiAction::OpenInternalPage(imagine_core::InternalPage::Downloads),
    ] {
        assert!(f.overlay_hit_boxes.iter().any(|h| h.action == a), "{a:?}");
    }
    // NoOp (fond) + 10 lignes.
    assert_eq!(f.overlay_hit_boxes.len(), 11);
}

#[test]
fn find_history_and_add_password_editing() {
    let mut ui = UiState::default();
    ui.open_find();
    ui.find_insert("héllo\n");
    ui.find_insert("é");
    ui.find_backspace();
    assert_eq!(ui.find_query, "héllo");
    ui.close_find();
    assert!(!ui.find_open && ui.find_query.is_empty());

    ui.history_search_insert("日本");
    ui.history_search_insert("x");
    ui.history_search_backspace();
    assert_eq!(ui.history_search, "日本");

    ui.open_add_password("");
    assert_eq!(ui.add_password_field, 0);
    ui.add_password_insert("https://a.com");
    ui.add_password_next_field();
    ui.add_password_insert("é");
    ui.add_password_next_field();
    ui.add_password_insert("sécret");
    ui.add_password_backspace();
    assert_eq!((ui.add_password_origin.as_str(), ui.add_password_user.as_str(), ui.add_password_secret.as_str()), ("https://a.com", "é", "sécre"));
    ui.add_password_next_field();
    assert_eq!(ui.add_password_field, 0);
    ui.revealed_password = Some((1, "pw".into()));
    ui.clear_sensitive();
    assert!(ui.revealed_password.is_none() && ui.add_password_secret.is_empty());
    ui.open_add_password("https://b.com");
    assert_eq!(ui.add_password_field, 1);
    ui.close_add_password();
    assert!(!ui.add_password_open && ui.add_password_origin.is_empty());
}

#[test]
fn toast_is_drawn_in_overlay_layer() {
    let b = browser(LayoutMode::Horizontal);
    let ui = UiState { toast: Some("Mot de passe copié".into()), ..UiState::default() };
    let f = frame_data(&b, &ui, true, PageData::default());
    assert!(f.main_list.overlay_texts.iter().any(|t| t.text == "Mot de passe copié"));
}

#[test]
fn omnibox_select_all_replace_cut_and_word_delete() {
    let mut ui = UiState::default();
    ui.open_omnibox("abc");
    ui.omnibox_insert_str("x");
    assert_eq!(ui.omnibox_input, "x");
    ui.omnibox_insert_str("hello world  ");
    ui.omnibox_delete_word_backward();
    assert_eq!(ui.omnibox_input, "xhello ");
    ui.omnibox_select_all();
    assert_eq!(ui.omnibox_cut(), "xhello ");
    assert!(ui.omnibox_input.is_empty() && !ui.omnibox_all_selected);
    ui.find_insert("foo bar");
    ui.find_delete_word_backward();
    assert_eq!(ui.find_query, "foo ");
    ui.find_clear();
    assert!(ui.find_query.is_empty());
}
