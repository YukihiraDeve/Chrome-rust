use imagine_core::{BrowserState, InternalPage, LayoutMode, MemoryPressure, ResolvedTheme};
use imagine_engine::Rect;
use imagine_gpu::{Color, DrawList, Quad};
use imagine_platform::MemorySnapshot;

use crate::draw::approx_text_width;
use crate::layout::{build_frame, RenderInput};
use crate::{PlatformChrome, SettingsSection, ThemePalette, UiAction, UiState};

const AUTOHIDE: &str = "Masquer automatiquement les onglets";
const PIN: &str = "Toujours afficher les onglets";

fn input<'a>(browser: &'a BrowserState, ui: &'a UiState) -> RenderInput<'a> {
    RenderInput {
        browser,
        ui,
        theme: ResolvedTheme::Light,
        chrome_translucent_effective: false,
        platform: PlatformChrome::MacOs,
        memory: MemorySnapshot {
            app_bytes: 0,
            web_subprocesses_bytes: 0,
            total_bytes: 0,
            subprocess_count: 0,
            pressure: MemoryPressure::Normal,
            metric_name: "test",
        },
        reader_doc: None,
        pane_reader_docs: &[],
        pane_reader_scrolls: &[],
        width: 1280.0,
        height: 1100.0,
        resize_inset: 0.0,
        inline_overlay: false,
        overlay_opaque: false,
        floating_separate_layer: false,
        native_glass_active: false,
        data: Default::default(),
    }
}

fn expected_track(browser: &BrowserState, enabled: bool) -> Color {
    let palette = ThemePalette::for_theme_and_accent(ResolvedTheme::Light, browser.settings.accent);
    if enabled {
        palette.accent
    } else {
        Color::TRANSPARENT
    }
}

fn track(list: &DrawList, row: Rect, width: f32, height: f32) -> &Quad {
    list.quads
        .iter()
        .find(|quad| {
            quad.width == width
                && quad.height == height
                && quad.x >= row.x
                && quad.x + quad.width <= row.x + row.width
                && quad.y >= row.y
                && quad.y + quad.height <= row.y + row.height
        })
        .expect("interrupteur visible dans la zone cliquable")
}

#[test]
fn appearance_and_search_expose_classic_autohide_only_in_classic_layout() {
    let mut browser = BrowserState::new_with_defaults(0);
    browser.navigate_active(InternalPage::Settings.url(), 1);
    for layout in LayoutMode::ALL {
        browser.settings.layout = layout;
        for value in [false, true] {
            browser.settings.classic_tabs_autohide = value;
            for query in ["", "masquer onglets"] {
                let ui = UiState {
                    settings_section: SettingsSection::Appearance,
                    settings_search: query.into(),
                    ..UiState::default()
                };
                let frame = build_frame(&input(&browser, &ui));
                let action = UiAction::ToggleClassicTabsAutohide;
                let hit = frame.hit_boxes.iter().find(|hit| hit.action == action);
                let has_text = |text| frame.main_list.texts.iter().any(|span| span.text == text);
                let classic = layout == LayoutMode::Horizontal;
                assert_eq!(has_text(AUTOHIDE), classic, "{layout:?} {query:?}");
                assert_eq!(hit.is_some(), classic, "{layout:?} {query:?}");
                if let Some(hit) = hit {
                    let switch = track(&frame.main_list, hit.rect, 40.0, 20.0);
                    assert_eq!(switch.fill, expected_track(&browser, value));
                    assert_eq!(
                        frame.hit_test_main(switch.x + 20.0, switch.y + 10.0),
                        Some(action)
                    );
                }
                if query.is_empty() {
                    assert_eq!(has_text(PIN), !classic, "{layout:?}");
                    assert_eq!(
                        frame
                            .hit_boxes
                            .iter()
                            .any(|hit| hit.action == UiAction::ToggleCompactTabsPinned),
                        layout == LayoutMode::Compact,
                        "{layout:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn main_menu_exposes_the_classic_switch_without_the_compact_shortcut() {
    let mut browser = BrowserState::new_with_defaults(0);
    browser.navigate_active("https://example.org", 1);
    for (layout, force_classic) in LayoutMode::ALL
        .into_iter()
        .map(|layout| (layout, false))
        .chain([(LayoutMode::Compact, true)])
    {
        browser.settings.layout = layout;
        for value in [false, true] {
            browser.settings.classic_tabs_autohide = value;
            for (width, height) in [(1280.0, 800.0), (360.0, 800.0), (360.0, 500.0)] {
                let ui = UiState {
                    menu_open: true,
                    compact_force_classic: force_classic,
                    ..UiState::default()
                };
                let frame = build_frame(&RenderInput {
                    width,
                    height,
                    ..input(&browser, &ui)
                });
                let list = frame.overlay_list.as_ref().expect("menu principal ⋯");
                let action = UiAction::ToggleClassicTabsAutohide;
                let hit = frame
                    .overlay_hit_boxes
                    .iter()
                    .find(|hit| hit.action == action);
                // Fenêtre étroite et basse : nom court plutôt que texte réduit sous 12 px.
                let label = list
                    .texts
                    .iter()
                    .find(|span| [AUTOHIDE, "Masquer les onglets"].contains(&span.text.as_str()));
                assert!(list.texts.iter().all(|span| span.size >= 12.0));
                if height > 500.0 {
                    assert!(label.is_none_or(|span| span.text == AUTOHIDE));
                }
                let classic = layout == LayoutMode::Horizontal;
                assert_eq!(hit.is_some(), classic, "{layout:?} {width}×{height}");
                assert_eq!(label.is_some(), classic, "{layout:?} {width}×{height}");
                let compact = layout == LayoutMode::Compact && !force_classic;
                assert_eq!(
                    frame
                        .overlay_hit_boxes
                        .iter()
                        .any(|hit| hit.action == UiAction::ToggleCompactTabsPinned),
                    compact,
                    "{layout:?} {force_classic}"
                );
                if let (Some(hit), Some(label)) = (hit, label) {
                    let switch = track(list, hit.rect, 40.0, 20.0);
                    assert_eq!(switch.fill, expected_track(&browser, value));
                    assert_eq!(
                        frame.hit_test_overlay(switch.x + 20.0, switch.y + 10.0),
                        Some(action)
                    );
                    assert!(label.x + label.max_width <= switch.x);
                    if label.single_line {
                        assert!(
                            approx_text_width(&label.text, label.size) <= label.max_width + 0.01
                        );
                    } else {
                        assert!(AUTOHIDE.match_indices(' ').any(|(i, _)| {
                            approx_text_width(&AUTOHIDE[..i], label.size) <= label.max_width + 0.01
                                && approx_text_width(&AUTOHIDE[i + 1..], label.size)
                                    <= label.max_width + 0.01
                        }));
                        assert!(label.max_height <= hit.rect.height);
                    }
                    assert!(!list.texts.iter().any(|span| span.text == "⇧⌘E"));
                }
            }
        }
    }
}
