//! Dessin de l'Omnibox (dropdown horizontal ou palette modale verticale).

use imagine_engine::Rect;
use imagine_gpu::{FontWeight, Quad, TextAlign};
use imagine_search::SuggestionKind;

use crate::draw::{approx_text_width, r, truncate, Painter};
use crate::layout::RenderInput;
use crate::pages::newtab_search_text_rect;
use crate::state::{UiAction, UiState};

const INPUT_H: f32 = 50.0;
const ROW_H: f32 = 40.0;
const FOOTER_H: f32 = 36.0;
pub const MAX_SUGGESTIONS: usize = 6;
pub const COMPACT_DROPDOWN_GAP: f32 = 8.0;
pub const PANEL_INPUT_FONT: f32 = 15.0;
pub const COMPACT_INPUT_FONT: f32 = 13.5;
pub const NEWTAB_SEARCH_FONT: f32 = 14.0;

/// Hauteur du panneau selon le nombre de suggestions.
pub fn panel_height(ui: &UiState) -> f32 {
    let n = ui.omnibox_suggestions.len().min(MAX_SUGGESTIONS) as f32;
    let list = if n > 0.0 { n * ROW_H + 12.0 + 1.0 } else { 0.0 };
    INPUT_H + 1.0 + list + FOOTER_H
}

/// Hauteur du panneau de suggestions ancré sous la pilule flottante en mode Compact.
pub fn compact_dropdown_height(ui: &UiState) -> f32 {
    let n = ui.omnibox_suggestions.len().min(MAX_SUGGESTIONS) as f32;
    let list = if n > 0.0 { n * ROW_H + 12.0 + 1.0 } else { 0.0 };
    list + FOOTER_H
}

fn icon_for(kind: SuggestionKind) -> &'static str {
    match kind {
        SuggestionKind::History => "◷",
        SuggestionKind::DirectUrl => "↗",
        SuggestionKind::SearchGoogle | SuggestionKind::Autocomplete => "Q",
    }
}

pub fn draw_omnibox(p: &mut Painter, input: &RenderInput<'_>, panel: imagine_engine::Rect) {
    let pal = p.pal;
    let ui = input.ui;
    p.push_quad(
        Quad::rounded(
            panel.x,
            panel.y,
            panel.width,
            panel.height,
            pal.overlay_bg,
            14.0,
        )
        .with_border(pal.border_strong, 1.0)
        .with_shadow(pal.shadow, 28.0, 10.0),
    );
    // Un clic dans le panneau ne ferme pas l'Omnibox.
    p.hit(panel, UiAction::NoOp);
    if panel.width < 24.0 || panel.height < 24.0 {
        return;
    }

    // Ligne de saisie.
    let input_h = INPUT_H.min(panel.height);
    let text_offset = if panel.width >= 90.0 {
        p.magnifier(
            panel.x + 18.0,
            panel.y + (input_h - 15.0) / 2.0,
            pal.accent_bright,
        );
        46.0
    } else {
        8.0
    };
    let tx = panel.x + text_offset;
    let badge_w = if panel.width >= 280.0 { 86.0 } else { 0.0 };
    let text_w = (panel.width - text_offset - badge_w - 24.0_f32.min(panel.width / 4.0)).max(0.0);
    if ui.omnibox_all_selected && !ui.omnibox_input.is_empty() {
        let sw = ui.omnibox_cursor_x_px.clamp(8.0_f32.min(text_w), text_w);
        p.quad(
            r(tx, panel.y + (input_h - 24.0) / 2.0, sw, 24.0),
            pal.accent.with_alpha(0.28),
            4.0,
        );
    }
    if ui.omnibox_input.is_empty() {
        p.label(
            r(tx, panel.y, text_w, input_h),
            "Rechercher sur Google ou saisir une URL",
            PANEL_INPUT_FONT,
            pal.text_muted,
        );
    } else {
        p.label(
            r(tx, panel.y, text_w, input_h),
            &ui.omnibox_input,
            PANEL_INPUT_FONT,
            pal.text_primary,
        );
    }
    let cx = tx + ui.omnibox_cursor_x_px.clamp(0.0, text_w);
    p.quad(
        r(cx, panel.y + (input_h - 20.0) / 2.0, 2.0, 20.0),
        pal.accent_bright,
        1.0,
    );
    if badge_w > 0.0 {
        p.badge(
            r(
                panel.x + panel.width - badge_w - 14.0,
                panel.y + (input_h - 24.0) / 2.0,
                badge_w,
                24.0,
            ),
            "google.com",
            11.0,
        );
    }

    // Suggestions.
    let show_footer = panel.width >= 360.0 && panel.height >= panel_height(ui);
    let footer_h = if show_footer { FOOTER_H } else { 0.0 };
    let list_space = (panel.height - input_h - footer_h - 13.0).max(0.0);
    let shown = ui
        .omnibox_suggestions
        .len()
        .min(MAX_SUGGESTIONS)
        .min((list_space / ROW_H) as usize);
    let footer_y = panel.y + panel.height - footer_h;
    if shown > 0 || show_footer {
        p.separator_h(panel.x, panel.y + input_h, panel.width);
    }
    if shown > 0 {
        let mut y = panel.y + input_h + 7.0;
        let first = ui
            .omnibox_selected
            .saturating_sub(shown - 1)
            .min(ui.omnibox_suggestions.len().min(MAX_SUGGESTIONS) - shown);
        for (i, s) in ui
            .omnibox_suggestions
            .iter()
            .enumerate()
            .skip(first)
            .take(shown)
        {
            let row = r(panel.x + 6.0, y, panel.width - 12.0, ROW_H);
            let selected = i == ui.omnibox_selected;
            if selected {
                p.quad(row, pal.overlay_selected, 8.0);
            } else if p.is_hovered(&UiAction::SelectSuggestion(i)) {
                p.quad(row, pal.overlay_selected.with_alpha(0.6), 8.0);
            }
            let icon_color = if selected {
                pal.accent_bright
            } else {
                pal.text_muted
            };
            let text_offset = if row.width >= 80.0 {
                p.centered(
                    r(row.x + 8.0, row.y, 28.0, row.height),
                    icon_for(s.kind),
                    13.0,
                    icon_color,
                    FontWeight::SemiBold,
                );
                44.0
            } else {
                6.0
            };
            let secondary = s.secondary.as_ref().filter(|_| row.width >= 280.0);
            let pw = if secondary.is_some() {
                row.width * 0.58
            } else {
                row.width - 8.0
            };
            p.label(
                r(row.x + text_offset, row.y, pw - text_offset, row.height),
                &truncate(&s.primary, ((pw - text_offset) / 7.5).max(1.0) as usize),
                14.0,
                pal.text_primary,
            );
            if let Some(sec) = secondary {
                let sw = row.width - pw - 16.0;
                p.text_ex(
                    r(row.x + pw, row.y, sw, row.height),
                    &truncate(sec, (sw / 6.5).max(4.0) as usize),
                    12.0,
                    pal.text_muted,
                    FontWeight::Regular,
                    TextAlign::Right,
                );
            }
            p.hit(row, UiAction::SelectSuggestion(i));
            y += ROW_H;
        }
        if show_footer {
            p.separator_h(panel.x, footer_y - 1.0, panel.width);
        }
    }

    // Pied de page : raccourcis clavier.
    if !show_footer {
        return;
    }
    let fy = footer_y;
    let mut x = panel.x + 16.0;
    for (key, label, kw) in [
        ("↵", "Rechercher", 24.0),
        ("↑↓", "Naviguer", 30.0),
        ("Tab", "Compléter", 34.0),
    ] {
        p.badge(r(x, fy + 8.0, kw, 20.0), key, 10.5);
        x += kw + 6.0;
        p.label(r(x, fy, 80.0, FOOTER_H), label, 11.5, pal.text_muted);
        x += 80.0;
    }
    if panel.width >= 590.0 {
        let engine = format!(
            "Moteur par défaut : {}",
            input.browser.settings.search_engine_name
        );
        p.text_ex(
            r(panel.x + panel.width - 216.0, fy, 200.0, FOOTER_H),
            &engine,
            11.5,
            pal.text_muted,
            FontWeight::Regular,
            TextAlign::Right,
        );
    }
}

/// Dessine la pilule URL flottante en état focus + le panneau de suggestions ancré dessous.
pub fn draw_compact_omnibox(
    p: &mut Painter,
    input: &RenderInput<'_>,
    pill: imagine_engine::Rect,
    dropdown: imagine_engine::Rect,
) {
    let pal = p.pal;
    let ui = input.ui;

    // 1. Pilule URL focus au-dessus du voile sombre.
    if pill.width >= 24.0 && pill.height >= 20.0 {
        let radius = pill.height * 0.5;
        p.push_quad(
            Quad::rounded(
                pill.x,
                pill.y,
                pill.width,
                pill.height,
                pal.overlay_bg,
                radius,
            )
            .with_border(pal.accent, 1.8)
            .with_shadow(pal.shadow, 18.0, 5.0),
        );
        p.hit(pill, UiAction::NoOp);

        // Étoile favori à droite.
        if pill.width >= 120.0 {
            let star = r(
                pill.x + pill.width - 32.0,
                pill.y + (pill.height - 26.0) * 0.5,
                26.0,
                26.0,
            );
            let (glyph, color) = if input.data.active_bookmarked {
                ("★", pal.accent)
            } else {
                ("☆", pal.text_muted)
            };
            p.icon_button(star, glyph, color, UiAction::ToggleBookmark);
        }

        let side_pad = if pill.width >= 120.0 { 36.0 } else { 12.0 };
        let inner_x = pill.x + side_pad;
        let inner_w = (pill.width - 2.0 * side_pad).max(0.0);
        let icon_space = if inner_w >= 64.0 { 20.0 } else { 0.0 };
        let engine = input.browser.settings.search_engine.label();
        let placeholder = format!("Rechercher avec {engine} ou saisir une adresse");
        let font = COMPACT_INPUT_FONT;
        let measured_text = if ui.omnibox_input.is_empty() {
            approx_text_width(&placeholder, font)
        } else {
            approx_text_width(&ui.omnibox_input, font).max(ui.omnibox_cursor_x_px)
        };
        let block_w = (icon_space + measured_text).min(inner_w);
        let start_x = inner_x + ((inner_w - block_w) * 0.5).max(0.0);
        if icon_space > 0.0 {
            p.magnifier(
                start_x,
                pill.y + (pill.height - 15.0) * 0.5,
                pal.accent_bright,
            );
        }
        let tx = start_x + icon_space;
        let text_w = (inner_x + inner_w - tx).max(0.0);
        if ui.omnibox_all_selected && !ui.omnibox_input.is_empty() && text_w > 0.0 {
            let sw = ui
                .omnibox_cursor_x_px
                .max(approx_text_width(&ui.omnibox_input, font))
                .clamp(8.0_f32.min(text_w), text_w);
            p.quad(
                r(tx, pill.y + (pill.height - 22.0) * 0.5, sw, 22.0),
                pal.accent.with_alpha(0.28),
                4.0,
            );
        }
        if text_w >= 6.0 {
            if ui.omnibox_input.is_empty() {
                p.label(
                    r(tx, pill.y, text_w, pill.height),
                    &truncate(&placeholder, (text_w / 7.2) as usize),
                    font,
                    pal.text_muted,
                );
            } else {
                p.label(
                    r(tx, pill.y, text_w, pill.height),
                    &ui.omnibox_input,
                    font,
                    pal.text_primary,
                );
            }
        }
        let cursor_offset = if ui.omnibox_cursor_x_px > 0.0 || ui.omnibox_cursor == 0 {
            ui.omnibox_cursor_x_px
        } else {
            approx_text_width(ui.omnibox_text_before_cursor(), font)
        };
        let cx = tx + cursor_offset.clamp(0.0, text_w);
        p.quad(
            r(cx, pill.y + (pill.height - 18.0) * 0.5, 1.8, 18.0),
            pal.accent_bright,
            0.9,
        );
    }

    draw_compact_dropdown(p, input, dropdown);
}

pub(crate) fn draw_newtab_omnibox(
    p: &mut Painter,
    input: &RenderInput<'_>,
    bar: Rect,
    dropdown: Rect,
) {
    draw_compact_dropdown(p, input, dropdown);

    if bar.width < 24.0 || bar.height < 20.0 {
        return;
    }
    let pal = p.pal;
    let ui = input.ui;
    p.push_quad(
        Quad::rounded(
            bar.x,
            bar.y,
            bar.width,
            bar.height,
            pal.overlay_bg,
            bar.height / 2.0,
        )
        .with_border(pal.accent, 1.8)
        .with_shadow(pal.shadow, 18.0, 5.0),
    );
    p.hit(bar, UiAction::OpenNewTabSearch);
    p.magnifier(
        bar.x + 14.0,
        bar.y + (bar.height - 15.0) / 2.0,
        pal.accent_bright,
    );
    let engine = input.browser.settings.search_engine.label();
    let field = newtab_search_text_rect(p, bar, engine);
    let cursor_offset = if ui.omnibox_cursor_x_px > 0.0 || ui.omnibox_cursor == 0 {
        ui.omnibox_cursor_x_px
    } else {
        approx_text_width(ui.omnibox_text_before_cursor(), NEWTAB_SEARCH_FONT)
    };
    let offset = cursor_offset.clamp(0.0, field.width);

    if ui.omnibox_all_selected && !ui.omnibox_input.is_empty() && field.width > 0.0 {
        let sw = ui
            .omnibox_cursor_x_px
            .max(approx_text_width(&ui.omnibox_input, NEWTAB_SEARCH_FONT))
            .clamp(8.0_f32.min(field.width), field.width);
        p.quad(
            r(field.x, bar.y + (bar.height - 22.0) / 2.0, sw, 22.0),
            pal.accent.with_alpha(0.28),
            4.0,
        );
    }
    if field.width >= 8.0 {
        if ui.omnibox_input.is_empty() {
            let label = truncate(
                &format!("Rechercher avec {engine} ou saisir une adresse"),
                (field.width / 7.5) as usize,
            );
            p.label(field, &label, NEWTAB_SEARCH_FONT, pal.text_muted);
        } else {
            p.label(
                field,
                &ui.omnibox_input,
                NEWTAB_SEARCH_FONT,
                pal.text_primary,
            );
        }
    }
    p.quad(
        r(
            field.x + offset,
            bar.y + (bar.height - 18.0) / 2.0,
            1.8,
            18.0,
        ),
        pal.accent_bright,
        0.9,
    );
}

fn draw_compact_dropdown(p: &mut Painter, input: &RenderInput<'_>, dropdown: Rect) {
    if dropdown.width < 24.0 || dropdown.height < 24.0 {
        return;
    }
    let pal = p.pal;
    let ui = input.ui;
    p.push_quad(
        Quad::rounded(
            dropdown.x,
            dropdown.y,
            dropdown.width,
            dropdown.height,
            pal.overlay_bg,
            14.0,
        )
        .with_border(pal.border_strong, 1.0)
        .with_shadow(pal.shadow, 28.0, 10.0),
    );
    p.hit(dropdown, UiAction::NoOp);

    let show_footer = dropdown.width >= 300.0 && dropdown.height >= FOOTER_H;
    let footer_h = if show_footer { FOOTER_H } else { 0.0 };
    let list_space = (dropdown.height - footer_h - 13.0).max(0.0);
    let shown = ui
        .omnibox_suggestions
        .len()
        .min(MAX_SUGGESTIONS)
        .min((list_space / ROW_H) as usize);
    let footer_y = dropdown.y + dropdown.height - footer_h;

    if shown > 0 {
        let mut y = dropdown.y + 6.0;
        let selected_index = ui.omnibox_selected.min(ui.omnibox_suggestions.len() - 1);
        let first = selected_index.saturating_sub(shown - 1);
        for (i, s) in ui
            .omnibox_suggestions
            .iter()
            .enumerate()
            .skip(first)
            .take(shown)
        {
            let row = r(dropdown.x + 6.0, y, dropdown.width - 12.0, ROW_H);
            let selected = i == ui.omnibox_selected;
            if selected {
                p.quad(row, pal.overlay_selected, 8.0);
            } else if p.is_hovered(&UiAction::SelectSuggestion(i)) {
                p.quad(row, pal.overlay_selected.with_alpha(0.6), 8.0);
            }
            let icon_color = if selected {
                pal.accent_bright
            } else {
                pal.text_muted
            };
            let text_offset = if row.width >= 80.0 {
                let icon = if s.recent_search && s.kind == SuggestionKind::History {
                    "↺"
                } else {
                    icon_for(s.kind)
                };
                p.centered(
                    r(row.x + 8.0, row.y, 28.0, row.height),
                    icon,
                    13.0,
                    icon_color,
                    FontWeight::SemiBold,
                );
                44.0
            } else {
                6.0
            };
            let secondary = s.secondary.as_ref().filter(|_| row.width >= 260.0);
            let pw = if secondary.is_some() {
                row.width * 0.60
            } else {
                row.width - 8.0
            };
            p.label(
                r(row.x + text_offset, row.y, pw - text_offset, row.height),
                &truncate(&s.primary, ((pw - text_offset) / 7.5).max(1.0) as usize),
                13.5,
                pal.text_primary,
            );
            if let Some(sec) = secondary {
                let sw = row.width - pw - 16.0;
                p.text_ex(
                    r(row.x + pw, row.y, sw, row.height),
                    &truncate(sec, (sw / 6.5).max(4.0) as usize),
                    12.0,
                    pal.text_muted,
                    FontWeight::Regular,
                    TextAlign::Right,
                );
            }
            p.hit(row, UiAction::SelectSuggestion(i));
            y += ROW_H;
        }
        if show_footer {
            p.separator_h(dropdown.x, footer_y - 1.0, dropdown.width);
        }
    }

    if !show_footer {
        return;
    }
    let fy = footer_y;
    let mut x = dropdown.x + 14.0;
    for (key, label, kw, lw) in [
        ("↵", "Rechercher", 22.0, 68.0),
        ("↑↓", "Naviguer", 28.0, 56.0),
        ("Échap", "Fermer", 42.0, 44.0),
    ] {
        if x + kw + 5.0 + lw > dropdown.x + dropdown.width - 12.0 {
            break;
        }
        p.badge(r(x, fy + 8.0, kw, 20.0), key, 10.5);
        x += kw + 5.0;
        p.label(r(x, fy, lw, FOOTER_H), label, 11.5, pal.text_muted);
        x += lw + 4.0;
    }
    if dropdown.width >= 440.0 {
        let engine = format!(
            "Moteur par défaut : {}",
            input.browser.settings.search_engine.label()
        );
        p.text_ex(
            r(dropdown.x + dropdown.width - 194.0, fy, 180.0, FOOTER_H),
            &engine,
            11.5,
            pal.text_muted,
            FontWeight::Regular,
            TextAlign::Right,
        );
    }
}
