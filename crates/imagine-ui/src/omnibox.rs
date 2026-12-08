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

    // Ligne de saisie.
    p.magnifier(panel.x + 18.0, panel.y + (INPUT_H - 15.0) / 2.0, pal.accent_bright);
    let tx = panel.x + 46.0;
    let badge_w = 86.0;
    let text_w = (panel.width - 46.0 - badge_w - 24.0).max(0.0);
    if ui.omnibox_all_selected && !ui.omnibox_input.is_empty() {
        let sw = ui.omnibox_cursor_x_px.clamp(8.0, text_w);
        p.quad(r(tx, panel.y + (INPUT_H - 24.0) / 2.0, sw, 24.0), pal.accent.with_alpha(0.28), 4.0);
    }
    if ui.omnibox_input.is_empty() {
        p.label(r(tx, panel.y, text_w, INPUT_H), "Rechercher sur Google ou saisir une URL", 15.0, pal.text_muted);
    } else {
        p.label(r(tx, panel.y, text_w, INPUT_H), &ui.omnibox_input, 15.0, pal.text_primary);
    }
    let cx = tx + ui.omnibox_cursor_x_px.clamp(0.0, text_w);
    p.quad(r(cx, panel.y + (INPUT_H - 20.0) / 2.0, 2.0, 20.0), pal.accent_bright, 1.0);
    p.badge(r(panel.x + panel.width - badge_w - 14.0, panel.y + (INPUT_H - 24.0) / 2.0, badge_w, 24.0), "google.com", 11.0);
    p.separator_h(panel.x, panel.y + INPUT_H, panel.width);

    // Suggestions.
    let mut y = panel.y + INPUT_H + 1.0;
    let shown = ui.omnibox_suggestions.len().min(MAX_SUGGESTIONS);
    if shown > 0 {
        y += 6.0;
        for (i, s) in ui.omnibox_suggestions.iter().take(MAX_SUGGESTIONS).enumerate() {
            let row = r(panel.x + 6.0, y, panel.width - 12.0, ROW_H);
            let selected = i == ui.omnibox_selected;
            if selected {
                p.quad(row, pal.overlay_selected, 8.0);
            } else if p.is_hovered(&UiAction::SelectSuggestion(i)) {
                p.quad(row, pal.overlay_selected.with_alpha(0.6), 8.0);
            }
            let icon_color = if selected { pal.accent_bright } else { pal.text_muted };
            p.centered(r(row.x + 8.0, row.y, 28.0, row.height), icon_for(s.kind), 13.0, icon_color, FontWeight::SemiBold);
            let has_sec = s.secondary.is_some();
            let pw = if has_sec { row.width * 0.58 } else { row.width - 60.0 };
            p.label(
                r(row.x + 44.0, row.y, pw - 44.0, row.height),
                &truncate(&s.primary, ((pw - 44.0) / 7.5).max(4.0) as usize),
                14.0,
                pal.text_primary,
            );
            if let Some(sec) = &s.secondary {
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
        y += 6.0;
        p.separator_h(panel.x, y - 1.0, panel.width);
    }

    // Pied de page : raccourcis clavier.
    let fy = panel.y + panel.height - FOOTER_H;
    let mut x = panel.x + 16.0;
    for (key, label, kw) in [("↵", "Rechercher", 24.0), ("↑↓", "Naviguer", 30.0), ("Tab", "Compléter", 34.0)] {
        p.badge(r(x, fy + 8.0, kw, 20.0), key, 10.5);
        x += kw + 6.0;
        p.label(r(x, fy, 80.0, FOOTER_H), label, 11.5, pal.text_muted);
        x += 80.0;
    }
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
