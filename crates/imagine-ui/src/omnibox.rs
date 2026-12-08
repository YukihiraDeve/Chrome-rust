//! Dessin de l'Omnibox (dropdown horizontal ou palette modale verticale).

use imagine_gpu::{FontWeight, Quad, TextAlign};
use imagine_search::SuggestionKind;

use crate::draw::{r, truncate, Painter};
use crate::layout::RenderInput;
use crate::state::{UiAction, UiState};

const INPUT_H: f32 = 50.0;
const ROW_H: f32 = 40.0;
const FOOTER_H: f32 = 36.0;
pub const MAX_SUGGESTIONS: usize = 6;

/// Hauteur du panneau selon le nombre de suggestions.
pub fn panel_height(ui: &UiState) -> f32 {
    let n = ui.omnibox_suggestions.len().min(MAX_SUGGESTIONS) as f32;
    let list = if n > 0.0 { n * ROW_H + 12.0 + 1.0 } else { 0.0 };
    INPUT_H + 1.0 + list + FOOTER_H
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
        Quad::rounded(panel.x, panel.y, panel.width, panel.height, pal.overlay_bg, 14.0)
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
        p.magnifier(panel.x + 18.0, panel.y + (input_h - 15.0) / 2.0, pal.accent_bright);
        46.0
    } else {
        8.0
    };
    let tx = panel.x + text_offset;
    let badge_w = if panel.width >= 280.0 { 86.0 } else { 0.0 };
    let text_w = (panel.width - text_offset - badge_w - 24.0_f32.min(panel.width / 4.0)).max(0.0);
    if ui.omnibox_all_selected && !ui.omnibox_input.is_empty() {
        let sw = ui.omnibox_cursor_x_px.clamp(8.0_f32.min(text_w), text_w);
        p.quad(r(tx, panel.y + (input_h - 24.0) / 2.0, sw, 24.0), pal.accent.with_alpha(0.28), 4.0);
    }
    if ui.omnibox_input.is_empty() {
        p.label(r(tx, panel.y, text_w, input_h), "Rechercher sur Google ou saisir une URL", 15.0, pal.text_muted);
    } else {
        p.label(r(tx, panel.y, text_w, input_h), &ui.omnibox_input, 15.0, pal.text_primary);
    }
    let cx = tx + ui.omnibox_cursor_x_px.clamp(0.0, text_w);
    p.quad(r(cx, panel.y + (input_h - 20.0) / 2.0, 2.0, 20.0), pal.accent_bright, 1.0);
    if badge_w > 0.0 {
        p.badge(r(panel.x + panel.width - badge_w - 14.0, panel.y + (input_h - 24.0) / 2.0, badge_w, 24.0), "google.com", 11.0);
    }

    // Suggestions.
    let show_footer = panel.width >= 360.0 && panel.height >= panel_height(ui);
    let footer_h = if show_footer { FOOTER_H } else { 0.0 };
    let list_space = (panel.height - input_h - footer_h - 13.0).max(0.0);
    let shown = ui.omnibox_suggestions.len().min(MAX_SUGGESTIONS).min((list_space / ROW_H) as usize);
    let footer_y = panel.y + panel.height - footer_h;
    if shown > 0 || show_footer {
        p.separator_h(panel.x, panel.y + input_h, panel.width);
    }
    if shown > 0 {
        let mut y = panel.y + input_h + 7.0;
        let first = ui.omnibox_selected.saturating_sub(shown - 1).min(ui.omnibox_suggestions.len().min(MAX_SUGGESTIONS) - shown);
        for (i, s) in ui.omnibox_suggestions.iter().enumerate().skip(first).take(shown) {
            let row = r(panel.x + 6.0, y, panel.width - 12.0, ROW_H);
            let selected = i == ui.omnibox_selected;
            if selected {
                p.quad(row, pal.overlay_selected, 8.0);
            } else if p.is_hovered(&UiAction::SelectSuggestion(i)) {
                p.quad(row, pal.overlay_selected.with_alpha(0.6), 8.0);
            }
            let icon_color = if selected { pal.accent_bright } else { pal.text_muted };
            let text_offset = if row.width >= 80.0 {
                p.centered(r(row.x + 8.0, row.y, 28.0, row.height), icon_for(s.kind), 13.0, icon_color, FontWeight::SemiBold);
                44.0
            } else {
                6.0
            };
            let secondary = s.secondary.as_ref().filter(|_| row.width >= 280.0);
            let pw = if secondary.is_some() { row.width * 0.58 } else { row.width - 8.0 };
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
    for (key, label, kw) in [("↵", "Rechercher", 24.0), ("↑↓", "Naviguer", 30.0), ("Tab", "Compléter", 34.0)] {
        p.badge(r(x, fy + 8.0, kw, 20.0), key, 10.5);
        x += kw + 6.0;
        p.label(r(x, fy, 80.0, FOOTER_H), label, 11.5, pal.text_muted);
        x += 80.0;
    }
    if panel.width >= 590.0 {
        let engine = format!("Moteur par défaut : {}", input.browser.settings.search_engine_name);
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
