use imagine_core::{AccentColor, Bookmark, BookmarkFolder, BookmarksBarMode, BrowserState, EngineKind, InternalPage, LayoutMode, Lifecycle, MemoryPressure, PipCorner, PipDragMode, ResolvedTheme, TabId, ThemeMode};
use imagine_engine::{ReaderBlock, ReaderDocument, Rect};
use imagine_gpu::{ImageId, QuadIcon, TextAlign};
use imagine_platform::MemorySnapshot;
use imagine_search::{Suggestion, SuggestionKind};

use crate::draw::{contains, r};
use crate::layout::{address_bar_rect, build_frame, FrameOutput, PageData, RenderInput, BOOKMARKS_BAR_H, COMPACT_TOP_SAFE_H, MAC_TRAFFIC_LIGHTS_W, TAB_BAR_H, TOOLBAR_H};
use crate::state::{BookmarkPopoverState, MainSubmenu, PlatformChrome, SettingsSection, UiAction, UiState};
use crate::DEFAULT_PIP_ASPECT;
use imagine_core::{AvailableUpdate, SearchEngineId, UpdateStatus, BOOKMARKS_BAR_FOLDER_ID, OTHER_BOOKMARKS_FOLDER_ID};
use crate::theme::ThemePalette;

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
        theme,
        platform,
        reader_doc: doc,
        inline_overlay: inline,
        ..test_input(b, ui)
    })
}

fn test_input<'a>(b: &'a BrowserState, ui: &'a UiState) -> RenderInput<'a> {
    RenderInput {
        browser: b,
        ui,
        theme: ResolvedTheme::Light,
        chrome_translucent_effective: b.settings.chrome_translucent,
        platform: PlatformChrome::MacOs,
        memory: mem(),
        reader_doc: None,
        width: 1280.0,
        height: 800.0,
        resize_inset: 0.0,
        inline_overlay: false,
        overlay_opaque: false,
        floating_separate_layer: false,
        native_glass_active: false,
        data: PageData::default(),
    }
}

fn browser(layout: LayoutMode) -> BrowserState {
    let mut b = BrowserState::new_with_defaults(0);
    b.settings.layout = layout;
    b
}

fn center(r: &imagine_engine::Rect) -> (f32, f32) {
    (r.x + r.width / 2.0, r.y + r.height / 2.0)
}

#[test]
fn native_tab_icons_are_mascots_in_both_layouts() {
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        let web = b.open_url_in_new_tab("https://example.org", 1);
        let settings = b.open_url_in_new_tab(InternalPage::Settings.url(), 2);
        let ui = UiState::default();
        let f = build_frame(&test_input(&b, &ui));
        for (id, tab) in &f.tab_rects {
            let mascot = f.main_list.images.iter().any(|image| {
                image.id == ImageId::Mascot && image.w == 16.0 && image.h == 16.0
                    && contains(tab, image.x + 8.0, image.y + 8.0)
                    && image.y + 8.0 == tab.y + tab.height / 2.0
            });
            assert_eq!(mascot, *id != web, "{layout:?}, {id:?}");
        }
        assert_eq!(f.tab_rects.len(), 3);
        assert!(f.tab_rects.iter().any(|(id, _)| *id == settings));
        assert!(f.main_list.texts.iter().all(|text| text.text != "Im"));
    }
}

fn find(f: &FrameOutput, a: &UiAction) -> imagine_engine::Rect {
    f.hit_boxes.iter().rev().find(|h| &h.action == a).unwrap_or_else(|| panic!("hitbox {a:?} absente")).rect
}

fn sugg(p: &str, c: &str) -> Suggestion {
    Suggestion {
        kind: SuggestionKind::Autocomplete,
        recent_search: false,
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
            assert_eq!((f.content_rect.x, f.content_rect.y, f.content_rect.width, f.content_rect.height), (0.0, 82.0 + BOOKMARKS_BAR_H, 1280.0, 718.0 - BOOKMARKS_BAR_H));
            let f = frame(&b1, &ui, theme, plat, true, None);
            assert_eq!((f.content_rect.x, f.content_rect.y, f.content_rect.width, f.content_rect.height), (248.0, 8.0, 1024.0, 784.0));
            // La chrome (sidebar) ne chevauche pas le contenu.
            assert!(f.content_rect.x >= 240.0);
        }
    }
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width
        && a.y < b.y + b.height && b.y < a.y + a.height
}

#[test]
fn responsive_chrome_handles_small_windows_with_overlays() {
    let mut omnibox = UiState::default();
    omnibox.open_omnibox("https://example.com");
    omnibox.omnibox_cursor_x_px = 800.0;
    omnibox.omnibox_suggestions = (0..6).map(|i| sugg(&format!("suggestion {i}"), "")).collect();
    let menu = UiState { menu_open: true, ..UiState::default() };
    let context = UiState { context_menu: Some(ctx_menu(900.0, 900.0)), ..UiState::default() };
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let b = browser(layout);
        for width in [1.0, 120.0, 125.0, 204.0, 240.0, 320.0, 480.0, 720.0] {
            for height in [1.0, 180.0, 240.0, 480.0] {
                for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
                    for ui in [&omnibox, &menu, &context] {
                        for inline_overlay in [true, false] {
                            let f = build_frame(&RenderInput { width, height, platform, inline_overlay, ..test_input(&b, ui) });
                            let vertical = layout == LayoutMode::Vertical && width >= 640.0 && height >= 360.0;
                            assert_eq!(f.content_rect.x, if vertical { 248.0 } else { 0.0 });
                            assert!(f.content_rect.width >= 0.0 && f.content_rect.height >= 0.0);
                            if width >= 240.0 {
                                let bar = find(&f, &UiAction::OpenOmnibox);
                                let dots = find(&f, &UiAction::ToggleMenu);
                                assert!(!overlaps(bar, dots));
                                if platform == PlatformChrome::Windows {
                                    let close = find(&f, &UiAction::WindowClose);
                                    assert!(!overlaps(close, bar) && !overlaps(close, dots));
                                }
                                if !vertical {
                                    let address = address_bar_rect(width, false);
                                    assert!(address.x >= 0.0 && address.x + address.width <= dots.x - 8.0);
                                }
                            }
                            if let Some(rect) = f.overlay_rect {
                                assert!(rect.width > 0.0 && rect.height > 0.0);
                                assert!(rect.x >= 0.0 && rect.x + rect.width <= width + 0.01);
                                assert!(rect.y >= 0.0 && rect.y + rect.height <= height + 0.01);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn fullscreen_clears_chrome_and_uses_the_entire_window() {
    let b = browser(LayoutMode::Vertical);
    let ui = UiState {
        content_fullscreen: true,
        omnibox_open: true,
        find_open: true,
        menu_open: true,
        context_menu: Some(ctx_menu(20.0, 30.0)),
        pending_password: Some(crate::PendingPassword { origin: String::new(), username: String::new(), password: String::new() }),
        toast: Some("Message".into()),
        ..UiState::default()
    };
    for inline_overlay in [true, false] {
        let f = build_frame(&RenderInput { width: 720.0, height: 480.0, resize_inset: 6.0, inline_overlay, ..test_input(&b, &ui) });
        assert_eq!(f.content_rect, Rect { x: 0.0, y: 0.0, width: 720.0, height: 480.0 });
        assert_eq!(f.main_list.clear_color, ThemePalette::for_theme(ResolvedTheme::Light).content_bg);
        assert!(f.main_list.quads.is_empty() && f.main_list.texts.is_empty() && !f.main_list.has_overlay());
        assert!(f.overlay_list.is_none() && f.overlay_rect.is_none() && f.overlay_panel_rect.is_none());
        assert!(f.hit_boxes.is_empty() && f.overlay_hit_boxes.is_empty());
        assert_eq!(f.tab_bar_rect, Rect::default());
        assert!(f.tab_rects.is_empty());
    }
}

#[test]
fn content_rect_reserves_the_resize_inset() {
    let ui = UiState::default();
    let mut b = browser(LayoutMode::Horizontal);
    let frame = |browser: &BrowserState| build_frame(&RenderInput { resize_inset: 6.0, ..test_input(browser, &ui) });
    assert_eq!(frame(&b).content_rect, Rect { x: 6.0, y: 82.0 + BOOKMARKS_BAR_H, width: 1268.0, height: 712.0 - BOOKMARKS_BAR_H });
    b.settings.layout = LayoutMode::Vertical;
    assert_eq!(frame(&b).content_rect, Rect { x: 248.0, y: 8.0, width: 1018.0, height: 778.0 });
}

#[test]
fn url_drag_badge_has_priority_over_the_address_bar() {
    let mut b = browser(LayoutMode::Horizontal);
    let mut ui = UiState::default();
    assert!(!has(&build_frame(&test_input(&b, &ui)), &UiAction::DragCurrentUrl));
    b.open_url_in_new_tab("https://example.com", 0);
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        b.settings.layout = layout;
        let f = build_frame(&test_input(&b, &ui));
        let badge = find(&f, &UiAction::DragCurrentUrl);
        let bar = find(&f, &UiAction::OpenOmnibox);
        let (x, y) = center(&badge);
        assert_eq!(badge.x, bar.x + 6.0);
        assert!(contains(&bar, x, y));
        assert_eq!(f.hit_test_main(x, y), Some(UiAction::DragCurrentUrl));
    }
    ui.open_omnibox("https://example.com");
    let f = build_frame(&RenderInput { inline_overlay: true, ..test_input(&b, &ui) });
    assert!(!has(&f, &UiAction::DragCurrentUrl));
}

#[test]
fn toolbar_space_thresholds_keep_the_essential_controls_available() {
    let mut b = browser(LayoutMode::Horizontal);
    b.open_url_in_new_tab("http://example.com", 0);
    b.set_active_zoom(1.25);
    let tab = b.tabs.last_mut().unwrap();
    tab.can_go_back = true;
    tab.can_go_forward = true;
    tab.is_loading = false;
    let ui = UiState::default();
    for width in [240.0, 299.0, 300.0, 399.0, 400.0, 559.0, 560.0, 719.0, 720.0] {
        let f = build_frame(&RenderInput { width, height: 180.0, ..test_input(&b, &ui) });
        let bar = find(&f, &UiAction::OpenOmnibox);
        assert!(bar.width > 0.0 && bar.x + bar.width <= find(&f, &UiAction::ToggleMenu).x - 8.0);
        for (action, shown) in [
            (UiAction::GoBack, width >= 300.0),
            (UiAction::GoForward, width >= 400.0),
            (UiAction::Reload, width >= 300.0),
            (UiAction::ToggleReaderMode, width >= 560.0),
            (UiAction::ResetZoom, width >= 560.0),
            (UiAction::DragCurrentUrl, bar.width >= 120.0),
            (UiAction::OpenBookmarkPopover, bar.width >= 96.0),
            (UiAction::LookupOsKeychain, bar.width >= 220.0),
        ] {
            assert_eq!(has(&f, &action), shown, "{width}px, {action:?}");
        }
    }
}

#[test]
fn pip_rect_respects_corners_margins_and_aspect_ratio() {
    let content = r(240.0, 98.0, 1100.0, 650.0);
    for (corner, x, y) in [
        (PipCorner::TopLeft, 256.0, 114.0),
        (PipCorner::TopRight, 940.0, 114.0),
        (PipCorner::BottomLeft, 256.0, 516.0),
        (PipCorner::BottomRight, 940.0, 516.0),
    ] {
        assert_eq!(crate::pip_rect(content, corner), r(x, y, 384.0, 216.0));
    }

    for (width, height) in [(640.0, 400.0), (600.0, 200.0), (320.0, 190.0), (180.0, 110.0)] {
        let rect = crate::pip_rect(r(0.0, 0.0, width, height), PipCorner::BottomRight);
        assert!(rect.width > 0.0 && rect.width < 384.0);
        assert!((rect.width / rect.height - 16.0 / 9.0).abs() < 0.001);
        assert!(rect.width <= 0.45 * (width - 32.0) + 0.001);
        assert!(rect.height <= 0.45 * (height - 32.0) + 0.001);
        assert!((rect.x + rect.width - (width - 16.0)).abs() < 0.001);
        assert!((rect.y + rect.height - (height - 16.0)).abs() < 0.001);
    }
    let readable = crate::pip_rect(r(0.0, 0.0, 400.0, 250.0), PipCorner::BottomRight);
    assert!(readable.width >= 160.0 && readable.height >= 90.0);
    for (width, height) in [(179.0, 500.0), (500.0, 109.0)] {
        assert_eq!(
            crate::pip_rect(r(0.0, 0.0, width, height), PipCorner::BottomRight),
            Rect::default(),
        );
    }
}

#[test]
fn pip_rect_for_aspect_sizes_and_positions_each_video_format() {
    let content = r(40.0, 60.0, 1280.0, 720.0);
    for (aspect, expected_w, expected_h) in [
        (16.0 / 9.0, 384.0, 216.0),
        (21.0 / 9.0, 439.93, 188.54),
        (2560.0 / 1080.0, 443.41, 187.06),
        (4.0 / 3.0, 332.55, 249.42),
        (1.0, 288.0, 288.0),
        (9.0 / 16.0, 174.15, 309.6),
    ] {
        let rect = crate::pip_rect_for_aspect(content, PipCorner::BottomRight, aspect);
        assert!((rect.width - expected_w).abs() < 0.02, "{rect:?}");
        assert!((rect.height - expected_h).abs() < 0.02, "{rect:?}");
        assert!((rect.width / rect.height - aspect).abs() < 0.001);
        assert!(rect.x >= content.x + 16.0 && rect.y >= content.y + 16.0);
        assert!((rect.x + rect.width - (content.x + content.width - 16.0)).abs() < 0.001);
        assert!((rect.y + rect.height - (content.y + content.height - 16.0)).abs() < 0.001);
    }

    assert_eq!(UiState::default().pip_aspect, DEFAULT_PIP_ASPECT);
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.0] {
        assert_eq!(crate::normalize_pip_aspect(invalid), DEFAULT_PIP_ASPECT);
    }
    assert_eq!(crate::normalize_pip_aspect(0.1), 0.45);
    assert_eq!(crate::normalize_pip_aspect(5.0), 3.0);
}

#[test]
fn resolve_pip_rect_places_the_default_and_refits_custom_geometry_after_a_window_resize() {
    let corner = PipCorner::BottomRight;
    let aspect = DEFAULT_PIP_ASPECT;
    let content = r(240.0, 98.0, 1100.0, 650.0);
    assert_eq!(crate::resolve_pip_rect(content, corner, None, aspect), r(940.0, 516.0, 384.0, 216.0));

    let custom = r(700.0, 330.0, 600.0, 337.5);
    assert_eq!(crate::resolve_pip_rect(content, corner, Some(custom), aspect), custom);
    let smaller = r(300.0, 125.0, 400.0, 250.0);
    assert_eq!(
        crate::resolve_pip_rect(smaller, corner, Some(custom), aspect),
        r(392.0, 198.25, 300.0, 168.75),
    );
    assert_eq!(
        crate::resolve_pip_rect(smaller, corner, Some(r(0.0, 0.0, 30.0, 99.0)), aspect),
        r(308.0, 133.0, 110.0 * aspect, 110.0),
    );
    let short = r(10.0, 20.0, 300.0, 120.0);
    let fitted = crate::resolve_pip_rect(short, corner, Some(custom), aspect);
    assert!((fitted.height - 90.0).abs() < 0.001);
    assert_eq!(fitted.height, fitted.width / (16.0 / 9.0));
    assert_eq!(crate::resolve_pip_rect(r(0.0, 0.0, 179.0, 300.0), corner, Some(custom), aspect), Rect::default());
    assert_eq!(crate::resolve_pip_rect(r(0.0, 0.0, 300.0, 109.0), corner, Some(custom), aspect), Rect::default());
}

#[test]
fn custom_pip_preserves_area_and_clamps_position_across_format_changes() {
    let content = r(0.0, 0.0, 1280.0, 720.0);
    let original = r(900.0, 500.0, 352.0, 198.0);
    let mut previous = original;
    for aspect in [21.0 / 9.0, 4.0 / 3.0] {
        let rect = crate::resolve_pip_rect(content, PipCorner::BottomRight, Some(previous), aspect);
        assert!((rect.width / rect.height - aspect).abs() < 0.001);
        assert!((rect.width * rect.height - original.width * original.height).abs() < 0.02);
        assert_eq!(rect.x, previous.x.min(content.width - 8.0 - rect.width));
        assert_eq!(rect.y, previous.y.min(content.height - 8.0 - rect.height));
        assert!(rect.x >= 8.0 && rect.y >= 8.0);
        assert!(rect.x + rect.width <= content.width - 8.0 && rect.y + rect.height <= content.height - 8.0);
        previous = rect;
    }
}

#[test]
fn pip_move_preserves_size_and_clamps_to_all_four_edges() {
    let content = r(240.0, 98.0, 1000.0, 600.0);
    let start = r(520.0, 360.0, 160.0, 90.0);
    for (dx, dy, x, y) in [
        (36.0, -21.0, 556.0, 339.0),
        (-2000.0, 0.0, 248.0, 360.0),
        (2000.0, 0.0, 1072.0, 360.0),
        (0.0, -2000.0, 520.0, 106.0),
        (0.0, 2000.0, 520.0, 600.0),
    ] {
        assert_eq!(crate::apply_pip_drag(start, PipDragMode::Move, dx, dy, content, DEFAULT_PIP_ASPECT), r(x, y, 160.0, 90.0));
    }
}

#[test]
fn pip_resize_preserves_the_opposite_anchor_for_every_handle() {
    use PipDragMode::*;
    let content = r(40.0, 60.0, 1200.0, 800.0);
    let start = r(444.0, 340.0, 320.0, 180.0);
    for (mode, hx, hy, expected_max) in [
        (North, 0.0, -1.0, 452.0 * (16.0 / 9.0)),
        (South, 0.0, 1.0, 900.0),
        (East, 1.0, 0.0, 788.0),
        (West, -1.0, 0.0, 716.0),
        (NorthWest, -1.0, -1.0, 716.0),
        (NorthEast, 1.0, -1.0, 788.0),
        (SouthWest, -1.0, 1.0, 716.0),
        (SouthEast, 1.0, 1.0, 788.0),
    ] {
        for (dx, dy, expected_width) in [
            (64.0, 36.0, 384.0),
            (-2000.0, -2000.0, 110.0 * DEFAULT_PIP_ASPECT),
            (2000.0, 2000.0, expected_max),
        ] {
            let rect = crate::apply_pip_drag(start, mode, hx * dx, hy * dy, content, DEFAULT_PIP_ASPECT);
            assert!((rect.width - expected_width).abs() < 0.001, "{mode:?} {rect:?}");
            assert_eq!(rect.height, rect.width / (16.0 / 9.0));
            let anchor = |rect: Rect| (
                rect.x + rect.width * (1.0 - hx) * 0.5,
                rect.y + rect.height * (1.0 - hy) * 0.5,
            );
            let (x, y) = anchor(rect);
            let (sx, sy) = anchor(start);
            assert!((x - sx).abs() < 0.001 && (y - sy).abs() < 0.001, "{mode:?} {rect:?}");
            assert!(rect.x >= 48.0 && rect.y >= 68.0);
            assert!(rect.x + rect.width <= 1232.001 && rect.y + rect.height <= 852.001);
        }
    }
}

#[test]
fn pip_resize_preserves_the_video_format_and_opposite_anchor_for_all_handles() {
    use PipDragMode::*;
    let content = r(40.0, 60.0, 1200.0, 800.0);
    for aspect in [21.0 / 9.0, 4.0 / 3.0, 9.0 / 16.0] {
        let start = r(444.0, 270.0, 288.0, 288.0 / aspect);
        for (mode, hx, hy) in [
            (North, 0.0, -1.0), (South, 0.0, 1.0), (East, 1.0, 0.0), (West, -1.0, 0.0),
            (NorthWest, -1.0, -1.0), (NorthEast, 1.0, -1.0),
            (SouthWest, -1.0, 1.0), (SouthEast, 1.0, 1.0),
        ] {
            let width_delta = if aspect < 1.0 { -18.0 } else { 48.0 };
            let rect = crate::apply_pip_drag(start, mode, hx * width_delta, hy * width_delta / aspect, content, aspect);
            assert!((rect.width - (start.width + width_delta)).abs() < 0.001, "{mode:?} {rect:?}");
            assert_eq!(rect.height, rect.width / aspect);
            let anchor = |rect: Rect| (
                rect.x + rect.width * (1.0 - hx) * 0.5,
                rect.y + rect.height * (1.0 - hy) * 0.5,
            );
            let (x, y) = anchor(rect);
            let (sx, sy) = anchor(start);
            assert!((x - sx).abs() < 0.001 && (y - sy).abs() < 0.001, "{aspect} {mode:?} {rect:?}");
        }
    }
}

#[test]
fn pip_resize_respects_tight_anchors_and_centers_side_handles_when_space_allows() {
    let content = r(40.0, 60.0, 1000.0, 600.0);
    let start = r(48.0, 68.0, 320.0, 180.0);
    let east = crate::apply_pip_drag(start, PipDragMode::East, 2000.0, 0.0, content, DEFAULT_PIP_ASPECT);
    assert_eq!(east, r(48.0, 68.0, 750.0, 421.875));
    let south = crate::apply_pip_drag(start, PipDragMode::South, 0.0, 2000.0, content, DEFAULT_PIP_ASPECT);
    assert_eq!(south, east);

    let near_edge = r(780.0, 540.0, 160.0, 90.0);
    let corner = crate::apply_pip_drag(near_edge, PipDragMode::SouthEast, 2000.0, 2000.0, content, DEFAULT_PIP_ASPECT);
    assert_eq!(corner, r(780.0, 540.0, 112.0 * (16.0 / 9.0), 112.0));
    let small = r(0.0, 0.0, 270.0, 160.0);
    let min = crate::apply_pip_drag(r(20.0, 30.0, 176.0, 99.0), PipDragMode::East, -500.0, 0.0, small, DEFAULT_PIP_ASPECT);
    assert_eq!(min.width, 110.0 * DEFAULT_PIP_ASPECT);
    assert_eq!(min.height, 110.0);
    assert!((min.y + min.height * 0.5 - 79.5).abs() < 0.001);
}

#[test]
fn toolbar_pip_button_is_conditional_and_has_its_own_space() {
    let mut b = browser(LayoutMode::Horizontal);
    let tab = b.open_url_in_new_tab("https://example.com", 0);
    b.set_active_zoom(1.25);
    b.settings.show_home_button = true;
    b.settings.show_downloads_button = true;
    let plain = UiState { update_status: available_update(), ..UiState::default() };
    let video = UiState { active_tab_has_video: true, ..plain.clone() };
    let pip = UiState { pip_tab: Some(tab), ..plain.clone() };
    let f = |b: &BrowserState, ui: &UiState, width| build_frame(&RenderInput { width, ..test_input(b, ui) });
    for width in [459.0, 460.0, 480.0, 500.0, 560.0, 1280.0] {
        assert!(!has(&f(&b, &plain, width), &UiAction::TogglePip));
        for ui in [&video, &pip] {
            let frame = f(&b, ui, width);
            assert_eq!(has(&frame, &UiAction::TogglePip), width >= 460.0);
            if width >= 460.0 {
                let button = find(&frame, &UiAction::TogglePip);
                let address = find(&frame, &UiAction::OpenOmnibox);
                assert!(address.width > 0.0 && address.x + address.width <= button.x);
                assert_eq!(frame.hit_test_main(button.x + 14.0, button.y + 14.0), Some(UiAction::TogglePip));
                for hit in frame.hit_boxes.iter().filter(|hit| {
                    hit.rect.y == button.y || matches!(hit.action, UiAction::ToggleReaderMode | UiAction::ResetZoom)
                }) {
                    if hit.action != UiAction::TogglePip {
                        assert!(hit.rect.x + hit.rect.width <= button.x || button.x + button.width <= hit.rect.x);
                    }
                }
            }
        }
    }
    b.switch_active_engine(EngineKind::Reader);
    assert!(!has(&f(&b, &pip, 1280.0), &UiAction::TogglePip));
    b.open_new_tab(1);
    assert!(!has(&f(&b, &video, 1280.0), &UiAction::TogglePip));
}

#[test]
fn pip_source_tab_has_an_accent_indicator_in_both_layouts() {
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        let tab = b.open_url_in_new_tab("https://example.com", 0);
        b.open_new_tab(1);
        let idle = UiState::default();
        let pip = UiState { pip_tab: Some(tab), ..idle.clone() };
        let accent = frame(&b, &pip, ResolvedTheme::Light, PlatformChrome::MacOs, false, None);
        let plain = frame(&b, &idle, ResolvedTheme::Light, PlatformChrome::MacOs, false, None);
        let rc = find(&accent, &UiAction::ActivateTab(tab));
        let indicator = accent.main_list.quads.iter().find(|q| {
            q.width == 14.0 && q.height == 10.0 && contains(&rc, q.x, q.y)
                && q.border_color == ThemePalette::for_theme_and_accent(ResolvedTheme::Light, b.settings.accent).accent
        }).expect("indicateur PiP sur l'onglet source");
        assert!(!plain.main_list.quads.contains(indicator));
    }
}

fn available_update() -> UpdateStatus {
    UpdateStatus::Available(AvailableUpdate {
        version: "2.0.0".into(),
        tag: "v2.0.0".into(),
        release_url: String::new(),
        asset_name: String::new(),
        download_url: String::new(),
        checksum_url: String::new(),
        asset_size: None,
    })
}

#[test]
fn update_pill_keeps_the_toolbar_controls_apart() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active("https://example.com", 1);
    b.set_active_zoom(1.25);
    b.settings.show_home_button = true;
    b.settings.show_downloads_button = true;
    let idle = UiState::default();
    let ui = UiState { update_status: available_update(), ..UiState::default() };
    let pal = ThemePalette::for_theme(ResolvedTheme::Light);
    for width in [240.0, 499.0, 500.0, 560.0, 1280.0] {
        let frame = |ui| build_frame(&RenderInput { width, ..test_input(&b, ui) });
        let base = frame(&idle);
        let updated = frame(&ui);
        assert!(!has(&base, &UiAction::InstallUpdate));
        let dots = find(&updated, &UiAction::ToggleMenu);
        let address = find(&updated, &UiAction::OpenOmnibox);
        assert_eq!(dots, find(&base, &UiAction::ToggleMenu));
        if width < 500.0 {
            assert!(!has(&updated, &UiAction::InstallUpdate));
            assert_eq!(address, find(&base, &UiAction::OpenOmnibox));
            assert!(updated.main_list.quads.iter().any(|q| q.x == dots.x + dots.width - 7.0
                && q.y == dots.y && q.width == 7.0 && q.height == 7.0 && q.fill == pal.accent));
            continue;
        }
        let pill = find(&updated, &UiAction::InstallUpdate);
        let (x, y) = center(&pill);
        assert_eq!(updated.hit_test_main(x, y), Some(UiAction::InstallUpdate));
        assert!(address.width > 0.0 && address.x + address.width <= pill.x);
        assert!(pill.x + pill.width <= dots.x);
        for action in [
            UiAction::OpenInternalPage(InternalPage::Downloads),
            UiAction::ResetZoom,
            UiAction::ToggleReaderMode,
        ] {
            if has(&updated, &action) {
                let control = find(&updated, &action);
                assert!(address.x + address.width <= control.x && control.x + control.width <= pill.x);
            }
        }
    }
}

#[test]
fn update_pill_reserves_space_below_sidebar_tabs() {
    let mut b = browser(LayoutMode::Vertical);
    for i in 0..15 {
        b.open_url_in_new_tab("https://example.com", i);
    }
    let folders = [folder(3, "Travail", BOOKMARKS_BAR_FOLDER_ID)];
    let data = PageData { bookmark_folders: &folders, ..PageData::default() };
    let idle = UiState::default();
    let ui = UiState { update_status: available_update(), ..UiState::default() };
    for height in [360.0, 480.0, 800.0] {
        let frame = |ui| build_frame(&RenderInput { height, data, ..test_input(&b, ui) });
        let base = frame(&idle);
        let updated = frame(&ui);
        assert!(!has(&base, &UiAction::InstallUpdate));
        let pill = find(&updated, &UiAction::InstallUpdate);
        let (x, y) = center(&pill);
        assert_eq!(updated.hit_test_main(x, y), Some(UiAction::InstallUpdate));
        assert!(updated.tab_bar_rect.y + updated.tab_bar_rect.height <= pill.y);
        assert!(!updated.tab_rects.is_empty());
        assert!(updated.tab_rects.iter().all(|(_, tab)| !overlaps(*tab, pill)));
        assert!(!overlaps(find(&updated, &UiAction::NewTab), pill));
        assert!(pill.y + pill.height <= find(&updated, &UiAction::ToggleMenu).y);
    }
}

#[test]
fn memory_monitor_is_accessible_from_menu_without_a_chrome_badge() {
    let ui = UiState { menu_open: true, active_submenu: Some(MainSubmenu::MoreTools), ..UiState::default() };
    let memory = UiAction::OpenInternalPage(InternalPage::Memory);
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let b = browser(layout);
        let f = build_frame(&test_input(&b, &ui));
        assert!(!has(&f, &memory));
        assert!(f.overlay_hit_boxes.iter().any(|h| h.action == memory));
        let total = imagine_platform::format_bytes(mem().total_bytes);
        assert!(f.main_list.texts.iter().all(|span| span.text != total));
    }
}

#[test]
fn overflowed_tab_bars_expose_visible_tabs_and_the_drop_marker() {
    let mut b = browser(LayoutMode::Horizontal);
    for _ in 0..15 {
        b.open_new_tab(0);
    }
    let active = b.tabs[10].id;
    b.activate_tab(active, 1);
    let ui = UiState { dragging_tab: Some(active), tab_drop_index: Some(10), ..UiState::default() };
    let accent = ThemePalette::for_theme(ResolvedTheme::Light).accent_bright;
    for (layout, width, height) in [(LayoutMode::Horizontal, 240.0, 180.0), (LayoutMode::Vertical, 720.0, 360.0)] {
        b.settings.layout = layout;
        let f = build_frame(&RenderInput { width, height, platform: PlatformChrome::Windows, ..test_input(&b, &ui) });
        assert!(f.tab_rects.len() < b.tabs.len());
        assert!(f.tab_rects.windows(2).all(|tabs| tabs[0].0.0 + 1 == tabs[1].0.0));
        let close = find(&f, &UiAction::WindowClose);
        let plus = find(&f, &UiAction::NewTab);
        assert!(!overlaps(close, plus));
        for (id, rect) in &f.tab_rects {
            let (x, y) = center(rect);
            assert!(contains(&f.tab_bar_rect, x, y));
            assert!(!overlaps(close, *rect));
            assert_eq!(find(&f, &UiAction::ActivateTab(*id)), *rect);
        }
        let (x, y) = center(&close);
        assert_eq!(f.hit_test_main(x, y), Some(UiAction::WindowClose));
        let rc = f.tab_rects.iter().find(|(id, _)| *id == active).unwrap().1;
        assert!(f.main_list.quads.iter().any(|q| q.x == rc.x && q.y == rc.y && q.border_color == accent));
        assert!(f.main_list.quads.iter().any(|q| q.fill == accent && match layout {
            LayoutMode::Horizontal | LayoutMode::Compact => q.width == 2.0 && (q.x - rc.x).abs() <= 1.0,
            LayoutMode::Vertical => q.height == 2.0 && (q.y - rc.y).abs() <= 1.0,
        }));
        if layout == LayoutMode::Horizontal {
            assert!(!f.main_list.texts.iter().any(|t| t.text.starts_with("Nouvel onglet")));
            assert!(!f.hit_boxes.iter().any(|h| matches!(h.action, UiAction::CloseTab(_))));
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
    assert!(first.x >= MAC_TRAFFIC_LIGHTS_W);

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
fn omnibox_draws_recent_searches_and_scrolls_to_all_results() {
    let b = browser(LayoutMode::Horizontal);
    let mut ui = UiState::default();
    ui.open_omnibox("");
    ui.omnibox_suggestions = (0..8).map(|i| sugg(&format!("résultat {i}"), "texte")).collect();
    ui.omnibox_suggestions[0] = Suggestion {
        kind: SuggestionKind::History,
        recent_search: true,
        secondary: Some("Recherche récente".into()),
        ..sugg("météo paris", "météo paris")
    };
    let f = build_frame(&test_input(&b, &ui));
    let texts = &f.overlay_list.as_ref().unwrap().texts;
    assert!(texts.iter().any(|text| text.text == "↺"));
    assert!(texts.iter().any(|text| text.text == "Recherche récente"));

    ui.omnibox_select_prev();
    assert_eq!(ui.omnibox_selected, 7);
    let f = build_frame(&test_input(&b, &ui));
    let last = f.overlay_hit_boxes.iter().find(|hit| hit.action == UiAction::SelectSuggestion(7)).unwrap();
    assert_eq!(f.hit_test_overlay(last.rect.x + 1.0, last.rect.y + 1.0), Some(UiAction::SelectSuggestion(7)));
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
fn newtab_search_focus_is_cleared_on_close_or_reopen() {
    let mut ui = UiState::default();
    ui.open_omnibox("ancienne recherche");
    ui.open_newtab_search();
    assert!(ui.omnibox_open && ui.omnibox_from_newtab && ui.omnibox_input.is_empty());
    ui.close_omnibox();
    assert!(!ui.omnibox_open && !ui.omnibox_from_newtab);

    ui.open_newtab_search();
    ui.close_all_menus();
    assert!(!ui.omnibox_from_newtab);

    ui.open_newtab_search();
    ui.open_omnibox("");
    assert!(ui.omnibox_open && !ui.omnibox_from_newtab);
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
        let show_shortcuts = layout == LayoutMode::Horizontal;
        assert_eq!(f.main_list.quads.iter().any(|q| q.dashed_border), show_shortcuts);
        assert_eq!(has(&f, &UiAction::OpenAddShortcut), show_shortcuts);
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
        assert!(has(&f, &UiAction::OpenSettingsSection(SettingsSection::General)));
    }
}

fn settings_sections() -> [(SettingsSection, &'static str, Vec<UiAction>); 8] {
    use SettingsSection::*;
    [
        (General, "Général", vec![
            UiAction::CycleStartupBehavior, UiAction::ToggleEcoMode, UiAction::AdjustMaxLiveWebviews(-1),
            UiAction::AdjustMaxLiveWebviews(1), UiAction::OpenInternalPage(InternalPage::Memory), UiAction::OpenCustomize,
            UiAction::RequestDefaultBrowser, UiAction::ToggleLaunchAtLogin, UiAction::OpenOnboarding,
        ]),
        (SearchEngine, "Moteur de recherche", SearchEngineId::ALL.into_iter()
            .map(UiAction::SetSearchEngine)
            .chain([UiAction::ToggleGoogleSuggestions, UiAction::ToggleAutocompleteUrls]).collect()),
        (Appearance, "Apparence", vec![
            UiAction::SetLayout(LayoutMode::Compact), UiAction::SetLayout(LayoutMode::Horizontal), UiAction::SetLayout(LayoutMode::Vertical),
            UiAction::SetTheme(ThemeMode::System), UiAction::SetTheme(ThemeMode::Light), UiAction::SetTheme(ThemeMode::Dark),
            UiAction::ToggleBookmarksBar, UiAction::ToggleChromeTranslucency, UiAction::CycleFontSize, UiAction::CycleDefaultZoom, UiAction::OpenCustomize,
        ]),
        (Bookmarks, "Favoris", vec![
            UiAction::ToggleBookmarksBar, UiAction::ToggleChromeTranslucency, UiAction::OpenInternalPage(InternalPage::Bookmarks), UiAction::OpenInternalPage(InternalPage::Import),
        ]),
        (Privacy, "Confidentialité et sécurité", vec![
            UiAction::ClearBrowsingData, UiAction::ToggleThirdPartyCookies, UiAction::CycleSafeBrowsing,
            UiAction::ToggleAdblock, UiAction::ToggleAlwaysHttps, UiAction::ToggleDoNotTrack,
            UiAction::OpenInternalPage(InternalPage::Passwords), UiAction::OpenGooglePasswordManager, UiAction::ImportPasswordsCsv,
        ]),
        (Downloads, "Téléchargements", vec![
            UiAction::ToggleDownloadsButton, UiAction::OpenInternalPage(InternalPage::Downloads),
        ]),
        (Languages, "Langues", vec![]),
        (About, "À propos d'Imagine", vec![UiAction::OpenInternalPage(InternalPage::Memory), UiAction::CheckForUpdates]),
    ]
}

#[test]
fn settings_sections_expose_their_controls() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active(InternalPage::Settings.url(), 1);
    let nav_border = 230.0;
    for (settings_section, title, actions) in settings_sections() {
        let ui = UiState { settings_section, ..UiState::default() };
        let f = build_frame(&RenderInput { height: 1100.0, ..test_input(&b, &ui) });
        let title = f.main_list.texts.iter().find(|t| t.text == title && t.x > nav_border);
        assert!(title.is_some(), "{settings_section:?}");
        assert!(has(&f, &UiAction::FocusSettingsSearch));
        for (section, _, _) in settings_sections() {
            assert!(has(&f, &UiAction::OpenSettingsSection(section)));
        }
        for action in actions {
            let (x, y) = center(&find(&f, &action));
            assert_eq!(f.hit_test_main(x, y), Some(action));
        }
        if settings_section == SettingsSection::Languages {
            assert!(f.main_list.texts.iter().any(|t| t.text == b.settings.language));
        }
        if settings_section == SettingsSection::About {
            assert!(f.main_list.images.iter().any(|image| {
                image.id == ImageId::Mascot && image.w == 48.0 && image.h == 48.0 && image.x > nav_border
            }));
        }
        if settings_section == SettingsSection::Appearance {
            let pal = ThemePalette::for_theme(ResolvedTheme::Light);
            for action in [UiAction::SetTheme(b.settings.theme), UiAction::SetLayout(b.settings.layout)] {
                let active = find(&f, &action);
                assert!(f.main_list.quads.iter().any(|q| q.x == active.x && q.y == active.y
                    && q.border_color == pal.accent && q.border_width == 2.0));
            }
            assert!(f.main_list.texts.iter().any(|t| t.text == "✓" && t.color == pal.accent));
        }
    }
}

#[test]
fn about_shows_update_status_and_wraps_the_controls() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active(InternalPage::Settings.url(), 1);
    for (status, message, label, action) in [
        (UpdateStatus::Idle, "Aucune mise à jour signalée.", "Rechercher une mise à jour", Some(UiAction::CheckForUpdates)),
        (UpdateStatus::UpToDate, "Imagine est à jour.", "Rechercher une mise à jour", Some(UiAction::CheckForUpdates)),
        (UpdateStatus::Checking, "Recherche de mise à jour…", "Recherche…", None),
        (available_update(), "Mise à jour v2.0.0 disponible", "Mettre à jour", Some(UiAction::InstallUpdate)),
        (
            UpdateStatus::Downloading { version: "2.0.0".into(), progress_pct: Some(42) },
            "Téléchargement de v2.0.0… 42 %",
            "Téléchargement…",
            None,
        ),
        (
            UpdateStatus::Installing { version: "2.0.0".into() },
            "Installation de v2.0.0 et redémarrage…",
            "Installation…",
            None,
        ),
        (
            UpdateStatus::Error("Vérification hors ligne".into()),
            "Vérification hors ligne",
            "Rechercher une mise à jour",
            Some(UiAction::CheckForUpdates),
        ),
    ] {
        let ui = UiState { settings_section: SettingsSection::About, update_status: status, ..UiState::default() };
        for width in [240.0, 1280.0] {
            let f = build_frame(&RenderInput { width, ..test_input(&b, &ui) });
            let memory = find(&f, &UiAction::OpenInternalPage(InternalPage::Memory));
            assert!(f.main_list.texts.iter().any(|t| t.text == label && t.y >= memory.y));
            if width == 1280.0 {
                assert!(f.main_list.texts.iter().any(|t| t.text == message && t.y < memory.y));
            }
            if let Some(action) = &action {
                let button = find(&f, action);
                let (x, y) = center(&button);
                assert_eq!(f.hit_test_main(x, y).as_ref(), Some(action));
                assert!(!overlaps(button, memory) && button.x + button.width <= width);
                if width == 240.0 {
                    assert_eq!(button.x, memory.x);
                    assert!(memory.y + memory.height <= button.y);
                } else {
                    assert_eq!(button.y, memory.y);
                    assert!(memory.x + memory.width <= button.x);
                }
            } else {
                assert!(!has(&f, &UiAction::InstallUpdate) && !has(&f, &UiAction::CheckForUpdates));
            }
        }
    }
}

#[test]
fn settings_live_search_filters_across_sections() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active(InternalPage::Settings.url(), 1);
    let ui = UiState { settings_search: "DONNEES de navigation".into(), settings_search_focused: true, ..UiState::default() };
    let f = build_frame(&test_input(&b, &ui));
    assert!(f.main_list.texts.iter().any(|t| t.text == "Résultats de recherche"));
    assert!(has(&f, &UiAction::ClearBrowsingData));
    assert!(!has(&f, &UiAction::ToggleDoNotTrack));
    assert!(!has(&f, &UiAction::SetTheme(ThemeMode::System)));

    let ui = UiState { settings_search: "barre de favoris".into(), ..UiState::default() };
    let f = build_frame(&test_input(&b, &ui));
    assert_eq!(f.hit_boxes.iter().filter(|h| h.action == UiAction::ToggleBookmarksBar).count(), 2);

    let ui = UiState { settings_search: "duckduckgo.com".into(), ..UiState::default() };
    let f = build_frame(&test_input(&b, &ui));
    assert!(has(&f, &UiAction::SetSearchEngine(SearchEngineId::DuckDuckGo)));
    assert!(!has(&f, &UiAction::SetSearchEngine(SearchEngineId::Google)));

    let ui = UiState { settings_search: "introuvable".into(), ..UiState::default() };
    let f = build_frame(&test_input(&b, &ui));
    assert!(f.main_list.texts.iter().any(|t| t.text == "Aucun paramètre trouvé"));
}

#[test]
fn settings_scrolls_in_small_windows_without_overlapping_controls() {
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        b.settings.bookmarks_bar_mode = BookmarksBarMode::Never;
        b.navigate_active(InternalPage::Settings.url(), 1);
        for (settings_section, _, actions) in settings_sections() {
            for width in [1.0, 120.0, 204.0, 240.0, 320.0, 480.0, 720.0] {
                for height in [1.0, 180.0, 240.0, 480.0] {
                    for page_scroll_y in [0.0, 41.0, 240.0, 500.0, 10_000.0] {
                        let ui = UiState { settings_section, page_scroll_y, ..UiState::default() };
                        let f = build_frame(&RenderInput { width, height, ..test_input(&b, &ui) });
                        let rc = f.content_rect;
                        let controls: Vec<_> = f.hit_boxes.iter()
                            .filter(|h| actions.contains(&h.action) && h.rect.y >= rc.y).collect();
                        for (i, hit) in controls.iter().enumerate() {
                            assert!(hit.rect.x >= rc.x && hit.rect.x + hit.rect.width <= rc.x + rc.width + 0.01);
                            assert!(hit.rect.y + hit.rect.height <= rc.y + rc.height + 0.01);
                            for next in &controls[i + 1..] {
                                assert!(!overlaps(hit.rect, next.rect), "{width}×{height}, {page_scroll_y}: {hit:?} / {next:?}");
                            }
                        }
                    }
                }
            }
        }
    }
    let b = {
        let mut b = browser(LayoutMode::Horizontal);
        b.navigate_active(InternalPage::Settings.url(), 1);
        b
    };
    let ui = UiState { page_scroll_y: 10_000.0, ..UiState::default() };
    let f = build_frame(&RenderInput { width: 320.0, height: 480.0, ..test_input(&b, &ui) });
    assert!(has(&f, &UiAction::OpenCustomize));
    assert!(has(&f, &UiAction::OpenSettingsSection(SettingsSection::Appearance)));
}

#[test]
fn memory_page_eco_toggle_shows_current_mode() {
    let mut b = browser(LayoutMode::Vertical);
    b.navigate_active("imagine://memory", 2);
    let ui = UiState::default();
    let pal = ThemePalette::for_theme(ResolvedTheme::Dark);
    for (limit, label, fill, border, color) in [
        (2, "Mode Éco : OFF", pal.surface_alt, 1.0, pal.text_secondary),
        (1, "Mode Éco : ON", pal.accent, 0.0, pal.on_accent),
    ] {
        b.settings.memory_policy.max_live_webviews = limit;
        let f = frame(&b, &ui, ResolvedTheme::Dark, PlatformChrome::MacOs, true, None);
        let eco = find(&f, &UiAction::ToggleEcoMode);
        let free = find(&f, &UiAction::HibernateAllBackground);
        let (x, y) = center(&eco);
        assert_eq!(f.hit_test_main(x, y), Some(UiAction::ToggleEcoMode));
        assert_eq!(eco.y, free.y);
        assert!(eco.x + eco.width < free.x);
        assert!(f.main_list.texts.iter().any(|t| t.text == label && t.x == eco.x && t.color == color));
        assert!(f.main_list.quads.iter().any(|q| q.x == eco.x && q.y == eco.y && q.fill == fill && q.border_width == border));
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
    assert!(f.overlay_hit_boxes.iter().all(|h| h.action != UiAction::OpenCustomize));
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
fn help_menu_about_icon_is_drawn_inline_and_in_its_own_surface() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active("https://example.org", 1);
    let ui = UiState {
        menu_open: true,
        active_submenu: Some(MainSubmenu::Help),
        ..UiState::default()
    };
    let action = UiAction::OpenSettingsSection(SettingsSection::About);
    for inline_overlay in [true, false] {
        let f = build_frame(&RenderInput { inline_overlay, ..test_input(&b, &ui) });
        let (row, images, x, y) = if inline_overlay {
            assert!(f.overlay_list.is_none());
            (find(&f, &action), &f.main_list.overlay_images, 0.0, 0.0)
        } else {
            let rect = f.overlay_rect.unwrap();
            let list = f.overlay_list.as_ref().unwrap();
            assert!(list.overlay_images.is_empty());
            (assert_overlay_click(&f, &action), &list.images, rect.x, rect.y)
        };
        assert!(f.main_list.images.is_empty());
        assert!(images.iter().any(|image| {
            image.id == ImageId::Mascot && image.w == 16.0 && image.h == 16.0
                && contains(&row, x + image.x + 8.0, y + image.y + 8.0)
        }));
    }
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
        chrome_translucent_effective: b.settings.chrome_translucent,
        platform: PlatformChrome::MacOs,
        memory: mem(),
        reader_doc: None,
        width: 1280.0,
        height: 800.0,
        resize_inset: 0.0,
        inline_overlay: inline,
        overlay_opaque: false,
        floating_separate_layer: false,
        native_glass_active: false,
        data,
    })
}

fn has(f: &FrameOutput, a: &UiAction) -> bool {
    f.hit_boxes.iter().any(|h| &h.action == a)
}

#[test]
fn bookmarks_bar_follows_settings_on_native_and_web_pages() {
    let bookmarks = [bookmark(1, "Mon favori", BOOKMARKS_BAR_FOLDER_ID)];
    let data = PageData { bookmarks: &bookmarks, ..PageData::default() };
    let open = crate::menu::bookmark_action(&bookmarks[0]);
    let browse = UiAction::OpenInternalPage(InternalPage::Bookmarks);
    let ui = UiState::default();
    let mut b = browser(LayoutMode::Horizontal);
    let base_y = TAB_BAR_H + TOOLBAR_H;
    assert_eq!(b.settings.bookmarks_bar_mode, BookmarksBarMode::NewTabOnly);
    for mode in BookmarksBarMode::ALL {
        b.settings.bookmarks_bar_mode = mode;
        for (url, expected) in [
            (InternalPage::NewTab.url(), mode != BookmarksBarMode::Never),
            ("https://example.com", mode == BookmarksBarMode::Always),
            (InternalPage::Settings.url(), mode == BookmarksBarMode::Always),
        ] {
            b.navigate_active(url, 1);
            let f = frame_data(&b, &ui, false, data);
            assert_eq!(has(&f, &open), expected, "{mode:?} sur {url}");
            assert_eq!(has(&f, &browse), expected);
            assert_eq!(f.content_rect.y, base_y + if expected { BOOKMARKS_BAR_H } else { 0.0 });
            if expected {
                let chip = find(&f, &open);
                assert!(chip.y >= base_y && chip.y + chip.height <= f.content_rect.y);
                let (x, y) = center(&chip);
                assert_eq!(f.hit_test_main(x, y), Some(open.clone()));
            }
        }
    }

    b.settings.bookmarks_bar_mode = BookmarksBarMode::Always;
    let fullscreen = UiState { content_fullscreen: true, ..UiState::default() };
    let f = frame_data(&b, &fullscreen, false, data);
    assert!(!has(&f, &open) && !has(&f, &browse));
    assert_eq!(f.content_rect.y, 0.0);

    let cutoff = base_y + BOOKMARKS_BAR_H + 40.0;
    for (height, show) in [(cutoff - 1.0, false), (cutoff, true)] {
        let f = build_frame(&RenderInput { height, data, ..test_input(&b, &ui) });
        assert_eq!(has(&f, &open), show);
        assert!(f.content_rect.height >= 40.0);
    }
}

#[test]
fn bookmarks_bar_fits_empty_state_and_overflow_links() {
    let b = browser(LayoutMode::Horizontal);
    let ui = UiState::default();
    let f = build_frame(&test_input(&b, &ui));
    assert!(has(&f, &UiAction::OpenInternalPage(InternalPage::Import)));
    assert!(f.main_list.texts.iter().any(|t| t.text == "Ajoutez des sites avec ☆ ou importez vos favoris"));

    let bookmarks: Vec<_> = (0..10).map(|id| Bookmark {
        id,
        url: format!("https://bookmark-{id}.example/"),
        title: format!("Favori {id} au titre très long qui ne tient pas dans la barre"),
        folder: String::new(),
        folder_id: imagine_core::BOOKMARKS_BAR_FOLDER_ID,
        created_at_ms: 0,
        position: id,
    }).collect();
    let data = PageData { bookmarks: &bookmarks, ..PageData::default() };
    let width = 320.0;
    let f = build_frame(&RenderInput { width, data, ..test_input(&b, &ui) });
    assert!(has(&f, &crate::menu::bookmark_action(&bookmarks[0])));
    let hidden = bookmarks.iter().filter(|b| !has(&f, &crate::menu::bookmark_action(b))).count();
    assert!(hidden > 0);
    let more = f.main_list.texts.iter().find(|t| t.text == format!("+{hidden}")).unwrap();
    let browse = UiAction::OpenInternalPage(InternalPage::Bookmarks);
    assert_eq!(f.hit_test_main(more.x + more.max_width / 2.0, more.y + more.max_height / 2.0), Some(browse.clone()));
    assert!(f.main_list.texts.iter().any(|t| t.text == "Autres favoris"));
    for hit in f.hit_boxes.iter().filter(|h| h.action == browse || matches!(h.action, UiAction::OpenBookmark { .. })) {
        if hit.rect.y < f.content_rect.y {
            assert!(hit.rect.x >= 0.0 && hit.rect.x + hit.rect.width <= width);
        }
    }
}

#[test]
fn new_internal_pages_render_and_empty_states() {
    use imagine_core::{Bookmark, DownloadItem, DownloadStatus, PasswordMeta};
    use imagine_search::HistoryEntry;
    let hist = [HistoryEntry { id: 7, url: "https://www.rust-lang.org/".into(), title: "Rust".into(), visit_count: 3, last_visited_ms: 1 }];
    let bms = [Bookmark { id: 4, url: "https://a.com/x".into(), title: "A".into(), folder: "".into(), folder_id: BOOKMARKS_BAR_FOLDER_ID, created_at_ms: 1, position: 0 }];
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
fn bookmarks_manager_renders_the_tree_table_and_empty_folder() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active(InternalPage::Bookmarks.url(), 1);
    let folders = [
        folder(3, "Rust", BOOKMARKS_BAR_FOLDER_ID),
        folder(4, "Async", 3),
        folder(5, "Lectures", BOOKMARKS_BAR_FOLDER_ID),
    ];
    let items = [
        Bookmark { url: "https://doc.rust-lang.org/book/".into(), created_at_ms: 1_794_441_600_000, ..bookmark(10, "Le livre Rust", 3) },
        bookmark(11, "Rustlings", 3),
        bookmark(12, "Tutoriel", 4),
    ];
    let data = PageData { bookmarks: &items, bookmark_folders: &folders, ..PageData::default() };
    let ui = UiState { bookmarks_selected_folder: 3, ..UiState::default() };
    let f = frame_data(&b, &ui, true, data);
    let texts = &f.main_list.texts;
    for label in ["Rust", "Async", "Lectures", "Autres favoris", "2 favoris · 1 dossier", "1 élément",
        "Nom", "Adresse", "Ajouté le", "Le livre Rust", "doc.rust-lang.org/book", "12 nov. 2026", "⌘F"] {
        assert!(texts.iter().any(|t| t.text == label), "{label}");
    }
    assert!(texts.iter().any(|t| t.text == "4" && t.x < 230.0), "compteur récursif de Rust");
    assert!(texts.iter().any(|t| t.text == "Barre de favoris ›" && t.x > 230.0));
    assert!(find(&f, &UiAction::SelectBookmarkFolder(4)).y < find(&f, &UiAction::ToggleSelectBookmark(10)).y);
    let remove = find(&f, &UiAction::DeleteBookmark(10));
    let more = find(&f, &UiAction::OpenBookmarkRowMenu(10));
    assert!(remove.x + remove.width <= more.x);
    assert_eq!(f.manager_bookmark_rects.len(), 2);
    assert!(f.manager_folder_rects.iter().filter(|(id, _)| *id == 4).count() >= 2);
    for action in [UiAction::FocusBookmarksSearch, UiAction::ToggleSelectAllBookmarks, UiAction::ToggleSelectBookmark(10),
        UiAction::DeleteBookmark(10), UiAction::OpenBookmarkRowMenu(10), UiAction::OpenAddBookmarkModal, UiAction::OpenNewFolderModal, UiAction::OpenInternalPage(InternalPage::Import)] {
        let (x, y) = center(&find(&f, &action));
        assert_eq!(f.hit_test_main(x, y), Some(action));
    }

    let ui = UiState { bookmarks_selected_folder: 5, ..UiState::default() };
    let f = frame_data(&b, &ui, true, data);
    for label in ["Aucun favori dans « Lectures »", "Ajouter un favori", "Importer des favoris"] {
        assert!(f.main_list.texts.iter().any(|t| t.text == label), "{label}");
    }
    let add = find(&f, &UiAction::OpenAddBookmarkModal);
    let import = find(&f, &UiAction::OpenInternalPage(InternalPage::Import));
    assert_eq!(add.y, import.y);
    assert!(!has(&f, &UiAction::ToggleSelectAllBookmarks));

    let ui = UiState { bookmarks_search: "TUTORIEL".into(), bookmarks_search_focused: true, ..ui };
    let f = build_frame(&RenderInput { data, platform: PlatformChrome::Windows, ..test_input(&b, &ui) });
    assert!(f.main_list.texts.iter().any(|t| t.text == "Ctrl+F"));
    assert!(f.main_list.texts.iter().any(|t| t.text == "Résultats de recherche"));
    assert!(has(&f, &UiAction::ToggleSelectBookmark(12)));
    assert!(!has(&f, &UiAction::ToggleSelectBookmark(10)));
}

#[test]
fn internal_page_navigation_adapts_at_the_620_pixel_breakpoint() {
    let mut b = browser(LayoutMode::Horizontal);
    let ui = UiState::default();
    let frame_at = |browser: &BrowserState, width| build_frame(&RenderInput { width, ..test_input(browser, &ui) });
    b.navigate_active(InternalPage::Settings.url(), 1);
    let search = UiAction::FocusSettingsSearch;
    assert!(find(&frame_at(&b, 619.0), &search).width > 550.0);
    assert!(find(&frame_at(&b, 620.0), &search).width < 230.0);

    b.navigate_active(InternalPage::Bookmarks.url(), 2);
    let other = UiAction::SelectBookmarkFolder(OTHER_BOOKMARKS_FOLDER_ID);
    assert!(find(&frame_at(&b, 619.0), &other).x > 230.0);
    assert!(find(&frame_at(&b, 620.0), &other).x < 230.0);
}

#[test]
fn bookmarks_manager_draws_only_visible_rows_without_shortening_the_scroll() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active(InternalPage::Bookmarks.url(), 1);
    let bookmarks: Vec<_> = (1..=200).map(|id| {
        bookmark(id, &format!("Site {id}"), BOOKMARKS_BAR_FOLDER_ID)
    }).collect();
    let data = PageData { bookmarks: &bookmarks, ..PageData::default() };
    let mut ui = UiState::default();
    let top = frame_data(&b, &ui, true, data);
    assert!(has(&top, &UiAction::ToggleSelectBookmark(1)));
    assert!(!has(&top, &UiAction::ToggleSelectBookmark(200)));
    assert!(!top.main_list.texts.iter().any(|text| text.text == "Site 200"));

    ui.page_scroll_y = f32::MAX;
    let bottom = frame_data(&b, &ui, true, data);
    assert!(has(&bottom, &UiAction::ToggleSelectBookmark(200)));
    assert!(!has(&bottom, &UiAction::ToggleSelectBookmark(1)));
    assert!(!bottom.main_list.texts.iter().any(|text| text.text == "Site 1"));
    assert_eq!(top.manager_bookmark_rects.len(), bookmarks.len());
    assert_eq!(bottom.manager_bookmark_rects.len(), bookmarks.len());
}

#[test]
fn bookmarks_manager_keeps_both_roots_visible_in_a_long_tree() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active(InternalPage::Bookmarks.url(), 1);
    let folders: Vec<_> = (3..100).map(|id| folder(id, &format!("Dossier {id}"), BOOKMARKS_BAR_FOLDER_ID)).collect();
    let data = PageData { bookmark_folders: &folders, ..PageData::default() };
    let ui = UiState { bookmarks_selected_folder: 97, ..UiState::default() };
    let f = frame_data(&b, &ui, true, data);
    for id in [BOOKMARKS_BAR_FOLDER_ID, OTHER_BOOKMARKS_FOLDER_ID, 97] {
        assert!(f.hit_boxes.iter().any(|h| h.rect.x < 230.0 && h.action == UiAction::SelectBookmarkFolder(id)));
    }
}

#[test]
fn bookmarks_manager_selection_and_destination_menu() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active(InternalPage::Bookmarks.url(), 1);
    let folders = [folder(3, "Rust", BOOKMARKS_BAR_FOLDER_ID)];
    let items = [bookmark(10, "GitHub", BOOKMARKS_BAR_FOLDER_ID), bookmark(11, "docs.rs", BOOKMARKS_BAR_FOLDER_ID)];
    let data = PageData { bookmarks: &items, bookmark_folders: &folders, ..PageData::default() };
    let ui = UiState { bookmarks_selected_ids: vec![10, 11], move_bookmarks_menu_open: true, ..UiState::default() };
    let f = frame_data(&b, &ui, true, data);
    assert!(f.main_list.texts.iter().any(|t| t.text == "2 favoris sélectionnés"));
    assert!(f.main_list.texts.iter().any(|t| t.text == "Ouvrir les 2"));
    for action in [
        UiAction::OpenSelectedBookmarksInTabs, UiAction::ToggleMoveBookmarksMenu, UiAction::DeleteSelectedBookmarks, UiAction::ClearBookmarkSelection,
        UiAction::MoveSelectedBookmarksToFolder(BOOKMARKS_BAR_FOLDER_ID), UiAction::MoveSelectedBookmarksToFolder(OTHER_BOOKMARKS_FOLDER_ID),
        UiAction::MoveSelectedBookmarksToFolder(3),
    ] {
        let (x, y) = center(&find(&f, &action));
        assert_eq!(f.hit_test_main(x, y), Some(action));
    }
}

#[test]
fn bookmarks_manager_modals_own_their_overlay_hits() {
    let mut b = browser(LayoutMode::Vertical);
    b.navigate_active(InternalPage::Bookmarks.url(), 1);
    let ui = UiState {
        add_bookmark_modal_open: true, add_bookmark_title: "Documentation Rust".into(),
        add_bookmark_url: "https://doc.rust-lang.org".into(), add_bookmark_field: 1,
        page_scroll_y: 80.0, ..UiState::default()
    };
    let f = frame_data(&b, &ui, true, PageData::default());
    for label in ["Ajouter un favori", "Documentation Rust", "https://doc.rust-lang.org"] {
        assert!(f.main_list.overlay_texts.iter().any(|t| t.text == label), "{label}");
    }
    for action in [UiAction::FocusAddBookmarkField(0), UiAction::FocusAddBookmarkField(1), UiAction::SubmitAddBookmarkModal] {
        let (x, y) = center(&find(&f, &action));
        assert_eq!(f.hit_test_main(x, y), Some(action));
    }
    let rc = f.content_rect;
    assert_eq!(f.hit_test_main(rc.x + 1.0, rc.y + 1.0), Some(UiAction::CancelAddBookmarkModal));

    let ui = UiState { new_folder_modal_open: true, new_folder_name: "Travail".into(), ..UiState::default() };
    let f = frame_data(&b, &ui, true, PageData::default());
    assert!(f.main_list.overlay_quads.iter().any(|q| q.fill.a < 1.0));
    assert!(f.main_list.overlay_texts.iter().any(|t| t.text == "Travail"));
    let (x, y) = center(&find(&f, &UiAction::SubmitNewFolderModal));
    assert_eq!(f.hit_test_main(x, y), Some(UiAction::SubmitNewFolderModal));
    let rc = f.content_rect;
    assert_eq!(f.hit_test_main(rc.x + 1.0, rc.y + 1.0), Some(UiAction::CancelNewFolderModal));
}

#[test]
fn bookmark_dates_use_the_french_gregorian_calendar() {
    use crate::bookmarks_page::french_date;
    for (timestamp, expected) in [(0, "—"), (1, "1 janv. 1970"), (951_782_400_000, "29 févr. 2000"),
        (4_107_542_400_000, "1 mars 2100"), (1_794_441_600_000, "12 nov. 2026")] {
        assert_eq!(french_date(timestamp), expected);
    }
    assert!(!french_date(u64::MAX).is_empty());
}

#[test]
fn bookmarks_manager_fits_the_responsive_grid() {
    let folders = [folder(3, "Rust", BOOKMARKS_BAR_FOLDER_ID), folder(4, "Async", 3)];
    let items = [bookmark(10, "Le livre", BOOKMARKS_BAR_FOLDER_ID), bookmark(11, "GitHub", 3), bookmark(12, "docs.rs", 4)];
    let scenarios = [
        (PageData::default(), UiState::default()),
        (PageData { bookmarks: &items, bookmark_folders: &folders, ..PageData::default() }, UiState::default()),
        (PageData { bookmarks: &items, bookmark_folders: &folders, ..PageData::default() }, UiState {
            bookmarks_selected_ids: vec![10], move_bookmarks_menu_open: true, ..UiState::default()
        }),
        (PageData::default(), UiState { add_bookmark_modal_open: true, ..UiState::default() }),
        (PageData::default(), UiState { new_folder_modal_open: true, ..UiState::default() }),
    ];
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        b.navigate_active(InternalPage::Bookmarks.url(), 1);
        for (data, original) in &scenarios {
            for width in [1.0, 120.0, 204.0, 240.0, 320.0, 480.0, 720.0] {
                for height in [1.0, 180.0, 240.0, 480.0] {
                    for scroll in [0.0, 41.0, 240.0, 10_000.0] {
                        let ui = UiState { page_scroll_y: scroll, ..original.clone() };
                        let f = build_frame(&RenderInput { width, height, data: *data, ..test_input(&b, &ui) });
                        let rc = f.content_rect;
                        for q in &f.main_list.overlay_quads {
                            assert!(q.x >= rc.x && q.x + q.width <= rc.x + rc.width + 0.01);
                            assert!(q.y >= rc.y && q.y + q.height <= rc.y + rc.height + 0.01);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn bookmark_star_zoom_and_autofill_button() {
    use imagine_core::PasswordMeta;
    let mut b = browser(LayoutMode::Horizontal);
    b.open_url_in_new_tab("https://example.com/", 1);
    let ui = UiState::default();
    let f = frame_data(&b, &ui, true, PageData::default());
    assert!(has(&f, &UiAction::OpenBookmarkPopover));
    assert!(!f.hit_boxes.iter().any(|h| matches!(h.action, UiAction::AutofillPassword(_))));
    assert!(!has(&f, &UiAction::ResetZoom));
    assert!(f.main_list.texts.iter().any(|t| t.text == "☆"));
    let pw = [PasswordMeta { id: 5, origin: "https://example.com".into(), username: "u".into(), updated_at_ms: 1 }];
    let f = frame_data(&b, &ui, true, PageData { active_bookmarked: true, matching_passwords: &pw, ..PageData::default() });
    assert!(f.main_list.texts.iter().any(|t| t.text == "★"));
    let fill = find(&f, &UiAction::AutofillPassword(5));
    let star = find(&f, &UiAction::OpenBookmarkPopover);
    assert!(fill.x + fill.width <= star.x);
    b.set_active_zoom(1.1);
    let f = frame_data(&b, &ui, true, PageData::default());
    assert!(has(&f, &UiAction::ResetZoom));
    assert!(f.main_list.texts.iter().any(|t| t.text == "110%"));
    // Pas d'étoile sur une page interne.
    let mut b2 = browser(LayoutMode::Horizontal);
    b2.navigate_active("imagine://history", 2);
    assert!(!has(&frame_data(&b2, &ui, true, PageData::default()), &UiAction::OpenBookmarkPopover));
}

#[test]
fn password_picker_lists_google_accounts_in_both_layouts() {
    use imagine_core::PasswordMeta;
    let accounts = [
        PasswordMeta { id: 5, origin: "https://accounts.google.com".into(), username: "pro@gmail.com".into(), updated_at_ms: 1 },
        PasswordMeta { id: 6, origin: "https://mail.google.com".into(), username: "perso@gmail.com".into(), updated_at_ms: 2 },
    ];
    let data = PageData {
        matching_passwords: &accounts,
        os_vault_name: "Trousseau macOS",
        ..PageData::default()
    };
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        b.navigate_active("https://accounts.google.com", 1);
        let mut ui = UiState::default();
        let f = frame_data(&b, &ui, false, data);
        let fill = find(&f, &UiAction::TogglePasswordPicker);
        assert!(f.main_list.texts.iter().any(|t| t.text == "Remplir (2)"));
        assert!(!has(&f, &UiAction::AutofillPassword(5)));

        ui.password_picker_open = true;
        let f = frame_data(&b, &ui, false, data);
        assert!(f.overlay_panel_rect.unwrap().y > fill.y + fill.height);
        for account in &accounts {
            assert_overlay_click(&f, &UiAction::AutofillPassword(account.id));
        }
        assert_overlay_click(&f, &UiAction::LookupOsKeychain);
        assert_overlay_click(&f, &UiAction::OpenInternalPage(InternalPage::Passwords));
        let texts = &f.overlay_list.unwrap().texts;
        for label in ["pro@gmail.com", "perso@gmail.com", "accounts.google.com", "mail.google.com",
            "Chercher dans Trousseau macOS", "Gérer les mots de passe…"]
        {
            assert!(texts.iter().any(|text| text.text == label), "{label}");
        }
        let f = frame_data(&b, &ui, true, data);
        for account in &accounts {
            let (x, y) = center(&find(&f, &UiAction::AutofillPassword(account.id)));
            assert_eq!(f.hit_test_main(x, y), Some(UiAction::AutofillPassword(account.id)));
        }
        assert_eq!(f.hit_test_main(1.0, 1.0), Some(UiAction::TogglePasswordPicker));
        ui.close_all_menus();
        assert!(frame_data(&b, &ui, false, data).overlay_list.is_none());
    }
}

#[test]
fn password_picker_scrolls_to_accounts_beyond_the_visible_rows() {
    let accounts: Vec<_> = (1..=30).map(|id| imagine_core::PasswordMeta {
        id,
        origin: "https://accounts.google.com".into(),
        username: format!("compte{id}@gmail.com"),
        updated_at_ms: 0,
    }).collect();
    let data = PageData { matching_passwords: &accounts, ..PageData::default() };
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active("https://accounts.google.com", 1);
    let mut ui = UiState { password_picker_open: true, ..UiState::default() };
    let f = frame_data(&b, &ui, false, data);
    assert_overlay_click(&f, &UiAction::AutofillPassword(1));
    assert!(!f.overlay_hit_boxes.iter().any(|hit| hit.action == UiAction::AutofillPassword(30)));
    ui.password_picker_scroll_y = f.password_picker_scroll.unwrap().1;
    let f = frame_data(&b, &ui, false, data);
    assert_overlay_click(&f, &UiAction::AutofillPassword(30));
    assert_overlay_click(&f, &UiAction::OpenInternalPage(InternalPage::Passwords));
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
        // Cliquer dans le champ reprend le focus clavier.
        let close = find(&f, &UiAction::FindPrev);
        let field_x = close.x - 40.0;
        let y = close.y + close.height / 2.0;
        assert_eq!(f.hit_test_main(field_x, y), Some(UiAction::OpenFindInPage));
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
fn find_bar_renders_the_match_count_before_the_controls() {
    let b = browser(LayoutMode::Horizontal);
    let pal = ThemePalette::for_theme(ResolvedTheme::Light);
    let mut ui = UiState { find_open: true, find_query: "page".into(), ..UiState::default() };
    for (results, label, color) in [((2, 14), "2 / 14", pal.text_secondary), ((0, 0), "0 / 0", pal.accent_bright)] {
        ui.find_results = Some(results);
        let f = frame_data(&b, &ui, false, PageData::default());
        let counter = f.main_list.texts.iter().find(|t| t.text == label).unwrap();
        let field = find(&f, &UiAction::OpenFindInPage);
        let prev = find(&f, &UiAction::FindPrev);
        assert_eq!(counter.color, color);
        assert_eq!(counter.align, TextAlign::Right);
        assert!(counter.x >= field.x + field.width && counter.x + counter.max_width <= prev.x);
    }

    ui.find_query.clear();
    let f = frame_data(&b, &ui, false, PageData::default());
    assert!(!f.main_list.texts.iter().any(|t| t.text == "0 / 0"));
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
        chrome_translucent_effective: true,
        platform: PlatformChrome::Windows,
        memory: mem(),
        reader_doc: None,
        width: 1280.0,
        height: 800.0,
        resize_inset: 0.0,
        inline_overlay: false,
        overlay_opaque: true,
        floating_separate_layer: false,
        native_glass_active: false,
        data: PageData::default(),
    });
    let (rect, panel) = (f.overlay_rect.unwrap(), f.overlay_panel_rect.unwrap());
    assert_eq!((rect.x, rect.y, rect.width, rect.height), (panel.x, panel.y, panel.width, panel.height));
}

#[test]
fn menu_has_platform_shortcuts_and_opens_away_from_its_button() {
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
            let ui = UiState { menu_open: true, ..UiState::default() };
            let render = |b: &BrowserState| build_frame(&RenderInput { platform, ..test_input(b, &ui) });
            let f = render(&b);
            let panel = f.overlay_panel_rect.unwrap();
            let dots = find(&f, &UiAction::ToggleMenu);
            assert_eq!(panel.width, 288.0);
            if layout == LayoutMode::Horizontal {
                assert!(panel.y >= dots.y + dots.height);
            } else {
                assert!(panel.y + panel.height <= dots.y);
            }
            let texts = &f.overlay_list.as_ref().unwrap().texts;
            assert!(texts.iter().any(|t| t.text == if platform == PlatformChrome::MacOs { "⌘T" } else { "Ctrl+T" }));
            assert!(texts.iter().any(|t| t.text == if platform == PlatformChrome::MacOs { "⇧⌘N" } else { "Ctrl+Maj+N" }));
            for action in [
                UiAction::NewTab, UiAction::NewWindow, UiAction::NewPrivateWindow, UiAction::PrintPage,
                UiAction::OpenFindInPage, UiAction::OpenCustomize, UiAction::QuitApp, UiAction::OpenInternalPage(InternalPage::Downloads),
                UiAction::ZoomOut, UiAction::ResetZoom, UiAction::ZoomIn, UiAction::ToggleWindowFullscreen,
            ] {
                assert_overlay_click(&f, &action);
            }
            for label in ["−", "+", "100 %", "⛶"] {
                assert!(texts.iter().any(|t| t.text == label), "{label}");
            }
            b.set_active_zoom(1.25);
            let f = render(&b);
            assert!(f.overlay_list.unwrap().texts.iter().any(|t| t.text == "125 %"));
            b.set_active_zoom(1.0);
        }
    }
}

#[test]
fn find_history_and_add_password_editing() {
    let mut ui = UiState::default();
    ui.open_find();
    ui.find_insert("héllo\n");
    ui.find_insert("é");
    ui.find_backspace();
    assert_eq!(ui.find_query, "héllo");
    ui.find_results = Some((2, 14));
    ui.open_find();
    assert_eq!(ui.find_results, Some((2, 14)));
    ui.close_find();
    assert!(!ui.find_open && ui.find_query.is_empty() && ui.find_results.is_none());
    ui.find_results = Some((2, 14));
    ui.open_find();
    assert_eq!(ui.find_results, None);
    ui.close_find();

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
fn google_export_toast_is_visible_below_the_native_webview() {
    let mut b = browser(LayoutMode::Horizontal);
    b.open_url_in_new_tab("https://passwords.google.com/options", 1);
    let message = "Exportez en CSV sur Google, puis cliquez sur Importer CSV";
    let ui = UiState { toast: Some(message.into()), dock_toast: true, ..UiState::default() };
    for (width, height) in [(240.0, 180.0), (1280.0, 800.0)] {
        let f = build_frame(&RenderInput { width, height, ..test_input(&b, &ui) });
        let toast = f.main_list.overlay_texts.iter().find(|t| t.text == message).unwrap();
        assert!(toast.y >= f.content_rect.y + f.content_rect.height);
        assert!(toast.y + toast.max_height <= height);
        assert_eq!(toast.single_line, width >= 450.0);
    }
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
    ui.find_results = Some((0, 0));
    ui.find_clear();
    assert!(ui.find_query.is_empty() && ui.find_results.is_none());
}

fn ctx_item(label: &str, action: UiAction, disabled: bool, sep: bool) -> crate::ContextMenuItem {
    crate::ContextMenuItem { label: label.into(), shortcut: Some("⌘X".into()), action, disabled, separator_before: sep }
}

fn ctx_menu(x: f32, y: f32) -> crate::ContextMenuState {
    crate::ContextMenuState {
        x,
        y,
        items: vec![
            ctx_item("Un", UiAction::NewTab, false, false),
            ctx_item("Deux", UiAction::Reload, true, false),
            ctx_item("Trois", UiAction::CopyText("x".into()), false, true),
        ],
    }
}

#[test]
fn context_menu_renders_and_triggers_only_enabled_items() {
    let b = browser(LayoutMode::Horizontal);
    let ui = UiState { context_menu: Some(ctx_menu(100.0, 100.0)), ..UiState::default() };
    // Inline : fond cliquable sans scrim sombre.
    let f = frame_data(&b, &ui, true, PageData::default());
    assert!(has(&f, &UiAction::CloseContextMenu) && has(&f, &UiAction::NewTab));
    assert!(has(&f, &UiAction::CopyText("x".into())));
    assert!(f.main_list.overlay_quads.iter().all(|q| q.width < 1280.0 || q.height < 800.0));
    // Fenêtre overlay : panneau = 12 + 3×30 + 1 séparateur de 7.
    let f = frame_data(&b, &ui, false, PageData::default());
    let panel = f.overlay_panel_rect.unwrap();
    assert_eq!((panel.x, panel.y, panel.width, panel.height), (100.0, 100.0, 248.0, 109.0));
    assert!(f.overlay_hit_boxes.iter().any(|h| h.action == UiAction::NewTab));
    assert!(f.overlay_hit_boxes.iter().all(|h| h.action != UiAction::Reload), "item désactivé non cliquable");
    assert!(f.overlay_hit_boxes.iter().any(|h| h.action == UiAction::NoOp));
    // Priorité sur l'omnibox.
    let mut ui2 = ui.clone();
    ui2.omnibox_open = true;
    let f = frame_data(&b, &ui2, false, PageData::default());
    assert_eq!(f.overlay_panel_rect.unwrap().width, 248.0);
}

#[test]
fn context_menu_is_clamped_inside_window() {
    let b = browser(LayoutMode::Horizontal);
    for (x, y) in [(1275.0, 795.0), (-50.0, -50.0), (1280.0, 0.0), (0.0, 800.0)] {
        let ui = UiState { context_menu: Some(ctx_menu(x, y)), ..UiState::default() };
        let f = frame_data(&b, &ui, false, PageData::default());
        let p = f.overlay_panel_rect.unwrap();
        assert!(p.x >= 8.0 && p.y >= 8.0, "{x},{y}");
        assert!(p.x + p.width <= 1280.0 - 8.0 + 0.01 && p.y + p.height <= 800.0 - 8.0 + 0.01, "{x},{y}");
    }
    let mut ui = UiState { omnibox_open: true, ..UiState::default() };
    ui.open_context_menu(ctx_menu(5.0, 5.0));
    assert!(!ui.omnibox_open && !ui.menu_open && ui.context_menu.is_some());
    ui.close_context_menu();
    assert!(ui.context_menu.is_none());
}

#[test]
fn import_page_renders_cards_and_report() {
    use imagine_core::{BrowserSource, DetectedBrowser, ImportReport};
    let det = [
        DetectedBrowser {
            source: BrowserSource::Chrome,
            profile_name: "Default".into(),
            has_history: true,
            has_bookmarks: true,
            history_path: None,
            bookmarks_path: None,
            note: None,
        },
        DetectedBrowser {
            source: BrowserSource::Safari,
            profile_name: String::new(),
            has_history: false,
            has_bookmarks: false,
            history_path: None,
            bookmarks_path: None,
            note: Some("Accès complet au disque requis".into()),
        },
    ];
    let rep = ImportReport {
        source_label: "Google Chrome".into(),
        history_imported: 12,
        bookmarks_imported: 3,
        passwords_imported: 0,
        cookies_imported: 0,
        warnings: vec!["Safari ignoré".into()],
    };
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active("imagine://import", 2);
    let ui = UiState::default();
    let data = PageData {
        detected_browsers: &det,
        last_import_report: Some(&rep),
        imported_cookies_count: 7,
        os_vault_name: "Trousseau macOS",
        ..PageData::default()
    };
    let f = frame_data(&b, &ui, true, data);
    assert_drawn(&f);
    for a in [
        UiAction::ImportBrowserProfile(0),
        UiAction::ImportBrowserProfile(1),
        UiAction::OpenGooglePasswordManager,
        UiAction::ImportPasswordsCsv,
        UiAction::ImportCookiesFile,
        UiAction::ImportBookmarksHtml,
        UiAction::ImportFromOsKeychain,
    ] {
        assert!(has(&f, &a), "{a:?}");
    }
    let texts: Vec<&str> = f.main_list.texts.iter().map(|t| t.text.as_str()).collect();
    assert!(texts.iter().any(|t| t.contains("Importer dans Imagine")));
    assert!(texts.iter().any(|t| t.contains("Import Google Chrome : 12 historiques, 3 favoris")));
    assert!(texts.iter().any(|t| t.contains("Historique · Favoris")));
    assert!(texts.iter().any(|t| t.contains("Accès complet")));
    assert!(texts.iter().any(|t| t.contains("7 cookies stockés chiffrés")));
    assert!(texts.iter().any(|t| t.contains("Trousseau macOS")));
    assert!(texts.contains(&"Google Password Manager"));
    // État vide.
    let f = frame_data(&b, &ui, true, PageData::default());
    assert!(f.main_list.texts.iter().any(|t| t.text.contains("Aucun profil de navigateur")));
    assert!(!f.hit_boxes.iter().any(|h| matches!(h.action, UiAction::ImportBrowserProfile(_))));

    let ui = UiState { page_scroll_y: 48.0, ..UiState::default() };
    let f = build_frame(&RenderInput { width: 240.0, height: 480.0, ..test_input(&b, &ui) });
    assert!(f.main_list.texts.iter().any(|t| t.text == "Google Password Manager"));
    let google = find(&f, &UiAction::OpenGooglePasswordManager);
    let csv = find(&f, &UiAction::ImportPasswordsCsv);
    assert!(google.x >= f.content_rect.x && google.x + google.width <= f.content_rect.width);
    assert!(google.y + google.height < csv.y);
}

#[test]
fn passwords_page_keychain_actions_and_key_button() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active("imagine://passwords", 2);
    let data = PageData { os_vault_name: "Trousseau macOS", ..PageData::default() };
    let f = frame_data(&b, &UiState::default(), true, data);
    for a in [UiAction::ImportPasswordsCsv, UiAction::ToggleOsKeychainSync, UiAction::ImportFromOsKeychain, UiAction::OpenAddPassword] {
        assert!(has(&f, &a), "{a:?}");
    }
    assert!(f.main_list.texts.iter().any(|t| t.text.contains("Sync Trousseau macOS : Activée")));
    b.settings.sync_os_keychain = false;
    let f = frame_data(&b, &UiState::default(), true, data);
    assert!(f.main_list.texts.iter().any(|t| t.text.contains("Désactivée")));
    // Bouton « Clé » dans la barre d'adresse.
    let mut b = browser(LayoutMode::Horizontal);
    b.open_url_in_new_tab("https://example.com/", 1);
    let f = frame_data(&b, &UiState::default(), true, PageData::default());
    let key = find(&f, &UiAction::LookupOsKeychain);
    assert_eq!((key.width, key.height), (34.0, 22.0));
    assert!(key.x + key.width <= find(&f, &UiAction::OpenBookmarkPopover).x);
    b.settings.sync_os_keychain = false;
    assert!(!has(&frame_data(&b, &UiState::default(), true, PageData::default()), &UiAction::LookupOsKeychain));
}

fn assert_overlay_click(frame: &FrameOutput, action: &UiAction) -> Rect {
    let hit = frame.overlay_hit_boxes.iter().find(|h| &h.action == action)
        .unwrap_or_else(|| panic!("action absente de l’overlay {action:?}"));
    let (x, y) = center(&hit.rect);
    assert_eq!(frame.hit_test_overlay(x, y).as_ref(), Some(action));
    let rect = frame.overlay_rect.unwrap();
    Rect { x: hit.rect.x + rect.x, y: hit.rect.y + rect.y, ..hit.rect }
}

fn bookmark(id: i64, title: &str, folder_id: i64) -> Bookmark {
    Bookmark {
        id,
        url: format!("https://bookmark-{id}.example/"),
        title: title.into(),
        folder: String::new(),
        folder_id,
        created_at_ms: 0,
        position: id,
    }
}

fn folder(id: i64, name: &str, parent_id: i64) -> BookmarkFolder {
    BookmarkFolder { id, parent_id: Some(parent_id), name: name.into(), created_at_ms: 0 }
}

#[test]
fn accent_palettes_are_distinct_and_color_the_new_tab() {
    use imagine_gpu::Color;
    for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
        let mut palettes = Vec::new();
        let mut swatches = Vec::new();
        for accent in AccentColor::ALL {
            let pal = ThemePalette::for_theme_and_accent(theme, accent);
            let swatch = ThemePalette::accent_swatch(theme, accent);
            for color in [pal.accent, pal.accent_bright, pal.accent_soft, pal.newtab_tint_bg, pal.danger, pal.on_accent, swatch] {
                assert!([color.r, color.g, color.b, color.a].into_iter().all(|c| (0.0..=1.0).contains(&c)));
            }
            assert_ne!(pal.accent, pal.on_accent);
            assert_ne!(pal.newtab_tint_bg, pal.content_bg);
            assert!(!palettes.iter().any(|p: &ThemePalette| p.accent == pal.accent || p.newtab_tint_bg == pal.newtab_tint_bg));
            assert!(!swatches.contains(&swatch));
            palettes.push(pal);
            swatches.push(swatch);
            let mut b = browser(LayoutMode::Horizontal);
            b.settings.accent = accent;
            b.settings.newtab_tinted_bg = true;
            b.settings.search_engine = SearchEngineId::DuckDuckGo;
            b.settings.show_newtab_shortcuts = false;
            let f = frame(&b, &UiState::default(), theme, PlatformChrome::MacOs, false, None);
            assert!(f.main_list.quads.iter().any(|q| q.fill == pal.newtab_tint_bg && q.width == f.content_rect.width));
            assert!(f.main_list.texts.iter().any(|t| t.text == "DuckDuckGo"));
            assert!(!has(&f, &UiAction::OpenAddShortcut));
        }
        assert_eq!(ThemePalette::for_theme(theme), palettes[0]);
    }
    assert_eq!(ThemePalette::for_theme_and_accent(ResolvedTheme::Dark, AccentColor::Graphite).on_accent,
        Color::from_hex(0x18181B));
}

#[test]
fn new_tab_centers_the_mascot_above_search() {
    let ui = UiState::default();
    for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
        let pal = ThemePalette::for_theme(theme);
        for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
            for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
                let b = browser(layout);
                for (width, height) in [(1280.0, 800.0), (380.0, 300.0), (240.0, 180.0)] {
                    let f = build_frame(&RenderInput { width, height, theme, platform, ..test_input(&b, &ui) });
                    let content = f.content_rect;
                    let bar = find(&f, &UiAction::OpenNewTabSearch);
                    assert!(bar.y >= content.y && bar.y + bar.height <= content.y + content.height);
                    assert!(!f.main_list.texts.iter().any(|t| t.text == "Im" && t.y >= content.y && t.x >= content.x));
                    let mut page_images = f.main_list.images.iter()
                        .filter(|image| contains(&content, image.x, image.y));
                    if height == 180.0 {
                        assert!(page_images.next().is_none());
                        continue;
                    }
                    let mascot = page_images.next().expect("Une mascotte doit être dessinée dans le Nouvel onglet");
                    assert!(page_images.next().is_none());
                    assert_eq!((mascot.id, mascot.opacity), (ImageId::Mascot, 1.0));
                    assert_eq!(mascot.w, mascot.h);
                    if height == 800.0 {
                        assert!((76.0..=84.0).contains(&mascot.w));
                    }
                    let logo = Rect { x: mascot.x, y: mascot.y, width: mascot.w, height: mascot.h };
                    assert!((center(&logo).0 - center(&content).0).abs() < 0.01);
                    assert!((center(&logo).0 - center(&bar).0).abs() < 0.01);
                    assert!(logo.y >= content.y && logo.width <= content.width);
                    assert!((22.0..=26.0).contains(&(bar.y - logo.y - logo.height)));
                    assert!(!f.main_list.quads.iter().any(|q| q.fill == pal.accent
                        && overlaps(logo, Rect { x: q.x, y: q.y, width: q.width, height: q.height })));
                }
            }
        }
    }
}

#[test]
fn newtab_omnibox_keeps_search_and_suggestions_under_the_mascot() {
    let pal = ThemePalette::for_theme(ResolvedTheme::Light);
    for layout in [LayoutMode::Compact, LayoutMode::Horizontal, LayoutMode::Vertical] {
        let b = browser(layout);
        let mut ui = UiState { compact_pill_anim: 1.0, ..UiState::default() };
        let render = |ui: &UiState, inline_overlay| {
            build_frame(&RenderInput { inline_overlay, ..test_input(&b, ui) })
        };
        let idle = render(&ui, true);
        let bar = find(&idle, &UiAction::OpenNewTabSearch);
        let (x, y) = center(&bar);
        assert_eq!(idle.hit_test_main(x, y), Some(UiAction::OpenNewTabSearch));
        let address = find(&idle, &UiAction::OpenOmnibox);

        ui.open_newtab_search();
        ui.omnibox_insert_str("éza");
        ui.omnibox_move_left();
        ui.omnibox_cursor_x_px = 15.0;
        ui.omnibox_suggestions = (0..8).map(|i| sugg(&format!("Suggestion {i}"), "")).collect();
        ui.omnibox_select_prev();
        let focused = render(&ui, true);
        let [(field, radius), (dropdown, 14.0)] = focused.overlay_panels.as_slice() else {
            panic!("Deux panneaux attendus pour {layout:?}");
        };
        assert_eq!((*field, *radius), (bar, bar.height / 2.0));
        assert_eq!((dropdown.x, dropdown.width), (bar.x, bar.width));
        assert_eq!(dropdown.y, bar.y + bar.height + crate::omnibox::COMPACT_DROPDOWN_GAP);
        assert_eq!(focused.hit_test_main(x, y), Some(UiAction::OpenNewTabSearch));
        let (x, y) = center(&address);
        assert_eq!(focused.hit_test_main(x, y), Some(UiAction::OpenOmnibox));
        assert!(focused.main_list.texts.iter().any(|text| contains(&address, text.x, text.y)));
        assert!(!focused.main_list.texts.iter().any(|text| contains(&bar, text.x, text.y)));
        assert_eq!(crate::layout::omnibox_input_font_size(&b, &ui), crate::omnibox::NEWTAB_SEARCH_FONT);
        let (x, y) = center(&find(&focused, &UiAction::SelectSuggestion(7)));
        assert_eq!(focused.hit_test_main(x, y), Some(UiAction::SelectSuggestion(7)));
        assert_eq!(focused.hit_test_main(20.0, 700.0), Some(UiAction::CloseOmnibox));
        assert!(focused.main_list.overlay_texts.iter().any(|text| {
            text.text == "éza" && text.x == bar.x + 38.0 && text.size == 14.0
        }));
        assert!(focused.main_list.overlay_quads.iter().any(|quad| {
            quad.x == bar.x + 38.0 + ui.omnibox_cursor_x_px && quad.width == 1.8 && quad.fill == pal.accent_bright
        }));
        assert!(focused.main_list.overlay_texts.iter().any(|text| text.text == "Google"));
        assert!(focused.main_list.overlay_texts.iter().any(|text| text.text == "Moteur par défaut : Google"));

        let separate = render(&ui, false);
        let origin = separate.overlay_rect.unwrap();
        for (window_rect, local_rect) in [(field, separate.overlay_panels[0].0), (dropdown, separate.overlay_panels[1].0)] {
            assert_eq!(local_rect, Rect { x: window_rect.x - origin.x, y: window_rect.y - origin.y, ..*window_rect });
        }

        ui.open_omnibox("");
        let expected_top_font = if layout == LayoutMode::Compact {
            crate::omnibox::COMPACT_INPUT_FONT
        } else {
            crate::omnibox::PANEL_INPUT_FONT
        };
        assert_eq!(crate::layout::omnibox_input_font_size(&b, &ui), expected_top_font);
        let top = render(&ui, true).overlay_panels[0].0;
        assert!(top.y < bar.y);
        if layout == LayoutMode::Compact {
            assert_eq!(address.y, 10.0);
            assert_eq!(top, address);
        }
    }
}

#[test]
fn chrome_translucency_preserves_the_content_and_foreground_palette() {
    let base = ThemePalette::for_theme(ResolvedTheme::Dark);
    let alpha = base.with_chrome_translucency(true, 84, PlatformChrome::MacOs);
    assert_eq!(alpha.chrome_bg.a, 0.84);
    assert!((alpha.toolbar_bg.a - 0.89).abs() < f32::EPSILON);
    assert_eq!(alpha.content_bg.a, 1.0);
    assert_eq!(alpha, ThemePalette { chrome_bg: alpha.chrome_bg, toolbar_bg: alpha.toolbar_bg, ..base });
    assert_eq!(
        base.with_chrome_translucency(false, 84, PlatformChrome::MacOs),
        base,
    );
    assert_eq!(
        base.with_chrome_translucency(true, 0, PlatformChrome::MacOs).chrome_bg.a,
        0.6,
    );
    assert_eq!(
        base.with_chrome_translucency(true, 255, PlatformChrome::MacOs).toolbar_bg.a,
        0.96,
    );

    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active("https://example.com", 1);
    let ui = UiState::default();
    let f = build_frame(&RenderInput { theme: ResolvedTheme::Dark, ..test_input(&b, &ui) });
    assert_eq!(f.main_list.clear_color.a, 0.0);
    assert!(f.main_list.quads.iter().any(|q| q.y == TAB_BAR_H && q.fill == alpha.toolbar_bg));
    assert!(f.main_list.quads.iter().any(|q| q.y == f.content_rect.y && q.fill == alpha.content_bg));
    let opaque = build_frame(&RenderInput {
        theme: ResolvedTheme::Dark,
        chrome_translucent_effective: false,
        ..test_input(&b, &ui)
    });
    assert_eq!(opaque.main_list.clear_color, base.chrome_bg);
    assert!(opaque.main_list.quads.iter().any(|q| q.y == 0.0 && q.fill == base.chrome_bg));
    assert!(opaque.main_list.quads.iter().any(|q| q.y == TAB_BAR_H && q.fill == base.toolbar_bg));
}

#[test]
fn windows_chrome_translucency_uses_the_configured_opacity_tiers() {
    for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
        let base = ThemePalette::for_theme(theme);
        for (opacity, chrome, toolbar) in [
            (92, 0.55, 0.85),
            (88, 0.55, 0.85),
            (87, 0.30, 0.70),
            (84, 0.30, 0.70),
            (78, 0.30, 0.70),
            (77, 0.00, 0.48),
            (74, 0.00, 0.48),
        ] {
            let palette = base.with_chrome_translucency(true, opacity, PlatformChrome::Windows);
            assert_eq!(palette.content_bg.a, 1.0);
            assert_eq!(
                palette,
                ThemePalette {
                    chrome_bg: base.chrome_bg.with_alpha(chrome),
                    toolbar_bg: base.toolbar_bg.with_alpha(toolbar),
                    ..base
                },
                "thème {theme:?}, opacité {opacity}",
            );
        }
        assert_eq!(
            base.with_chrome_translucency(false, 74, PlatformChrome::Windows),
            base,
        );
    }
}

#[test]
fn customize_is_docked_and_scrolls_to_all_appearance_controls() {
    use crate::customize::{customize_scroll_limit, CUSTOMIZE_PANEL_W};
    let horizontal_actions = BookmarksBarMode::ALL.map(UiAction::SetBookmarksBarMode)
        .into_iter().chain([
            UiAction::ToggleHomeButton, UiAction::ToggleDownloadsButton, UiAction::ToggleNewTabShortcuts,
        ]);
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        b.navigate_active("https://example.com", 1);
        let base = build_frame(&test_input(&b, &UiState::default())).content_rect;
        let mut ui = UiState { customize_open: true, ..UiState::default() };
        let f = build_frame(&test_input(&b, &ui));
        let panel = f.customize_panel_rect.unwrap();
        assert_eq!(panel.width, CUSTOMIZE_PANEL_W);
        assert_eq!((panel.x + panel.width, panel.y, panel.height), (base.x + base.width, base.y, base.height));
        assert_eq!(f.content_rect.width, base.width - CUSTOMIZE_PANEL_W);
        assert_eq!(f.content_rect.x + f.content_rect.width, panel.x);
        assert!(f.overlay_list.is_none());
        for action in AccentColor::ALL.map(UiAction::SetAccent).into_iter().chain([
            UiAction::CloseCustomize, UiAction::SetTheme(ThemeMode::System), UiAction::SetTheme(ThemeMode::Light),
            UiAction::SetTheme(ThemeMode::Dark), UiAction::SetLayout(LayoutMode::Compact),
            UiAction::SetLayout(LayoutMode::Horizontal), UiAction::SetLayout(LayoutMode::Vertical),
        ]) {
            let (x, y) = center(&find(&f, &action));
            assert_eq!(f.hit_test_main(x, y), Some(action));
        }
        ui.customize_scroll_y = customize_scroll_limit(panel);
        let f = build_frame(&test_input(&b, &ui));
        for action in horizontal_actions.clone() {
            assert_eq!(has(&f, &action), layout == LayoutMode::Horizontal, "{action:?}");
        }
        for action in [
            UiAction::ToggleChromeTranslucency, UiAction::SetChromeOpacity(92),
            UiAction::SetChromeOpacity(84), UiAction::SetChromeOpacity(74),
        ] {
            assert!(has(&f, &action), "{action:?}");
        }
        b.settings.chrome_translucent = false;
        let opaque = build_frame(&test_input(&b, &ui));
        assert!(has(&opaque, &UiAction::ToggleChromeTranslucency));
        assert!(!has(&opaque, &UiAction::SetChromeOpacity(84)));
        if layout == LayoutMode::Vertical {
            assert!(f.main_list.texts.iter().any(|t| t.text == "Disponible en disposition Classique"));
            assert!(f.main_list.texts.iter().any(|t| t.text.starts_with("Remplacés par les favoris")));
        }
        for action in [UiAction::ToggleNewTabTintedBg, UiAction::ResetAppearanceDefaults] {
            let hit = find(&f, &action);
            let (x, y) = center(&hit);
            assert!(contains(&panel, x, y));
            assert_eq!(f.hit_test_main(x, y), Some(action));
        }
        ui.content_fullscreen = true;
        let f = build_frame(&test_input(&b, &ui));
        assert!(f.customize_panel_rect.is_none());
        assert_eq!(f.content_rect.width, 1280.0);
    }
}

#[test]
fn home_and_downloads_fit_between_navigation_address_bar_and_menu() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active("https://example.com", 1);
    b.tabs[0].is_loading = false;
    b.settings.show_downloads_button = true;
    b.settings.show_home_button = true;
    let ui = UiState::default();
    let downloads = UiAction::OpenInternalPage(InternalPage::Downloads);
    for width in [439.0, 440.0, 479.0, 480.0, 720.0, 1280.0] {
        let f = build_frame(&RenderInput { width, ..test_input(&b, &ui) });
        let address = find(&f, &UiAction::OpenOmnibox);
        assert_eq!(has(&f, &UiAction::GoHome), width >= 440.0);
        assert_eq!(has(&f, &downloads), width >= 480.0);
        if width >= 440.0 {
            let reload = find(&f, &UiAction::Reload);
            let home = find(&f, &UiAction::GoHome);
            assert!(reload.x + reload.width <= home.x && home.x + home.width <= address.x);
        }
        if width >= 480.0 {
            let downloads = find(&f, &downloads);
            let dots = find(&f, &UiAction::ToggleMenu);
            assert!(address.x + address.width <= downloads.x && downloads.x + downloads.width <= dots.x);
        }
    }
    b.settings.layout = LayoutMode::Vertical;
    let f = build_frame(&test_input(&b, &ui));
    assert!(!has(&f, &UiAction::GoHome) && !has(&f, &downloads));
}

#[test]
fn bookmarks_and_devtools_menus_show_the_current_mode_and_f12() {
    let mut b = browser(LayoutMode::Horizontal);
    let mut ui = UiState {
        menu_open: true,
        active_submenu: Some(MainSubmenu::Bookmarks),
        ..UiState::default()
    };
    for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
        for (mode, mark) in [(BookmarksBarMode::NewTabOnly, "•"), (BookmarksBarMode::Always, "✓"),
            (BookmarksBarMode::Never, "")]
        {
            b.settings.bookmarks_bar_mode = mode;
            let f = build_frame(&RenderInput { platform, ..test_input(&b, &ui) });
            let row = assert_overlay_click(&f, &UiAction::ToggleBookmarksBar);
            let origin = f.overlay_rect.unwrap();
            let mode_label = format!("Barre de favoris : {}", mode.label());
            let overlay = f.overlay_list.unwrap();
            assert!(overlay.texts.iter().any(|text| text.text == mode_label));
            if !mark.is_empty() {
                assert!(overlay.texts.iter().any(|text| text.text == mark
                    && contains(&row, text.x + origin.x, text.y + origin.y)));
            }
        }
        ui.active_submenu = Some(MainSubmenu::MoreTools);
        let f = build_frame(&RenderInput { platform, ..test_input(&b, &ui) });
        assert_overlay_click(&f, &UiAction::OpenDevTools);
        assert!(f.overlay_list.unwrap().texts.iter().any(|text| text.text == "F12"));
        ui.active_submenu = Some(MainSubmenu::Bookmarks);
    }
}

#[test]
fn hover_opens_each_main_submenu_and_exposes_its_actions() {
    let folders = [folder(3, "Travail", BOOKMARKS_BAR_FOLDER_ID)];
    let data = PageData { bookmark_folders: &folders, ..PageData::default() };
    let cases = [
        (MainSubmenu::Bookmarks, vec![
            UiAction::OpenBookmarkPopover, UiAction::BookmarkAllTabs, UiAction::ToggleBookmarksBar,
            UiAction::OpenInternalPage(InternalPage::Bookmarks), UiAction::OpenBookmarkFolderInManager(3),
            UiAction::OpenBookmarkFolderInManager(OTHER_BOOKMARKS_FOLDER_ID),
        ]),
        (MainSubmenu::History, vec![
            UiAction::OpenInternalPage(InternalPage::History), UiAction::ReopenClosedTabAt(6),
            UiAction::ReopenClosedTabAt(2), UiAction::OpenSettingsSection(SettingsSection::Privacy),
        ]),
        (MainSubmenu::Passwords, vec![UiAction::OpenInternalPage(InternalPage::Passwords)]),
        (MainSubmenu::MoreTools, vec![
            UiAction::SavePage, UiAction::CreateShortcutFromActive, UiAction::ToggleReaderMode, UiAction::TakeScreenshot,
            UiAction::OpenDevTools, UiAction::ViewPageSource, UiAction::OpenInternalPage(InternalPage::Memory),
        ]),
        (MainSubmenu::Help, vec![
            UiAction::OpenHelpCenter, UiAction::ReportIssue, UiAction::OpenWhatsNew,
            UiAction::CheckForUpdates, UiAction::OpenSettingsSection(SettingsSection::About),
        ]),
    ];
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        b.closed_tabs = (0..7).map(|i| (format!("https://tab-{i}.example"), format!("Onglet {i}"))).collect();
        for (submenu, actions) in &cases {
            let mut ui = UiState { menu_open: true, ..UiState::default() };
            let base = frame_data(&b, &ui, false, data);
            let panel = base.overlay_panel_rect.unwrap();
            let row = assert_overlay_click(&base, &UiAction::HoverMainSubmenu(*submenu));
            ui.set_hovered_action(Some(UiAction::HoverMainSubmenu(*submenu)));
            let f = frame_data(&b, &ui, false, data);
            let parent_hit = assert_overlay_click(&f, &UiAction::HoverMainSubmenu(*submenu));
            assert!((parent_hit.x - row.x).abs() < 0.01 && (parent_hit.y - row.y).abs() < 0.01);
            for action in actions {
                let rc = assert_overlay_click(&f, action);
                if layout == LayoutMode::Horizontal {
                    assert!(rc.x + rc.width <= panel.x);
                } else {
                    assert!(rc.x >= panel.x + panel.width);
                }
            }
            ui.set_hovered_action(Some(UiAction::KeepSubmenuOpen));
            let f = frame_data(&b, &ui, false, data);
            assert_overlay_click(&f, &actions[0]);
            if *submenu == MainSubmenu::History {
                assert!(!f.overlay_hit_boxes.iter().any(|h| h.action == UiAction::ReopenClosedTabAt(1)));
                let list = &f.overlay_list.as_ref().unwrap().texts;
                assert!(list.iter().any(|t| t.text == "⇧⌘T"));
                assert!(list.iter().any(|t| t.text == "Onglets récemment fermés"));
            }
            ui.set_hovered_action(Some(UiAction::NewTab));
            assert!(ui.active_submenu.is_none());
        }
    }
}

#[test]
fn update_menu_prioritizes_installation_and_displays_progress() {
    let b = browser(LayoutMode::Horizontal);
    let ui = UiState { menu_open: true, update_status: available_update(), ..UiState::default() };
    let compact = build_frame(&RenderInput { width: 240.0, height: 180.0, ..test_input(&b, &ui) });
    assert_overlay_click(&compact, &UiAction::InstallUpdate);
    assert!(compact.overlay_list.unwrap().texts.iter().any(|t| t.text.starts_with("Mettre à jour")));

    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let b = browser(layout);
        let mut ui = UiState { menu_open: true, update_status: available_update(), ..UiState::default() };
        let f = build_frame(&test_input(&b, &ui));
        let install = assert_overlay_click(&f, &UiAction::InstallUpdate);
        assert!(install.y < assert_overlay_click(&f, &UiAction::NewTab).y);
        assert!(f.overlay_list.unwrap().texts.iter().any(|t| t.text == "Mettre à jour vers v2.0.0"));
        ui.set_hovered_action(Some(UiAction::HoverMainSubmenu(MainSubmenu::Help)));
        let f = build_frame(&test_input(&b, &ui));
        assert_eq!(f.overlay_hit_boxes.iter().filter(|h| h.action == UiAction::InstallUpdate).count(), 2);

        for (status, menu_text, pill_text) in [
            (
                UpdateStatus::Downloading { version: "2.0.0".into(), progress_pct: Some(42) },
                "Téléchargement v2.0.0… 42 %",
                "MàJ 42 %",
            ),
            (
                UpdateStatus::Downloading { version: "2.0.0".into(), progress_pct: None },
                "Téléchargement v2.0.0…",
                "MàJ…",
            ),
            (
                UpdateStatus::Installing { version: "2.0.0".into() },
                "Installation de v2.0.0…",
                "Installation…",
            ),
        ] {
            ui.update_status = status;
            let f = build_frame(&test_input(&b, &ui));
            assert!(!has(&f, &UiAction::InstallUpdate));
            assert!(!f.overlay_hit_boxes.iter().any(|h| h.action == UiAction::InstallUpdate));
            assert!(f.main_list.texts.iter().any(|t| t.text == pill_text));
            assert!(f.overlay_list.unwrap().texts.iter().any(|t| t.text == menu_text));
        }
        ui.update_status = UpdateStatus::UpToDate;
        let f = build_frame(&test_input(&b, &ui));
        assert_overlay_click(&f, &UiAction::CheckForUpdates);
    }
}

fn assert_submenu_bridge(frame: &FrameOutput, parent: Rect, side: Rect, anchor: UiAction) {
    let row = frame.overlay_hit_boxes.iter().find(|hit| hit.action == anchor).unwrap().rect;
    let (left, right) = if side.x > parent.x {
        (parent.x + parent.width, side.x)
    } else {
        (side.x + side.width, parent.x)
    };
    assert_eq!(right - left, 6.0);
    let x = (left + right) / 2.0;
    for y in [
        row.y.min(side.y) + 0.5,
        row.y + row.height / 2.0,
        (row.y + row.height).max(side.y + side.height) - 0.5,
    ] {
        assert_eq!(frame.hit_test_overlay(x, y), Some(UiAction::KeepSubmenuOpen));
    }
}

#[test]
fn transparent_main_menu_bounds_are_invariant_across_submenus() {
    let folders: Vec<_> = (3..48)
        .map(|id| folder(id, "Dossier de favoris", BOOKMARKS_BAR_FOLDER_ID))
        .collect();
    let data = PageData { bookmark_folders: &folders, ..PageData::default() };
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let b = browser(layout);
        for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
            for (width, height) in [(1280.0, 800.0), (680.0, 380.0)] {
                let mut ui = UiState { menu_open: true, ..UiState::default() };
                let render = |ui: &UiState| build_frame(&RenderInput {
                    platform, width, height, data, overlay_opaque: false,
                    ..test_input(&b, ui)
                });
                let base = render(&ui);
                let bounds = base.overlay_rect.unwrap();
                assert!(bounds.x >= 0.0 && bounds.x + bounds.width <= width);
                assert!(bounds.y >= 0.0 && bounds.y + bounds.height <= height);
                for submenu in [
                    MainSubmenu::Bookmarks, MainSubmenu::History, MainSubmenu::Passwords,
                    MainSubmenu::MoreTools, MainSubmenu::Help,
                ] {
                    ui.active_submenu = Some(submenu);
                    let f = render(&ui);
                    assert_eq!(f.overlay_rect, base.overlay_rect, "{layout:?} {platform:?} {submenu:?}");
                    let [(main, _), (side, _)] = f.overlay_panels.as_slice() else {
                        panic!("Deux panneaux attendus pour {submenu:?}");
                    };
                    assert_eq!(base.overlay_panels.as_slice(), &[(*main, 12.0)]);
                    assert!(side.x >= 0.0 && side.x + side.width <= bounds.width);
                    assert!(side.y >= 0.0 && side.y + side.height <= bounds.height);
                    assert_eq!(base.hit_test_overlay(center(side).0, center(side).1), None);
                    assert_submenu_bridge(&f, *main, *side, UiAction::HoverMainSubmenu(submenu));
                }
            }
        }
    }
}

#[test]
fn transparent_bookmark_dropdown_bounds_are_invariant_through_nested_folders() {
    let b = browser(LayoutMode::Horizontal);
    let folders = [folder(4, "Async", 3), folder(5, "Tokio", 4)];
    let bookmarks: Vec<_> = (6..35).map(|id| bookmark(id, "Documentation", 5)).collect();
    let data = PageData { bookmarks: &bookmarks, bookmark_folders: &folders, ..PageData::default() };
    for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
        for anchor_x in [32.0, 998.0] {
            let mut ui = UiState { open_bookmark_folder: Some((3, anchor_x)), ..UiState::default() };
            let render = |ui: &UiState| build_frame(&RenderInput { platform, data, ..test_input(&b, ui) });
            let base = render(&ui);
            let bounds = base.overlay_rect.unwrap();
            for (index, id) in [4, 5].into_iter().enumerate() {
                let anchor = UiAction::HoverBookmarkSubfolder(id);
                ui.set_hovered_action(Some(anchor.clone()));
                let f = render(&ui);
                assert_eq!(f.overlay_rect, base.overlay_rect, "{platform:?} {anchor_x} {id}");
                assert_eq!(f.overlay_panels.len(), index + 2);
                let parent = f.overlay_panels[index].0;
                let side = f.overlay_panels[index + 1].0;
                assert!(side.x >= 0.0 && side.x + side.width <= bounds.width);
                assert!(side.y >= 0.0 && side.y + side.height <= bounds.height);
                assert_eq!(base.hit_test_overlay(center(&side).0, center(&side).1), None);
                assert_submenu_bridge(&f, parent, side, anchor);
            }
        }
    }
}

#[test]
fn bookmark_folders_open_nested_menus_and_expand_in_the_sidebar() {
    let folders = [
        folder(3, "Rust", BOOKMARKS_BAR_FOLDER_ID),
        folder(4, "Async", 3),
        folder(5, "Tokio", 4),
        folder(6, "Divers", OTHER_BOOKMARKS_FOLDER_ID),
    ];
    let bookmarks = [
        bookmark(1, "GitHub", BOOKMARKS_BAR_FOLDER_ID), bookmark(2, "Le livre", 3),
        bookmark(3, "Tutoriel", 4), bookmark(4, "Recettes", 5),
    ];
    let data = PageData { bookmarks: &bookmarks, bookmark_folders: &folders, ..PageData::default() };
    let mut b = browser(LayoutMode::Horizontal);
    let mut ui = UiState::default();
    let f = frame_data(&b, &ui, false, data);
    let open = |folder_id| f.hit_boxes.iter().find_map(|h| match h.action {
        UiAction::OpenBookmarkBarFolder { folder_id: id, anchor_x } if id == folder_id => Some((id, anchor_x)),
        _ => None,
    }).unwrap();
    ui.open_bookmark_folder = Some(open(3));
    assert_eq!(open(OTHER_BOOKMARKS_FOLDER_ID).0, OTHER_BOOKMARKS_FOLDER_ID);
    assert!(has(&f, &crate::menu::bookmark_action(&bookmarks[0])));
    let f = frame_data(&b, &ui, false, data);
    for action in [crate::menu::bookmark_action(&bookmarks[1]), UiAction::HoverBookmarkSubfolder(4),
        UiAction::OpenFolderInTabs(3), UiAction::OpenFolderInNewWindow(3)] {
        assert_overlay_click(&f, &action);
    }
    assert!(f.overlay_list.as_ref().unwrap().texts.iter().any(|t| t.text == "Ouvrir les 1 favoris"));
    ui.set_hovered_action(Some(UiAction::HoverBookmarkSubfolder(4)));
    let f = frame_data(&b, &ui, false, data);
    assert_overlay_click(&f, &crate::menu::bookmark_action(&bookmarks[2]));
    assert_overlay_click(&f, &UiAction::HoverBookmarkSubfolder(5));
    ui.set_hovered_action(Some(UiAction::HoverBookmarkSubfolder(5)));
    let f = frame_data(&b, &ui, false, data);
    assert_overlay_click(&f, &crate::menu::bookmark_action(&bookmarks[3]));

    ui.close_all_menus();
    b.settings.layout = LayoutMode::Vertical;
    let f = frame_data(&b, &ui, false, data);
    assert!(f.main_list.texts.iter().any(|t| t.text == "Dossiers"));
    assert!(has(&f, &UiAction::ToggleSidebarFolder(3)));
    assert!(!has(&f, &UiAction::ToggleSidebarFolder(4)));
    ui.expanded_sidebar_folders = vec![3, 4, 5];
    let f = frame_data(&b, &ui, false, data);
    let root = find(&f, &UiAction::ToggleSidebarFolder(3));
    let child = find(&f, &UiAction::ToggleSidebarFolder(4));
    let nested = find(&f, &crate::menu::bookmark_action(&bookmarks[3]));
    let tab = find(&f, &UiAction::ActivateTab(TabId(1)));
    assert!(root.y < child.y && child.y < nested.y && nested.y < tab.y);
    assert!(f.main_list.texts.iter().any(|t| t.text == "▾"));
}

#[test]
fn opaque_menu_tracks_each_panel_in_overlay_coordinates() {
    let b = browser(LayoutMode::Horizontal);
    let mut ui = UiState { menu_open: true, active_submenu: Some(MainSubmenu::History), ..UiState::default() };
    let f = build_frame(&RenderInput { overlay_opaque: true, inline_overlay: false, ..test_input(&b, &ui) });
    let overlay = f.overlay_rect.unwrap();
    let [(main, 12.0), (side, 12.0)] = f.overlay_panels.as_slice() else {
        panic!("Deux panneaux attendus, reçu {:?}", f.overlay_panels);
    };
    assert_eq!(side.x, 0.0);
    assert_eq!(side.x + side.width, main.x);
    assert_eq!(main.y, 0.0);
    assert!(side.y > main.y && side.height < main.height);
    assert_eq!(main.x + main.width, overlay.width);
    assert_eq!(main.height, overlay.height);
    assert_overlay_click(&f, &UiAction::OpenInternalPage(InternalPage::History));

    ui.active_submenu = None;
    let f = build_frame(&RenderInput { inline_overlay: false, ..test_input(&b, &ui) });
    let origin = f.overlay_rect.unwrap();
    let panel = f.overlay_panel_rect.unwrap();
    assert_eq!(f.overlay_panels[0], (Rect { x: panel.x - origin.x, y: panel.y - origin.y, ..panel }, 12.0));
}

#[test]
fn bookmark_dropdown_keeps_row_size_scrolls_to_the_footer_and_exposes_delete() {
    let b = browser(LayoutMode::Horizontal);
    let bookmarks: Vec<_> = (1..=24).map(|id| bookmark(id, "Documentation", OTHER_BOOKMARKS_FOLDER_ID)).collect();
    let data = PageData { bookmarks: &bookmarks, ..PageData::default() };
    let open = |i: usize| crate::menu::bookmark_action(&bookmarks[i]);
    let mut ui = UiState {
        open_bookmark_folder: Some((OTHER_BOOKMARKS_FOLDER_ID, 980.0)),
        hovered_action: Some(open(0)),
        ..UiState::default()
    };
    let f = frame_data(&b, &ui, false, data);
    let a = assert_overlay_click(&f, &open(0));
    let b_row = assert_overlay_click(&f, &open(1));
    assert_eq!(a.height, 38.0);
    assert_eq!(b_row.y - a.y, 42.0);
    let remove = assert_overlay_click(&f, &UiAction::DeleteBookmark(1));
    assert_eq!((remove.width, remove.height), (22.0, 22.0));
    let overlay_list = f.overlay_list.as_ref().unwrap();
    assert!(overlay_list.texts.iter().any(|text| text.text == "×"));
    assert!(overlay_list.quads.iter().any(|quad| quad.width == 20.0 && quad.height == 20.0));
    assert!(!f.overlay_hit_boxes.iter().any(|hit| hit.action == open(23)));

    ui.bookmark_dropdown_scroll_y = f.bookmark_dropdown_panels[0].scroll_limit;
    ui.hovered_action = None;
    let f = frame_data(&b, &ui, false, data);
    assert!(!f.overlay_hit_boxes.iter().any(|hit| hit.action == open(0)));
    assert_overlay_click(&f, &open(23));
    assert_overlay_click(&f, &UiAction::OpenFolderInTabs(OTHER_BOOKMARKS_FOLDER_ID));
    let footer = assert_overlay_click(&f, &UiAction::OpenFolderInNewWindow(OTHER_BOOKMARKS_FOLDER_ID));
    let panel = f.bookmark_dropdown_panels[0].rect;
    assert!(footer.y + footer.height < panel.y + panel.height);
    ui.close_all_menus();
    assert_eq!(ui.bookmark_dropdown_scroll_y, 0.0);
}

#[test]
fn bookmark_drag_keeps_rest_geometry_and_draws_the_card_above_both_surfaces() {
    use crate::{BookmarkDragPreview, BookmarkDragSurface};

    let mut b = browser(LayoutMode::Horizontal);
    b.settings.bookmarks_bar_mode = BookmarksBarMode::Always;
    b.navigate_active(InternalPage::Bookmarks.url(), 1);
    let bookmarks = [bookmark(1, "A", BOOKMARKS_BAR_FOLDER_ID), bookmark(2, "B", BOOKMARKS_BAR_FOLDER_ID)];
    let data = PageData { bookmarks: &bookmarks, ..PageData::default() };
    let base = frame_data(&b, &UiState::default(), true, data);
    for surface in [BookmarkDragSurface::Bar, BookmarkDragSurface::Manager] {
        let rows = |f: &FrameOutput| match surface {
            BookmarkDragSurface::Bar => f.bookmark_bar_rects.clone(),
            BookmarkDragSurface::Manager => f.manager_bookmark_rects.clone(),
        };
        let rest = rows(&base);
        let source = rest[0].1;
        let (dx, dy) = if surface == BookmarkDragSurface::Bar { (-10.0, 0.0) } else { (0.0, -10.0) };
        let ui = UiState {
            bookmark_drag: Some(BookmarkDragPreview {
                bookmark_id: 1, label: "A".into(), monogram: "A".into(), surface,
                cursor: (500.0, 300.0), grab_offset: (4.0, 4.0),
                size: (source.width, source.height), target_index: Some(1), target_folder_drop: None,
            }),
            bookmark_anim_surface: Some(surface),
            bookmark_anim_offsets: [(2, (dx, dy))].into(),
            ..UiState::default()
        };
        let f = frame_data(&b, &ui, true, data);
        assert_eq!(rows(&f), rest);
        let bookmark_hit = |id, rect: Rect| f.hit_boxes.iter().any(|hit| {
            matches!(hit.action, UiAction::OpenBookmark { id: found, .. } if found == id)
                && hit.rect.x == rect.x && hit.rect.y == rect.y
        });
        assert!(!bookmark_hit(1, rest[0].1));
        let other = rest[1].1;
        assert!(bookmark_hit(2, Rect { x: other.x + dx, y: other.y + dy, ..other }));
        assert!(f.main_list.overlay_quads.iter().any(|quad| quad.x == 496.0 && quad.y == 296.0));
    }
}

fn popover_state() -> BookmarkPopoverState {
    BookmarkPopoverState {
        bookmark_id: 1, title: "Documentation Rust".into(), folder_id: BOOKMARKS_BAR_FOLDER_ID,
        is_new: true, folder_menu_open: false,
    }
}

#[test]
fn bookmark_popover_is_anchored_and_owns_its_editing_actions() {
    let mut b = browser(LayoutMode::Horizontal);
    b.navigate_active("https://example.com", 1);
    b.settings.accent = AccentColor::Purple;
    let folders = [folder(3, "Travail", BOOKMARKS_BAR_FOLDER_ID)];
    let data = PageData { bookmark_folders: &folders, active_bookmarked: true, ..PageData::default() };
    let mut ui = UiState {
        bookmark_popover: Some(popover_state()), menu_open: true, open_bookmark_folder: Some((3, 8.0)),
        ..UiState::default()
    };
    let f = frame_data(&b, &ui, false, data);
    let star = find(&f, &UiAction::OpenBookmarkPopover);
    let panel = f.overlay_panel_rect.unwrap();
    assert!(panel.y >= star.y + star.height && panel.x < star.x);
    assert!(f.main_list.texts.iter().any(|t| t.text == "★"
        && t.color == ThemePalette::for_theme_and_accent(ResolvedTheme::Light, AccentColor::Purple).accent));
    assert!(f.overlay_list.as_ref().unwrap().texts.iter().any(|t| t.text == "Favori ajouté"));
    for action in [UiAction::RemovePopoverBookmark, UiAction::TogglePopoverFolderMenu,
        UiAction::OpenInternalPage(InternalPage::Bookmarks), UiAction::CloseBookmarkPopover] {
        assert_overlay_click(&f, &action);
    }
    assert!(!f.overlay_hit_boxes.iter().any(|h| matches!(h.action, UiAction::NewTab | UiAction::OpenFolderInTabs(_))));
    let popover = ui.bookmark_popover.as_mut().unwrap();
    popover.clear();
    popover.insert("Été\n🙂");
    popover.backspace();
    assert_eq!(popover.title, "Été");
    popover.folder_menu_open = true;
    let f = frame_data(&b, &ui, false, data);
    assert_overlay_click(&f, &UiAction::SetPopoverBookmarkFolder(3));
    assert!(f.overlay_list.as_ref().unwrap().texts.iter().any(|t| t.text == "Été"));

    let f = frame_data(&b, &ui, true, data);
    assert_eq!(f.hit_test_main(2.0, 700.0), Some(UiAction::CloseBookmarkPopover));
    ui.omnibox_open = true;
    let f = frame_data(&b, &ui, true, data);
    assert_eq!(f.hit_test_main(2.0, 700.0), Some(UiAction::CloseOmnibox));
    ui.context_menu = Some(ctx_menu(20.0, 30.0));
    let f = frame_data(&b, &ui, true, data);
    assert_eq!(f.hit_test_main(2.0, 700.0), Some(UiAction::CloseContextMenu));
    ui.close_all_menus();
    assert!(ui.bookmark_popover.is_none() && ui.context_menu.is_none() && ui.open_bookmark_folder.is_none());
    assert!(!ui.menu_open && ui.active_submenu.is_none() && ui.open_bookmark_subfolder.is_none());
}

#[test]
fn customize_and_new_menus_fit_the_responsive_grid() {
    let folders = [folder(3, "Rust", BOOKMARKS_BAR_FOLDER_ID), folder(4, "Async", 3)];
    let bookmarks = [bookmark(1, "GitHub", BOOKMARKS_BAR_FOLDER_ID), bookmark(2, "Tutoriel", 4)];
    let data = PageData { bookmarks: &bookmarks, bookmark_folders: &folders, ..PageData::default() };
    let base = UiState { customize_open: true, expanded_sidebar_folders: vec![3, 4], ..UiState::default() };
    let menu = UiState { menu_open: true, active_submenu: Some(MainSubmenu::Bookmarks), ..base.clone() };
    let folder = UiState { open_bookmark_folder: Some((3, 8.0)), open_bookmark_subfolder: Some(4), ..menu.clone() };
    let popover = UiState {
        bookmark_popover: Some(BookmarkPopoverState { folder_menu_open: true, ..popover_state() }),
        ..folder.clone()
    };
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        b.settings.show_home_button = true;
        b.settings.show_downloads_button = true;
        for width in [1.0, 120.0, 204.0, 240.0, 320.0, 480.0, 720.0] {
            for height in [1.0, 180.0, 240.0, 480.0] {
                for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
                    for ui in [&base, &menu, &folder, &popover] {
                        for inline_overlay in [true, false] {
                            let f = build_frame(&RenderInput { width, height, platform, inline_overlay, data, ..test_input(&b, ui) });
                            assert!(f.content_rect.width >= 0.0 && f.content_rect.height >= 0.0);
                            for rect in [f.overlay_rect, f.customize_panel_rect].into_iter().flatten() {
                                assert!(rect.width > 0.0 && rect.height > 0.0);
                                assert!(rect.x >= 0.0 && rect.x + rect.width <= width + 0.01);
                                assert!(rect.y >= 0.0 && rect.y + rect.height <= height + 0.01);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn onboarding_steps_fill_the_window_without_web_content() {
    use crate::{OnboardingImportSource, OnboardingState, OnboardingStep};
    use OnboardingStep::*;
    use UiAction::*;

    for (step, mascot_sizes, mut actions) in [
        (Welcome, vec![104.0], vec![OnboardingNext]),
        (Import, vec![22.0], vec![
            OnboardingBack, OnboardingSkip, OnboardingRunImport, OnboardingToggleImportBookmarks,
            OnboardingToggleImportHistory, OnboardingToggleImportPasswords,
        ]),
        (Personalization, vec![22.0, 40.0], vec![
            OnboardingBack, OnboardingNext, SetTheme(ThemeMode::System), SetTheme(ThemeMode::Light),
            SetTheme(ThemeMode::Dark), SetLayout(LayoutMode::Compact), SetLayout(LayoutMode::Horizontal), SetLayout(LayoutMode::Vertical),
        ]),
        (SearchEngine, vec![22.0], vec![OnboardingBack, OnboardingNext]),
        (FinalSettings, vec![22.0], vec![
            OnboardingBack, OnboardingNext, RequestDefaultBrowser, ToggleRestoreTabs,
            ToggleLaunchAtLogin, ToggleAdblock,
        ]),
        (Ready, vec![96.0], vec![OnboardingFinish]),
    ] {
        match step {
            Import => actions.extend(OnboardingImportSource::ALL.map(OnboardingSelectImportSource)),
            Personalization => actions.extend(AccentColor::ALL.map(SetAccent)),
            SearchEngine => actions.extend(SearchEngineId::ALL.map(SetSearchEngine)),
            _ => {}
        }
        let ui = UiState {
            onboarding: Some(OnboardingState { step, ..OnboardingState::default() }),
            content_fullscreen: true,
            ..UiState::default()
        };
        for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
            let mut b = browser(layout);
            b.navigate_active("https://example.org/", 1);
            for (width, height) in [(1280.0, 800.0), (1024.0, 700.0)] {
                for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
                    for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
                        let f = build_frame(&RenderInput { width, height, theme, platform, ..test_input(&b, &ui) });
                        assert_eq!(f.content_rect, Rect::default(), "{step:?}");
                        assert_eq!(f.main_list.clear_color.a, 1.0);
                        assert!(f.overlay_list.is_none() && f.tab_rects.is_empty());
                        let images = &f.main_list.images;
                        assert_eq!(images.len(), mascot_sizes.len(), "{step:?}");
                        for (image, size) in images.iter().zip(&mascot_sizes) {
                            assert_eq!((image.id, image.w, image.h), (ImageId::Mascot, *size, *size));
                            assert!(image.x >= 0.0 && image.x + image.w <= width);
                            assert!(image.y >= 0.0 && image.y + image.h <= height);
                        }
                        for text in &f.main_list.texts {
                            assert!(text.x >= 0.0 && text.x + text.max_width <= width + 0.01, "{step:?}: {}", text.text);
                            assert!(text.y >= 0.0 && text.y + text.max_height <= height + 0.01, "{step:?}: {}", text.text);
                        }
                        for action in &actions {
                            let rect = find(&f, action);
                            let (x, y) = center(&rect);
                            assert!(rect.x >= 0.0 && rect.x + rect.width <= width + 0.01);
                            assert!(rect.y >= 0.0 && rect.y + rect.height <= height + 0.01);
                            assert_eq!(f.hit_test_main(x, y).as_ref(), Some(action), "{step:?}");
                        }
                        assert_eq!(f.hit_test_main(width / 2.0, 10.0), Some(StartWindowDrag));
                        if platform == PlatformChrome::MacOs {
                            assert_eq!(f.hit_test_main(20.0, 10.0), None);
                        } else {
                            assert_eq!(f.hit_test_main(width - 20.0, 10.0), Some(WindowClose));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn onboarding_import_respects_platform_and_disables_history_for_html() {
    use crate::{OnboardingImportSource, OnboardingState, OnboardingStep};
    use imagine_core::{BrowserSource, DetectedBrowser};
    let b = browser(LayoutMode::Horizontal);
    let ui = UiState {
        onboarding: Some(OnboardingState {
            step: OnboardingStep::Import,
            selected_source: OnboardingImportSource::BookmarksHtml,
            import_status: Some("Import annulé.".into()),
            ..OnboardingState::default()
        }),
        ..UiState::default()
    };
    let detected = [DetectedBrowser {
        source: BrowserSource::Firefox,
        profile_name: "Default".into(),
        has_history: true,
        has_bookmarks: true,
        history_path: None,
        bookmarks_path: None,
        note: None,
    }];
    for (platform, browser) in [(PlatformChrome::MacOs, "Safari"), (PlatformChrome::Windows, "Microsoft Edge")] {
        let f = build_frame(&RenderInput {
            platform,
            data: PageData { detected_browsers: &detected, ..PageData::default() },
            ..test_input(&b, &ui)
        });
        assert!(!has(&f, &UiAction::OnboardingToggleImportHistory));
        for label in [browser, "Firefox", "Détecté sur cet ordinateur", "Format HTML exporté", "Import annulé."] {
            assert!(f.main_list.texts.iter().any(|t| t.text == label), "{label}");
        }
    }
}

#[test]
fn onboarding_preview_and_summary_follow_current_settings() {
    use crate::{OnboardingState, OnboardingStep};
    let mut b = browser(LayoutMode::Horizontal);
    let mut ui = UiState {
        onboarding: Some(OnboardingState { step: OnboardingStep::Personalization, ..OnboardingState::default() }),
        ..UiState::default()
    };
    let horizontal = build_frame(&test_input(&b, &ui));
    b.settings.layout = LayoutMode::Vertical;
    b.settings.theme = ThemeMode::Dark;
    b.settings.accent = AccentColor::Purple;
    b.settings.search_engine = SearchEngineId::Ecosia;
    b.settings.adblock_enabled = false;
    let frame = |ui: &UiState| frame(&b, ui, ResolvedTheme::Dark, PlatformChrome::Windows, true, None);
    let vertical = frame(&ui);
    assert_ne!(horizontal.main_list.images[1].x, vertical.main_list.images[1].x);
    assert_ne!(horizontal.main_list.clear_color, vertical.main_list.clear_color);
    let accent = ThemePalette::for_theme_and_accent(ResolvedTheme::Dark, AccentColor::Purple).accent;
    assert!(vertical.main_list.quads.iter().any(|q| q.width == 25.0 && q.height == 25.0 && q.fill == accent));

    let state = ui.onboarding.as_mut().unwrap();
    state.step = OnboardingStep::Ready;
    state.import_summary = Some("Google Chrome · 42 favoris, 120 entrées".into());
    let ready = frame(&ui);
    for label in ["Sombre", "Violet", "Barre latérale verticale", "Ecosia", "Désactivée",
                  "Google Chrome · 42 favoris, 120 entrées",
                  "Astuce : Ctrl+L place le curseur dans la barre d'adresse."] {
        assert!(ready.main_list.texts.iter().any(|t| t.text == label), "{label}");
    }
}

// ───────────────────────────── Redesign Compact / Flottant ─────────────────────────────

#[test]
fn compact_content_rect_geometry_and_reveal_invariance() {
    let mut b = browser(LayoutMode::Compact);
    let mut ui = UiState::default();

    // 1. Nouvel onglet : plein écran (0 px réservés).
    let f = build_frame(&test_input(&b, &ui));
    assert!(f.compact_active);
    assert!(!f.compact_tabs_visible);
    assert_eq!((f.content_rect.y, f.content_rect.height), (0.0, 800.0));

    // 2. Page web en haut de page : plein écran dès y = 0 (barre flottante par-dessus le site, zéro bande grise).
    b.navigate_active("https://carnet.exemple.fr/interface-sobre", 1);
    let f = build_frame(&test_input(&b, &ui));
    assert_eq!((f.content_rect.y, f.content_rect.height), (0.0, 800.0));

    // Mode Lecteur : plein écran dès y = 0 également.
    b.switch_active_engine(EngineKind::Reader);
    let f_reader = build_frame(&test_input(&b, &ui));
    assert_eq!((f_reader.content_rect.y, f_reader.content_rect.height), (0.0, 800.0));
    b.switch_active_engine(EngineKind::WebView);

    // 3. Page web en lecture : plein écran 800/800 px (zéro saut de géométrie au scroll).
    ui.compact_reading = true;
    let f = build_frame(&test_input(&b, &ui));
    assert_eq!((f.content_rect.y, f.content_rect.height), (0.0, 800.0));

    // 4. Lecture + pastille ré-étendue au survol : la page conserve toute sa hauteur.
    ui.compact_pill_expanded = true;
    let f = build_frame(&test_input(&b, &ui));
    assert_eq!((f.content_rect.y, f.content_rect.height), (0.0, 800.0));

    // 5. Révélation temporaire au survol : NE décale jamais content_rect.
    ui.compact_pill_expanded = false;
    ui.compact_tabs_revealed = true;
    ui.compact_tabs_anim = 1.0;
    let f = build_frame(&test_input(&b, &ui));
    assert!(f.compact_tabs_visible);
    assert_eq!((f.content_rect.y, f.content_rect.height), (0.0, 800.0));

    ui.compact_pill_expanded = true;
    let f = build_frame(&test_input(&b, &ui));
    assert!(f.compact_tabs_visible);
    assert_eq!((f.content_rect.y, f.content_rect.height), (0.0, 800.0));

    // 6. Onglets épinglés : toujours 38 px (en lecture comme en haut de page).
    b.settings.compact_tabs_pinned = true;
    let f_read = build_frame(&test_input(&b, &ui));
    assert_eq!((f_read.content_rect.y, f_read.content_rect.height), (TAB_BAR_H, 800.0 - TAB_BAR_H));
    ui.compact_reading = false;
    let f_top = build_frame(&test_input(&b, &ui));
    assert_eq!((f_top.content_rect.y, f_top.content_rect.height), (TAB_BAR_H, 800.0 - TAB_BAR_H));

    // 7. Pages internes (hors NewTab) réservent la marge haute 56 px (+ pinned_h).
    b.settings.compact_tabs_pinned = false;
    for page in [InternalPage::Settings, InternalPage::Bookmarks, InternalPage::History, InternalPage::Memory] {
        b.navigate_active(page.url(), 2);
        let f = build_frame(&test_input(&b, &ui));
        assert_eq!(f.content_rect.y, COMPACT_TOP_SAFE_H, "{page:?}");
    }
    b.settings.compact_tabs_pinned = true;
    let f_settings_pinned = build_frame(&test_input(&b, &ui));
    assert_eq!(f_settings_pinned.content_rect.y, TAB_BAR_H + COMPACT_TOP_SAFE_H);
    b.settings.compact_tabs_pinned = false;

    // 8. Repli de sécurité vers le mode classique.
    ui.compact_force_classic = true;
    let f = build_frame(&test_input(&b, &ui));
    assert!(!f.compact_active);
    assert_eq!(f.content_rect.y, TAB_BAR_H + TOOLBAR_H);
}

#[test]
fn compact_full_bar_vs_reduced_pill_hit_targets_and_regions() {
    let mut b = browser(LayoutMode::Compact);
    b.navigate_active("https://carnet.exemple.fr/interface-sobre", 1);
    b.tabs[0].can_go_back = true;
    b.tabs[0].is_loading = false;
    b.open_url_in_new_tab("https://doc.rust-lang.org/book", 2);
    b.activate_tab(TabId(1), 3);

    // Barre complète (pill_anim = 0.0) : pas de badge compteur d'onglets, étoile favori conservée.
    let mut ui = UiState::default();
    let f = build_frame(&test_input(&b, &ui));
    for action in [
        UiAction::GoBack,
        UiAction::Reload,
        UiAction::ToggleBookmark,
        UiAction::ToggleMenu,
        UiAction::OpenOmnibox,
    ] {
        let rc = find(&f, &action);
        let (x, y) = center(&rc);
        assert_eq!(f.hit_test_main(x, y), Some(action.clone()), "barre complète : {action:?}");
    }
    assert_eq!(f.compact_pill_rect.height, 36.0);
    assert!(f.main_list.overlay_texts.iter().any(|t| t.text == "carnet.exemple.fr"));
    assert!(f.main_list.overlay_texts.iter().any(|t| t.text == "/interface-sobre"));
    assert!(
        !f.main_list.overlay_texts.iter().any(|t| t.text == b.tabs.len().to_string()),
        "le badge compteur d'onglets ne doit plus être affiché dans la pilule compacte"
    );
    // Icônes vectorielles SDF (Back + Reload) au lieu de glyphes texte.
    assert!(f.main_list.overlay_quads.iter().any(|q| q.icon == QuadIcon::Back && q.width == 16.0));
    assert!(f.main_list.overlay_quads.iter().any(|q| q.icon == QuadIcon::Reload && q.width == 16.0));
    assert!(!f.main_list.overlay_quads.iter().any(|q| q.icon == QuadIcon::Stop));
    assert!(f.main_list.overlay_texts.iter().all(|t| t.text != "<" && t.text != "↻"));

    // Chargement actif -> bouton StopLoading remplace Reload (icône SDF Stop).
    b.tabs[0].is_loading = true;
    ui.load_progress = 0.45;
    let f_load = build_frame(&test_input(&b, &ui));
    assert!(has(&f_load, &UiAction::StopLoading));
    assert!(!has(&f_load, &UiAction::Reload));
    assert!(f_load.main_list.overlay_quads.iter().any(|q| q.icon == QuadIcon::Back));
    assert!(f_load.main_list.overlay_quads.iter().any(|q| q.icon == QuadIcon::Stop && q.width == 16.0));
    assert!(!f_load.main_list.overlay_quads.iter().any(|q| q.icon == QuadIcon::Reload));

    // Pastille réduite en lecture (pill_anim = 1.0) : boutons superflus absents, ExpandCompactPill présent.
    b.tabs[0].is_loading = false;
    ui.compact_reading = true;
    ui.compact_pill_anim = 1.0;
    let f_pill = build_frame(&test_input(&b, &ui));
    for gone in [
        UiAction::GoBack,
        UiAction::Reload,
        UiAction::ToggleBookmark,
        UiAction::ToggleMenu,
        UiAction::OpenOmnibox,
    ] {
        assert!(!has(&f_pill, &gone), "pastille réduite ne doit pas exposer {gone:?}");
    }
    let pill = find(&f_pill, &UiAction::ExpandCompactPill);
    assert_eq!(pill, f_pill.compact_pill_rect);
    assert_eq!(pill.height, 28.0);
    assert!(pill.width < 280.0);
    // Seul le domaine reste visible (sans chemin).
    assert!(f_pill.main_list.overlay_texts.iter().any(|t| t.text == "carnet.exemple.fr"));
    assert!(!f_pill.main_list.overlay_texts.iter().any(|t| t.text == "/interface-sobre"));
    // Seule la pastille (+ éventuel bandeau astuce) figure dans les hit regions.
    assert_eq!(f_pill.floating_hit_regions.len(), 2); // pastille + hint
}

#[test]
fn compact_revealed_tabs_pin_button_and_hint_banner() {
    let mut b = browser(LayoutMode::Compact);
    b.open_url_in_new_tab("https://example.org", 1);

    // Au repos : pas de bouton épingle, mais bandeau d'astuce visible.
    let mut ui = UiState::default();
    for (platform, expected_sc) in [(PlatformChrome::MacOs, "⇧⌘E"), (PlatformChrome::Windows, "Ctrl+Maj+E")] {
        let f = build_frame(&RenderInput { platform, ..test_input(&b, &ui) });
        assert!(!has(&f, &UiAction::ToggleCompactTabsPinned));
        assert!(has(&f, &UiAction::DismissCompactHint));
        assert!(
            f.main_list.overlay_texts.iter().any(|t| t.text.contains(expected_sc)),
            "astuce doit afficher {expected_sc}"
        );
    }

    // Une fois l'astuce fermée : bandeau absent.
    b.settings.compact_hint_dismissed = true;
    let f = build_frame(&test_input(&b, &ui));
    assert!(!has(&f, &UiAction::DismissCompactHint));

    // Onglets révélés : bouton Épingle + onglets + bouton + présents.
    ui.compact_tabs_revealed = true;
    ui.compact_tabs_anim = 1.0;
    for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
        let f = build_frame(&RenderInput { platform, ..test_input(&b, &ui) });
        assert!(f.compact_tabs_visible);
        let pin = find(&f, &UiAction::ToggleCompactTabsPinned);
        let (x, y) = center(&pin);
        assert_eq!(f.hit_test_main(x, y), Some(UiAction::ToggleCompactTabsPinned));
        assert_eq!(f.tab_rects.len(), 2);
        if platform == PlatformChrome::MacOs {
            assert!(f.tab_rects[0].1.x >= MAC_TRAFFIC_LIGHTS_W);
        }
        assert!(has(&f, &UiAction::NewTab));
        assert!(!f.compact_hover_keep_rects.is_empty());
        assert_eq!(has(&f, &UiAction::WindowClose), platform == PlatformChrome::Windows);
    }
}

#[test]
fn compact_separate_floating_layer_and_liquid_glass_alpha() {
    let mut b = browser(LayoutMode::Compact);
    b.navigate_active("https://carnet.exemple.fr/interface-sobre", 1);
    b.settings.compact_hint_dismissed = true;
    let mut ui = UiState::default();

    // floating_separate_layer = true -> floating_list & floating_hit_boxes remplis.
    let sep = build_frame(&RenderInput {
        floating_separate_layer: true,
        native_glass_active: true,
        ..test_input(&b, &ui)
    });
    let fl = sep.floating_list.as_ref().expect("floating_list attendue");
    assert_eq!(fl.clear_color, imagine_gpu::Color::TRANSPARENT);
    assert!(!sep.floating_hit_boxes.is_empty());
    assert!(!sep.floating_hit_regions.is_empty());
    assert!(!sep.floating_backdrop_regions.is_empty());
    let (px, py) = center(&sep.compact_pill_rect);
    assert_eq!(sep.hit_test_floating(px, py), Some(UiAction::OpenOmnibox));
    assert!(fl.quads.iter().any(|q| q.glass_rim && (q.fill.a - 0.54).abs() < 0.02));

    let sep_dark = build_frame(&RenderInput {
        theme: ResolvedTheme::Dark,
        floating_separate_layer: true,
        native_glass_active: true,
        ..test_input(&b, &ui)
    });
    let fl_sep_dark = sep_dark.floating_list.as_ref().unwrap();
    assert!(fl_sep_dark.quads.iter().any(|q| q.glass_rim && (q.fill.a - 0.48).abs() < 0.02));

    // native_glass_active = false -> alpha plus soutenu (~0.78 clair / ~0.76 sombre).
    let fallback_light = build_frame(&RenderInput {
        theme: ResolvedTheme::Light,
        floating_separate_layer: true,
        native_glass_active: false,
        ..test_input(&b, &ui)
    });
    let fl_light = fallback_light.floating_list.as_ref().unwrap();
    assert!(fl_light.quads.iter().any(|q| q.glass_rim && (q.fill.a - 0.78).abs() < 0.02));

    let fallback_dark = build_frame(&RenderInput {
        theme: ResolvedTheme::Dark,
        floating_separate_layer: true,
        native_glass_active: false,
        ..test_input(&b, &ui)
    });
    let fl_dark = fallback_dark.floating_list.as_ref().unwrap();
    assert!(fl_dark.quads.iter().any(|q| q.glass_rim && (q.fill.a - 0.76).abs() < 0.02));

    // reduce_transparency = true -> opaque (alpha 1.0, pas de glass_rim).
    ui.reduce_transparency = true;
    let opaque = build_frame(&RenderInput {
        floating_separate_layer: true,
        native_glass_active: true,
        ..test_input(&b, &ui)
    });
    let fl_op = opaque.floating_list.as_ref().unwrap();
    assert!(fl_op.quads.iter().all(|q| !q.glass_rim));
    assert!(fl_op.quads.iter().any(|q| (q.fill.a - 1.0).abs() < 0.01));

    // floating_separate_layer = false -> inline dans main_list.
    let inline = build_frame(&RenderInput {
        floating_separate_layer: false,
        ..test_input(&b, &ui)
    });
    assert!(inline.floating_list.is_none());
    assert!(inline.floating_hit_boxes.is_empty());
    assert_eq!(inline.hit_test_main(px, py), Some(UiAction::OpenOmnibox));
}

#[test]
fn compact_menu_and_floating_omnibox_overlays() {
    let mut b = browser(LayoutMode::Compact);
    b.navigate_active("https://carnet.exemple.fr/interface-sobre", 1);

    // Menu ⋯ contient le switch « Toujours afficher les onglets » en mode Compact.
    let mut ui = UiState { menu_open: true, ..UiState::default() };
    for (platform, expected_sc) in [(PlatformChrome::MacOs, "⇧⌘E"), (PlatformChrome::Windows, "Ctrl+Maj+E")] {
        let f = build_frame(&RenderInput { platform, inline_overlay: false, ..test_input(&b, &ui) });
        let ol = f.overlay_list.as_ref().unwrap();
        let toggle_hit = f
            .overlay_hit_boxes
            .iter()
            .find(|h| h.action == UiAction::ToggleCompactTabsPinned)
            .expect("ligne toggle compact");
        let toggle_label = ol
            .texts
            .iter()
            .find(|t| t.text == "Toujours afficher les onglets")
            .expect("libellé toggle sur une seule ligne non tronqué");
        assert!(toggle_label.single_line, "le libellé toggle ne doit pas passer en 2 lignes sur {platform:?}");
        let label_center_y = toggle_label.y + toggle_label.max_height * 0.5;
        let row_center_y = toggle_hit.rect.y + toggle_hit.rect.height * 0.5;
        assert!(
            (label_center_y - row_center_y).abs() <= 1.5,
            "libellé mal centré verticalement sur {platform:?}: label={label_center_y}, row={row_center_y}"
        );
        assert!(ol.texts.iter().any(|t| t.text == expected_sc));
        // Bandeau d'astuce masqué tant qu'un overlay est ouvert.
        assert!(!has(&f, &UiAction::DismissCompactHint));
    }

    // Omnibox flottante : pilule focus + panneau de suggestions de même largeur dessous + scrim.
    ui.menu_open = false;
    ui.open_omnibox("rust ownership");
    ui.omnibox_suggestions = vec![sugg("rust ownership", "rust ownership"), sugg("rust book", "rust book")];
    let f = build_frame(&RenderInput { inline_overlay: true, ..test_input(&b, &ui) });
    assert_eq!(f.overlay_panels.len(), 2);
    let (pill_p, drop_p) = (f.overlay_panels[0].0, f.overlay_panels[1].0);
    assert_eq!(pill_p.width, drop_p.width);
    assert!((drop_p.y - (pill_p.y + pill_p.height + 8.0)).abs() < 0.01);
    assert!(f.main_list.overlay_quads.iter().any(|q| q.width == 1280.0 && q.height == 800.0 && (q.fill.a - 0.16).abs() < 0.01));
    assert_eq!(f.hit_test_main(20.0, 700.0), Some(UiAction::CloseOmnibox));
    let sugg_rc = find(&f, &UiAction::SelectSuggestion(0));
    let (sx, sy) = center(&sugg_rc);
    assert_eq!(f.hit_test_main(sx, sy), Some(UiAction::SelectSuggestion(0)));
    assert!(
        !f.main_list.overlay_texts.iter().any(|t| t.text == b.tabs.len().to_string()),
        "le badge compteur d'onglets ne doit pas apparaître en saisie Omnibox compacte"
    );
}

#[test]
fn settings_and_customize_expose_all_three_layouts_and_compact_switches() {
    use crate::customize::customize_scroll_limit;

    // 1. imagine://settings expose Compacte, Classique, Verticale et « Toujours afficher les onglets ».
    let mut b = browser(LayoutMode::Compact);
    b.navigate_active(InternalPage::Settings.url(), 1);
    let mut ui = UiState { settings_section: SettingsSection::Appearance, ..UiState::default() };
    let f = build_frame(&RenderInput { height: 1100.0, ..test_input(&b, &ui) });
    for mode in LayoutMode::ALL {
        assert!(has(&f, &UiAction::SetLayout(mode)), "settings doit exposer {mode:?}");
    }
    assert!(has(&f, &UiAction::ToggleCompactTabsPinned));
    // Recherche « Flottante » retrouve la disposition des onglets.
    ui.settings_search = "Flottante".into();
    let f_search = build_frame(&RenderInput { height: 1100.0, ..test_input(&b, &ui) });
    assert!(has(&f_search, &UiAction::SetLayout(LayoutMode::Compact)));

    // En mode Classique, le switch « Toujours afficher les onglets » est désactivé.
    b.settings.layout = LayoutMode::Horizontal;
    ui.settings_search.clear();
    let f_classic = build_frame(&RenderInput { height: 1100.0, ..test_input(&b, &ui) });
    assert!(!has(&f_classic, &UiAction::ToggleCompactTabsPinned));

    // 2. Panneau Personnaliser en mode Compact.
    b.settings.layout = LayoutMode::Compact;
    b.navigate_active("https://example.com", 2);
    let mut cui = UiState { customize_open: true, ..UiState::default() };
    let cf = build_frame(&test_input(&b, &cui));
    let panel = cf.customize_panel_rect.unwrap();
    for mode in LayoutMode::ALL {
        assert!(has(&cf, &UiAction::SetLayout(mode)), "customize doit exposer {mode:?}");
    }
    assert!(has(&cf, &UiAction::ToggleCompactTabsPinned));

    cui.customize_scroll_y = customize_scroll_limit(panel);
    let cf_bot = build_frame(&test_input(&b, &cui));
    // Contrôles classiques désactivés en Compact, raccourcis Nouvel onglet toujours actifs.
    assert!(!has(&cf_bot, &UiAction::ToggleHomeButton));
    assert!(!has(&cf_bot, &UiAction::ToggleDownloadsButton));
    for mode in BookmarksBarMode::ALL {
        assert!(!has(&cf_bot, &UiAction::SetBookmarksBarMode(mode)));
    }
    assert!(has(&cf_bot, &UiAction::ToggleNewTabShortcuts));
    assert!(has(&cf_bot, &UiAction::ResetAppearanceDefaults));
    assert!(cf_bot.main_list.texts.iter().any(|t| t.text == "Disponible en disposition Classique"));

    // 3. Robustesse sur petites fenêtres en mode Compact.
    for (width, height) in [(240.0, 180.0), (350.0, 400.0), (420.0, 600.0)] {
        let mut rui = UiState { compact_tabs_revealed: true, compact_tabs_anim: 1.0, ..UiState::default() };
        let rf = build_frame(&RenderInput { width, height, ..test_input(&b, &rui) });
        assert!(rf.compact_active);
        rui.open_omnibox("test");
        let _ = build_frame(&RenderInput { width, height, inline_overlay: true, ..test_input(&b, &rui) });
    }
}

#[test]
fn nav_buttons_emit_vector_icons_across_all_layouts() {
    let ui = UiState::default();
    for layout in [LayoutMode::Horizontal, LayoutMode::Vertical] {
        let mut b = browser(layout);
        b.navigate_active("https://example.org", 1);
        b.tabs[0].can_go_back = true;
        b.tabs[0].can_go_forward = true;
        b.tabs[0].is_loading = false;

        let f = build_frame(&test_input(&b, &ui));
        for icon in [QuadIcon::Back, QuadIcon::Forward, QuadIcon::Reload] {
            assert!(
                f.main_list.quads.iter().any(|q| q.icon == icon && q.width == 15.0 && (q.border_width - 1.6).abs() < 1e-4),
                "{layout:?} doit émettre l'icône SDF {icon:?}"
            );
        }
        assert!(f.main_list.texts.iter().all(|t| t.text != "<" && t.text != ">" && t.text != "↻" && t.text != "✕"));

        b.tabs[0].is_loading = true;
        let f_load = build_frame(&test_input(&b, &ui));
        assert!(f_load.main_list.quads.iter().any(|q| q.icon == QuadIcon::Stop && q.width == 15.0));
        assert!(!f_load.main_list.quads.iter().any(|q| q.icon == QuadIcon::Reload));
    }
}
