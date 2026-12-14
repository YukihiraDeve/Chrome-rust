//! Pages internes (`NewTab`, `Memory`, `Settings`, `History`, `Bookmarks`, `Passwords`, `Downloads`, `Extensions`) et Mode Lecture, dessinées dans `content_rect`.

use imagine_core::{
    DownloadStatus, EngineKind, InternalPage, Lifecycle, MemoryPressure, ResolvedTheme, TabMeta,
};
use imagine_engine::{ReaderBlock, ReaderDocument, Rect};
use imagine_gpu::{Color, FontWeight, ImageId, ImageQuad, Quad, TextAlign, TextSpan};
use imagine_platform::format_bytes;

use crate::draw::{approx_text_width, r, short_host, truncate, Painter};
use crate::layout::{FrameOutput, RenderInput};
use crate::state::UiAction;
use crate::{bookmarks_page, settings_page};

pub(crate) fn draw_page(
    p: &mut Painter,
    input: &RenderInput<'_>,
    tab: &TabMeta,
    rc: Rect,
    out: &mut FrameOutput,
) {
    match tab.engine {
        EngineKind::Native => match InternalPage::from_url(&tab.url) {
            Some(InternalPage::Memory) => draw_memory(p, input, rc),
            Some(InternalPage::Settings) => draw_settings(p, input, rc, out),
            Some(InternalPage::History) => draw_history(p, input, rc),
            Some(InternalPage::Bookmarks) => bookmarks_page::draw(p, input, rc, out),
            Some(InternalPage::Passwords) => draw_passwords(p, input, rc),
            Some(InternalPage::Downloads) => draw_downloads(p, input, rc),
            Some(InternalPage::Extensions) => crate::extensions_page::draw(p, input, rc),
            Some(InternalPage::Import) => draw_import(p, input, rc),
            Some(InternalPage::SplitPicker) => draw_split_picker(p, input, tab, rc),
            _ => draw_newtab(p, input, rc, Some(tab.id) == input.browser.active_tab),
        },
        EngineKind::Reader => {
            let active = Some(tab.id) == input.browser.active_tab;
            let doc = input
                .pane_reader_docs
                .iter()
                .find(|&&(id, _)| id == tab.id)
                .map(|&(_, doc)| doc);
            let scroll = input
                .pane_reader_scrolls
                .iter()
                .find(|&&(id, _)| id == tab.id)
                .map(|&(_, scroll)| scroll);
            let doc = doc.or(if active { input.reader_doc } else { None });
            let scroll = scroll.unwrap_or(if active {
                input.ui.reader_scroll_y
            } else {
                0.0
            });
            draw_reader(p, doc, scroll, rc);
        }
        EngineKind::WebView => {}
    }
}

fn draw_split_picker(p: &mut Painter, input: &RenderInput<'_>, tab: &TabMeta, rc: Rect) {
    let pal = p.pal;
    let col = column(rc, 380.0);
    let top = rc.y + (rc.height * 0.05).clamp(8.0, 24.0);
    p.centered(
        r(col.x, top, col.width, 28.0),
        "Que voulez-vous ouvrir ici ?",
        16.0,
        pal.text_primary,
        FontWeight::SemiBold,
    );

    let field = r(col.x, top + 36.0, col.width, 36.0);
    p.push_quad(
        Quad::rounded(
            field.x,
            field.y,
            field.width,
            field.height,
            pal.surface_alt,
            18.0,
        )
        .with_border(pal.accent, 1.5),
    );
    if field.width >= 42.0 {
        p.magnifier(field.x + 14.0, field.y + 10.0, pal.text_muted);
        let label = "Rechercher un onglet ou saisir une adresse";
        let text = r(field.x + 38.0, field.y, field.width - 48.0, field.height);
        p.label(
            text,
            &fit_label(label, text.width, 12.0),
            12.0,
            pal.text_primary,
        );
    }
    p.hit(field, UiAction::SplitPickerFocusInput(tab.id));

    let list_y = field.y + field.height + 16.0;
    p.text_ex(
        r(col.x, list_y, col.width, 20.0),
        "Onglets ouverts",
        11.5,
        pal.text_secondary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    let group = input.browser.active_split_group();
    let candidates = input.browser.tabs.iter().filter(|other| {
        other.id != tab.id
            && !group.is_some_and(|group| group.panes.contains(&other.id))
            && InternalPage::from_url(&other.url) != Some(InternalPage::SplitPicker)
    });
    for (index, other) in candidates.enumerate() {
        let row = r(col.x, list_y + 22.0 + index as f32 * 36.0, col.width, 34.0);
        if row.y + row.height > rc.y + rc.height {
            break;
        }
        let action = UiAction::SplitPickerChooseTab {
            picker: tab.id,
            chosen: other.id,
        };
        if p.is_hovered(&action) {
            p.quad(row, pal.surface_hover, 7.0);
        }
        if row.width >= 32.0 {
            crate::layout::tab_icon(p, other, r(row.x + 8.0, row.y + 8.0, 18.0, 18.0));
        }
        let url = imagine_core::split_display_url(&other.url);
        let domain_w = if url.is_internal {
            0.0
        } else {
            (row.width * 0.36).min(144.0)
        };
        let title = crate::layout::tab_title(other);
        let title_rect = r(row.x + 33.0, row.y, row.width - 44.0 - domain_w, row.height);
        p.label(
            title_rect,
            &fit_label(&title, title_rect.width, 12.0),
            12.0,
            pal.text_primary,
        );
        let domain_rect = r(
            row.x + row.width - domain_w - 8.0,
            row.y,
            domain_w,
            row.height,
        );
        p.text_ex(
            domain_rect,
            &fit_label(&url.domain, domain_w, 11.0),
            11.0,
            pal.text_secondary,
            FontWeight::Regular,
            TextAlign::Right,
        );
        p.hit(row, action);
    }
}

// ───────────────────────────── Nouvel onglet ─────────────────────────────

const LOGO_GAP: f32 = 24.0;
const COMPACT_SHORTCUT_HEIGHT: f32 = 54.0;
const COMPACT_SHORTCUT_GAP: f32 = 6.0;

pub(crate) fn newtab_search_bar_rect(input: &RenderInput<'_>, rc: Rect) -> Option<Rect> {
    newtab_search_geometry(input, rc).map(|(bar, _)| bar)
}

fn newtab_search_geometry(input: &RenderInput<'_>, rc: Rect) -> Option<(Rect, Option<Rect>)> {
    if rc.width < 40.0 || rc.height < 30.0 {
        return None;
    }
    let cx = rc.x + rc.width / 2.0;
    let compact = rc.height < 220.0;
    let (top, bar_h) = if compact {
        let top = 4.0_f32.min(rc.height - 30.0);
        (top, 32.0_f32.min(rc.height - top))
    } else {
        ((rc.height * 0.2).max(24.0), 46.0)
    };
    let shortcut_space = if compact && show_newtab_shortcuts(input) {
        COMPACT_SHORTCUT_GAP + COMPACT_SHORTCUT_HEIGHT
    } else {
        0.0
    };
    let logo_size = 80.0_f32
        .min(rc.width)
        .min(rc.height - top - bar_h - LOGO_GAP - shortcut_space);
    let logo_y = rc.y + top;
    let logo = (logo_size >= 24.0).then(|| r(cx - logo_size / 2.0, logo_y, logo_size, logo_size));
    let bar_y = logo.map_or(logo_y, |_| logo_y + logo_size + LOGO_GAP);
    let bw = 560.0_f32.min(rc.width - 48.0).max(200.0).min(rc.width);
    Some((r(cx - bw / 2.0, bar_y, bw, bar_h), logo))
}

fn show_newtab_shortcuts(input: &RenderInput<'_>) -> bool {
    input.browser.settings.show_newtab_shortcuts && !crate::layout::uses_vertical_layout(input)
}

/// Dessine le badge du moteur et renvoie la zone de texte disponible.
pub(crate) fn newtab_search_text_rect(p: &mut Painter, bar: Rect, engine: &str) -> Rect {
    let badge_width = (approx_text_width(engine, 11.0) + 22.0).max(62.0);
    let badge_space = if bar.width >= badge_width + 56.0 {
        p.pill_badge(
            r(
                bar.x + bar.width - badge_width - 12.0,
                bar.y + (bar.height - 26.0) / 2.0,
                badge_width,
                26.0,
            ),
            engine,
            11.0,
        );
        badge_width + 20.0
    } else {
        8.0
    };
    r(
        bar.x + 38.0,
        bar.y,
        (bar.width - 38.0 - badge_space).max(0.0),
        bar.height,
    )
}

fn draw_newtab(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, active: bool) {
    let pal = p.pal;
    let settings = &input.browser.settings;
    if settings.newtab_tinted_bg {
        p.quad(rc, pal.newtab_tint_bg, 0.0);
    }
    let Some((bar, logo)) = newtab_search_geometry(input, rc) else {
        return;
    };
    if let Some(logo) = logo {
        p.list.images.push(ImageQuad {
            id: ImageId::Mascot,
            x: logo.x,
            y: logo.y,
            w: logo.width,
            h: logo.height,
            opacity: 1.0,
        });
    }

    if !(active && input.ui.omnibox_open && input.ui.omnibox_from_newtab) {
        p.push_quad(
            Quad::rounded(
                bar.x,
                bar.y,
                bar.width,
                bar.height,
                pal.surface_alt,
                bar.height / 2.0,
            )
            .with_border(pal.border, 1.0)
            .with_shadow(pal.shadow.with_alpha(pal.shadow.a * 0.35), 16.0, 4.0),
        );
        p.magnifier(
            bar.x + 14.0,
            bar.y + (bar.height - 15.0) / 2.0,
            pal.text_muted,
        );
        let engine = settings.search_engine.label();
        let field = newtab_search_text_rect(p, bar, engine);
        if field.width >= 8.0 {
            let label = truncate(
                &format!("Rechercher avec {engine} ou saisir une adresse"),
                (field.width / 7.5) as usize,
            );
            p.label(
                field,
                &label,
                crate::omnibox::NEWTAB_SEARCH_FONT,
                pal.text_muted,
            );
        }
    }
    p.hit(bar, UiAction::OpenNewTabSearch);

    let cx = rc.x + rc.width / 2.0;
    if show_newtab_shortcuts(input) {
        let compact = rc.height < 220.0;
        // Rangée de raccourcis + tuile « Ajouter ».
        let (tw, th, gap) = if compact {
            (32.0, COMPACT_SHORTCUT_HEIGHT, 12.0)
        } else {
            (56.0, 88.0, 24.0)
        };
        let norm = |url: &str| url.trim().to_lowercase().trim_end_matches('/').to_string();
        let mut seen: std::collections::HashSet<String> = input
            .browser
            .shortcuts
            .iter()
            .map(|s| norm(&s.url))
            .collect();
        let favorites: Vec<&imagine_core::Bookmark> =
            crate::menu::bookmarks_in(imagine_core::BOOKMARKS_BAR_FOLDER_ID, input.data.bookmarks)
                .filter(|b| seen.insert(norm(&b.url)))
                .collect();
        let shortcut_count = input.browser.shortcuts.len();
        let count = shortcut_count + favorites.len() + 1;
        let margin = if compact { 16.0 } else { 48.0 };
        let per_row = (((rc.width - margin + gap) / (tw + gap)).floor() as usize).max(1);
        let mut y = bar.y + bar.height + if compact { COMPACT_SHORTCUT_GAP } else { 40.0 };
        for start in (0..count).step_by(per_row) {
            if y + th > rc.y + rc.height {
                break;
            }
            let end = (start + per_row).min(count);
            let n = (end - start) as f32;
            let x0 = cx - (n * tw + (n - 1.0) * gap) / 2.0;
            for (col, idx) in (start..end).enumerate() {
                let tile = r(x0 + col as f32 * (tw + gap), y, tw, tw);
                let label = r(tile.x - gap / 2.0, tile.y + tw + 2.0, tw + gap, 20.0);
                if let Some(s) = input.browser.shortcuts.get(idx) {
                    let open = UiAction::OpenUrl(s.url.clone());
                    let rm = UiAction::RemoveShortcut(s.id.clone());
                    let hov = p.is_hovered(&open) || p.is_hovered(&rm);
                    let fill = if hov {
                        pal.surface_hover
                    } else {
                        pal.surface_alt
                    };
                    p.bordered(tile, fill, 14.0, pal.border);
                    p.centered(
                        tile,
                        &s.monogram,
                        18.0,
                        pal.text_secondary,
                        FontWeight::SemiBold,
                    );
                    let label_len = if compact { 7 } else { 12 };
                    p.centered(
                        label,
                        &truncate(&s.title, label_len),
                        12.0,
                        pal.text_secondary,
                        FontWeight::Medium,
                    );
                    p.hit(tile, open);
                    if hov {
                        p.icon_button(
                            r(tile.x + tw - 20.0, tile.y + 2.0, 18.0, 18.0),
                            "×",
                            pal.text_muted,
                            rm,
                        );
                    }
                } else if let Some(b) = favorites.get(idx - shortcut_count) {
                    let open = crate::menu::bookmark_action(b);
                    let fill = if p.is_hovered(&open) {
                        pal.surface_hover
                    } else {
                        pal.surface_alt
                    };
                    p.bordered(tile, fill, 14.0, pal.border);
                    let mono = imagine_core::extract_monogram(&b.url, &b.title);
                    p.centered(tile, &mono, 18.0, pal.text_secondary, FontWeight::SemiBold);
                    let label_len = if compact { 7 } else { 12 };
                    p.centered(
                        label,
                        &truncate(crate::menu::bookmark_label(b), label_len),
                        12.0,
                        pal.text_secondary,
                        FontWeight::Medium,
                    );
                    p.centered(
                        r(tile.x + tw - 16.0, tile.y + 2.0, 14.0, 14.0),
                        "★",
                        10.0,
                        pal.text_muted,
                        FontWeight::Regular,
                    );
                    p.hit(tile, open);
                } else {
                    p.push_quad(
                        Quad::rounded(
                            tile.x,
                            tile.y,
                            tile.width,
                            tile.height,
                            pal.surface_alt.with_alpha(0.0),
                            14.0,
                        )
                        .with_dashed_border(pal.border_strong, 1.5),
                    );
                    p.centered(tile, "+", 24.0, pal.text_secondary, FontWeight::Regular);
                    p.centered(
                        label,
                        "Ajouter",
                        12.0,
                        pal.text_secondary,
                        FontWeight::Medium,
                    );
                    p.hit(tile, UiAction::OpenAddShortcut);
                }
            }
            y += th + gap;
        }
    }

    if active && input.ui.add_shortcut_open {
        // Modale dans la couche overlay : aucun texte de la page ne traverse.
        let mut modal = Painter::new(
            imagine_gpu::Color::TRANSPARENT,
            pal,
            input.ui.hovered_action.clone(),
        );
        let scrim = imagine_gpu::Color::from_hex_alpha(
            0x000000,
            if input.theme == ResolvedTheme::Dark {
                0.30
            } else {
                0.08
            },
        );
        modal.quad(rc, scrim, 0.0);
        modal.hit(rc, UiAction::NoOp);
        let fw = 400.0_f32.min(rc.width - 16.0);
        let fh = 196.0;
        draw_add_form(
            &mut modal,
            input,
            r(
                cx - fw / 2.0,
                rc.y + ((rc.height - fh) / 2.0).max(8.0),
                fw,
                fh,
            ),
        );
        p.append_as_overlay(modal);
    }
}

fn draw_add_form(p: &mut Painter, input: &RenderInput<'_>, form: Rect) {
    let pal = p.pal;
    let ui = input.ui;
    p.push_quad(
        Quad::rounded(
            form.x,
            form.y,
            form.width,
            form.height,
            pal.overlay_bg,
            14.0,
        )
        .with_border(pal.border_strong, 1.0)
        .with_shadow(pal.shadow, 24.0, 8.0),
    );
    p.label(
        r(form.x + 20.0, form.y + 8.0, form.width - 40.0, 34.0),
        "+ Ajouter un raccourci",
        14.0,
        pal.text_primary,
    );
    let fields = [
        (
            "Titre",
            &ui.add_shortcut_title,
            false,
            UiAction::FocusAddShortcutTitle,
        ),
        (
            "URL",
            &ui.add_shortcut_url,
            true,
            UiAction::FocusAddShortcutUrl,
        ),
    ];
    for (i, (label, value, is_url, action)) in fields.into_iter().enumerate() {
        let f = r(
            form.x + 20.0,
            form.y + 46.0 + i as f32 * 44.0,
            form.width - 40.0,
            36.0,
        );
        let focused = ui.add_shortcut_focus_url == is_url;
        let bd = if focused {
            pal.accent_bright
        } else {
            pal.border
        };
        p.bordered(f, pal.surface_alt, 9.0, bd);
        let shown = if value.is_empty() {
            label.to_string()
        } else if focused {
            format!("{value}|")
        } else {
            value.clone()
        };
        let c = if value.is_empty() {
            pal.text_muted
        } else {
            pal.text_primary
        };
        p.label(
            r(f.x + 12.0, f.y, f.width - 24.0, f.height),
            &shown,
            13.0,
            c,
        );
        p.hit(f, action);
    }
    let by = form.y + form.height - 50.0;
    let cancel = r(
        form.x + form.width - 20.0 - 96.0 - 8.0 - 84.0,
        by,
        84.0,
        34.0,
    );
    let ok = r(form.x + form.width - 20.0 - 96.0, by, 96.0, 34.0);
    p.bordered(cancel, pal.surface_alt, 9.0, pal.border);
    p.centered(
        cancel,
        "Annuler",
        13.0,
        pal.text_secondary,
        FontWeight::Medium,
    );
    p.hit(cancel, UiAction::CancelAddShortcut);
    p.quad(ok, pal.accent, 9.0);
    p.centered(ok, "Ajouter", 13.0, pal.on_accent, FontWeight::SemiBold);
    p.hit(ok, UiAction::SubmitAddShortcut);
}

// ───────────────────────────── Mémoire ─────────────────────────────

fn lifecycle_label(l: Lifecycle) -> &'static str {
    match l {
        Lifecycle::Live => "Actif",
        Lifecycle::Lazy | Lifecycle::Throttled => "Veille",
        Lifecycle::Hibernated => "Hiberné",
    }
}

fn engine_label(e: EngineKind) -> &'static str {
    match e {
        EngineKind::Native => "Native",
        EngineKind::Reader => "Reader",
        EngineKind::WebView => "WebView",
    }
}

/// Libellé du badge de protection des pages sensibles (paiement, administration, connexion…).
const SENSITIVE_BADGE: &str = "Sensible";

fn protection_badges(t: &TabMeta, sensitive: bool) -> Vec<&'static str> {
    let pr = &t.protection;
    [
        (sensitive, SENSITIVE_BADGE),
        (pr.audio_playing, "Audio"),
        (pr.media_capture, "Capture"),
        (pr.downloading, "Téléchargement"),
        (pr.form_dirty, "Formulaire"),
        (pr.pinned, "Épinglé"),
    ]
    .into_iter()
    .filter_map(|(on, l)| on.then_some(l))
    .collect()
}

/// Place les badges dans `[x, x + width]` sur une ou deux lignes (cellule de 48 px) : aucun badge
/// ne déborde de la colonne ; ceux qui ne tiennent même pas sur la 2ᵉ ligne sont omis.
pub(crate) fn badge_slots(
    badges: &[&'static str],
    x: f32,
    width: f32,
    y: f32,
) -> Vec<(&'static str, Rect)> {
    const GAP: f32 = 4.0;
    let sizes: Vec<f32> = badges
        .iter()
        .map(|b| (approx_text_width(b, 10.5) + 14.0).min(width.max(0.0)))
        .collect();
    let total: f32 = sizes.iter().sum::<f32>() + GAP * badges.len().saturating_sub(1) as f32;
    let two_lines = total > width;
    let mut out = Vec::with_capacity(badges.len());
    let (mut line, mut bx) = (0usize, x);
    for (b, bw) in badges.iter().zip(sizes) {
        if bx > x && bx + bw > x + width {
            line += 1;
            bx = x;
        }
        if line > 1 {
            break;
        }
        let by = if two_lines {
            y + 4.0 + 22.0 * line as f32
        } else {
            y + 14.0
        };
        out.push((*b, r(bx, by, bw, 20.0)));
        bx += bw + GAP;
    }
    out
}

fn column(rc: Rect, max_w: f32) -> Rect {
    let w = max_w.min(rc.width - 48.0).max(100.0).min(rc.width);
    r(
        rc.x + (rc.width - w) / 2.0,
        rc.y + 28.0,
        w,
        rc.height - 28.0,
    )
}

fn draw_memory(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let col = column(rc, 960.0);
    p.text_ex(
        r(col.x, col.y, col.width, 34.0),
        "Moniteur Mémoire — Imagine",
        22.0,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    let free = r(col.x + col.width - 130.0, col.y + 34.0, 130.0, 30.0);
    let eco = r(free.x - 8.0 - 130.0, free.y, 130.0, free.height);
    let eco_action = UiAction::ToggleEcoMode;
    if input.browser.settings.memory_policy.max_live_webviews <= 1 {
        p.quad(eco, pal.accent, 15.0);
        p.centered(
            eco,
            "Mode Éco : ON",
            12.5,
            pal.on_accent,
            FontWeight::SemiBold,
        );
    } else {
        let fill = if p.is_hovered(&eco_action) {
            pal.surface_hover
        } else {
            pal.surface_alt
        };
        p.bordered(eco, fill, 15.0, pal.border);
        p.centered(
            eco,
            "Mode Éco : OFF",
            12.5,
            pal.text_secondary,
            FontWeight::SemiBold,
        );
    }
    p.hit(eco, eco_action);
    let free_action = UiAction::HibernateAllBackground;
    let free_fill = if p.is_hovered(&free_action) {
        pal.accent_bright
    } else {
        pal.accent
    };
    p.quad(free, free_fill, 15.0);
    p.centered(
        free,
        "Libérer RAM",
        12.5,
        pal.on_accent,
        FontWeight::SemiBold,
    );
    p.hit(free, free_action);
    let m = &input.memory;
    p.label(
        r(col.x, free.y, eco.x - col.x - 8.0, free.height),
        &format!("Mesure : {}", m.metric_name),
        12.5,
        pal.text_muted,
    );

    let pressure = match m.pressure {
        MemoryPressure::Normal => "Normale",
        MemoryPressure::Warning => "Élevée",
        MemoryPressure::Critical => "Critique",
    };
    let kpis = [
        ("RAM Totale", format_bytes(m.total_bytes)),
        ("App", format_bytes(m.app_bytes)),
        (
            "Sous-processus Web",
            format!(
                "{} ({})",
                format_bytes(m.web_subprocesses_bytes),
                m.subprocess_count
            ),
        ),
        ("Pression OS", pressure.to_string()),
    ];
    let gap = 12.0;
    let kw = (col.width - 3.0 * gap) / 4.0;
    let ky = col.y + 68.0;
    for (i, (label, value)) in kpis.iter().enumerate() {
        let c = r(col.x + i as f32 * (kw + gap), ky, kw, 78.0);
        p.bordered(c, pal.surface, 12.0, pal.border);
        p.label(
            r(c.x + 16.0, c.y + 10.0, c.width - 32.0, 22.0),
            label,
            12.0,
            pal.text_muted,
        );
        p.text_ex(
            r(c.x + 16.0, c.y + 34.0, c.width - 32.0, 34.0),
            value,
            19.0,
            pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Left,
        );
    }

    // Tableau des onglets.
    let ty = ky + 78.0 + 24.0;
    let hdr = r(col.x, ty, col.width, 32.0);
    let cols = column_xs(col);
    for (x, w, name) in [
        (cols[0], cols[1] - cols[0], "Onglet"),
        (cols[1], cols[2] - cols[1], "Moteur"),
        (cols[2], cols[3] - cols[2], "État"),
        (cols[3], cols[4] - cols[3], "Protection"),
        (cols[4], cols[5] - cols[4], "RAM"),
    ] {
        p.label(r(x, hdr.y, w, hdr.height), name, 11.5, pal.text_muted);
    }
    p.separator_h(col.x, hdr.y + hdr.height, col.width);
    let mut y = hdr.y + hdr.height + 4.0;
    for t in &input.browser.tabs {
        if y + 48.0 > rc.y + rc.height {
            break;
        }
        let row = r(col.x, y, col.width, 48.0);
        let title = if t.title.is_empty() {
            t.url.as_str()
        } else {
            t.title.as_str()
        };
        let active = input.browser.active_tab == Some(t.id);
        if active {
            p.quad(row, pal.surface, 8.0);
        }
        let w0 = cols[1] - cols[0] - 8.0;
        p.label(
            r(cols[0] + 10.0, y, w0, 48.0),
            &truncate(title, (w0 / 7.0) as usize),
            13.0,
            pal.text_primary,
        );
        p.label(
            r(cols[1], y, cols[2] - cols[1], 48.0),
            engine_label(t.engine),
            12.5,
            pal.text_secondary,
        );
        p.label(
            r(cols[2], y, cols[3] - cols[2], 48.0),
            lifecycle_label(t.lifecycle),
            12.5,
            pal.text_secondary,
        );
        let sensitive = t.is_sensitive_page();
        let badges = protection_badges(t, sensitive);
        for (b, slot) in badge_slots(&badges, cols[3], cols[4] - cols[3] - 4.0, y) {
            p.badge(slot, b, 10.5);
        }
        p.label(
            r(cols[4], y, cols[5] - cols[4], 48.0),
            &format_bytes(t.approx_ram_bytes),
            12.5,
            pal.text_secondary,
        );
        // Actions.
        let pin = r(cols[5], y + 9.0, 84.0, 30.0);
        p.bordered(pin, pal.surface_alt, 8.0, pal.border);
        let pin_label = if t.protection.pinned {
            "Désépingler"
        } else {
            "Épingler"
        };
        p.centered(pin, pin_label, 11.5, pal.text_secondary, FontWeight::Medium);
        p.hit(pin, UiAction::TogglePinTab(t.id));
        let hib = r(cols[5] + 90.0, y + 9.0, 78.0, 30.0);
        // Une page sensible n'est jamais hibernée : action désactivée et libellé explicite.
        let can = t.engine != EngineKind::Native
            && !active
            && !sensitive
            && t.lifecycle != Lifecycle::Hibernated;
        p.bordered(hib, pal.surface_alt, 8.0, pal.border);
        let c = if can {
            pal.text_secondary
        } else {
            pal.text_muted.with_alpha(0.5)
        };
        let hib_label = if sensitive { "Protégée" } else { "Hiberner" };
        p.centered(hib, hib_label, 11.5, c, FontWeight::Medium);
        if can {
            p.hit(hib, UiAction::HibernateTab(t.id));
        }
        p.separator_h(col.x, y + 47.0, col.width);
        y += 48.0;
    }
}

/// Positions x des colonnes du tableau (6 bornes).
fn column_xs(col: Rect) -> [f32; 6] {
    let actions = 176.0;
    let rest = (col.width - actions).max(300.0);
    [
        col.x,
        col.x + rest * 0.30,
        col.x + rest * 0.42,
        col.x + rest * 0.54,
        col.x + rest * 0.88,
        col.x + col.width - actions,
    ]
}

// ───────────────────────────── Pages à navigation latérale ─────────────────────────────

const PAGE_NAV_W: f32 = 230.0;
pub(crate) const PAGE_NAV_BREAKPOINT: f32 = 620.0;

pub use settings_page::settings_scroll_limit;

fn draw_settings(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, out: &mut FrameOutput) {
    settings_page::draw(p, input, rc, out);
}

pub(crate) fn split_page(rc: Rect, top_nav_height: f32) -> (Rect, Rect) {
    if rc.width < PAGE_NAV_BREAKPOINT {
        let height = top_nav_height.min(rc.height);
        (
            r(rc.x, rc.y, rc.width, height),
            r(rc.x, rc.y + height, rc.width, rc.height - height),
        )
    } else {
        (
            r(rc.x, rc.y, PAGE_NAV_W, rc.height),
            r(rc.x + PAGE_NAV_W, rc.y, rc.width - PAGE_NAV_W, rc.height),
        )
    }
}

pub(crate) fn inset_x(rc: Rect, padding: f32) -> Rect {
    let pad = padding.min(rc.width / 4.0);
    r(rc.x + pad, rc.y, rc.width - 2.0 * pad, rc.height)
}

pub(crate) fn fit_label(label: &str, width: f32, size: f32) -> String {
    truncate(label, (width / (size * 0.53)) as usize)
}

pub(crate) fn text_field(
    p: &mut Painter,
    rc: Rect,
    value: &str,
    placeholder: &str,
    focused: bool,
    action: UiAction,
) {
    draw_field(p, rc, value, placeholder, focused, None);
    p.hit(rc, action);
}

pub(crate) fn search_field(
    p: &mut Painter,
    rc: Rect,
    value: &str,
    placeholder: &str,
    focused: bool,
    shortcut: &str,
) {
    draw_field(p, rc, value, placeholder, focused, Some(shortcut));
}

fn draw_field(
    p: &mut Painter,
    rc: Rect,
    value: &str,
    placeholder: &str,
    focused: bool,
    search: Option<&str>,
) {
    let pal = p.pal;
    let border = if focused { pal.accent } else { pal.border };
    p.bordered(rc, pal.surface_alt, 8.0, border);
    let mut field = inset_x(rc, 12.0);
    if search.is_some() && field.width >= 24.0 && field.height >= 18.0 {
        p.magnifier(field.x, rc.y + (rc.height - 14.0) / 2.0, pal.text_secondary);
        field = r(field.x + 23.0, field.y, field.width - 23.0, field.height);
    }
    if let Some(shortcut) = search.filter(|s| !s.is_empty() && field.width >= 102.0) {
        let width = if shortcut == "⌘F" { 28.0 } else { 42.0 };
        p.badge(
            r(
                field.x + field.width - width,
                rc.y + (rc.height - 18.0) / 2.0,
                width,
                18.0,
            ),
            shortcut,
            10.0,
        );
        field.width -= width + 9.0;
    }
    let (text, color) = if value.is_empty() {
        (placeholder, pal.text_secondary)
    } else {
        (value, pal.text_primary)
    };
    p.label(field, text, 12.0, color);
}

/// Découpe la scène et ses zones de clic au rectangle de défilement.
pub(crate) fn append_page_view(p: &mut Painter, content: Painter, view: Rect) {
    let list = content.list;
    let layers = [
        (
            list.quads,
            list.images,
            list.texts,
            &mut p.list.quads,
            &mut p.list.images,
            &mut p.list.texts,
        ),
        (
            list.overlay_quads,
            list.overlay_images,
            list.overlay_texts,
            &mut p.list.overlay_quads,
            &mut p.list.overlay_images,
            &mut p.list.overlay_texts,
        ),
    ];
    for (quads, images, texts, out_quads, out_images, out_texts) in layers {
        for mut quad in quads {
            let bounds = r(quad.x, quad.y, quad.width, quad.height);
            let visible = page_intersection(bounds, view);
            if visible.width > 0.0 && visible.height > 0.0 {
                quad.x = visible.x;
                quad.y = visible.y;
                quad.width = visible.width;
                quad.height = visible.height;
                if quad.shadow_color.a > 0.0 {
                    let room = (visible.x - view.x)
                        .min(view.x + view.width - visible.x - visible.width)
                        .min(visible.y + quad.shadow_offset_y - view.y)
                        .min(
                            view.y + view.height
                                - visible.y
                                - visible.height
                                - quad.shadow_offset_y,
                        );
                    if room < 1.0 {
                        quad.shadow_color = Color::TRANSPARENT;
                    } else {
                        quad.shadow_blur = quad.shadow_blur.min(2.0 * room);
                    }
                }
                out_quads.push(quad);
            }
        }
        // Les images n'ont pas de coordonnées de texture ajustables.
        out_images.extend(images.into_iter().filter(|image| {
            image.x >= view.x
                && image.x + image.w <= view.x + view.width
                && image.y >= view.y
                && image.y + image.h <= view.y + view.height
        }));
        for mut text in texts {
            if text.x >= view.x
                && text.y >= view.y
                && text.y + text.max_height <= view.y + view.height
            {
                text.max_width = text.max_width.min(view.x + view.width - text.x);
                if text.max_width > 0.0 {
                    out_texts.push(text);
                }
            }
        }
    }
    for hit in content.hits {
        let visible = page_intersection(hit.rect, view);
        if visible.width > 0.0 && visible.height > 0.0 {
            p.hit(visible, hit.action);
        }
    }
}

pub(crate) fn page_intersection(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    r(
        x,
        y,
        (a.x + a.width).min(b.x + b.width) - x,
        (a.y + a.height).min(b.y + b.height) - y,
    )
}

pub(crate) fn page_painter(p: &Painter, input: &RenderInput<'_>) -> Painter {
    Painter::new(Color::TRANSPARENT, p.pal, input.ui.hovered_action.clone())
}

pub(crate) fn bookmark_outline(p: &mut Painter, rc: Rect, color: Color) {
    let x = rc.x + (rc.width - 10.0) / 2.0;
    let y = rc.y + (rc.height - 15.0) / 2.0;
    p.quad(r(x + 1.0, y, 8.0, 1.4), color, 0.6);
    for edge in [x, x + 8.6] {
        p.quad(r(edge, y + 0.6, 1.4, 13.8), color, 0.6);
    }
    for i in 0..3 {
        let inset = i as f32 * 1.55;
        p.quad(r(x + inset, y + 13.2 - inset, 2.2, 1.6), color, 0.5);
        p.quad(r(x + 7.8 - inset, y + 13.2 - inset, 2.2, 1.6), color, 0.5);
    }
}

pub(crate) fn search_key(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'ç' => 'c',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            _ => c,
        })
        .collect()
}

// ───────────────────────────── Historique / Favoris / Mots de passe / Téléchargements ─────────────────────────────

const LIST_ROW_H: f32 = 46.0;
const LIST_ROW_STEP: f32 = 50.0;

/// Titre de page (+ sous-titre optionnel) ; renvoie le `y` de fin d'en-tête.
fn page_header(p: &mut Painter, col: Rect, title: &str, subtitle: Option<&str>) {
    let pal = p.pal;
    p.text_ex(
        r(col.x, col.y, col.width, 34.0),
        title,
        22.0,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    if let Some(s) = subtitle {
        p.label(
            r(col.x, col.y + 34.0, col.width, 20.0),
            s,
            12.5,
            pal.text_muted,
        );
    }
}

fn empty_message(p: &mut Painter, col: Rect, top: f32, msg: &str) {
    let c = p.pal.text_muted;
    p.centered(
        r(col.x, top + 40.0, col.width, 30.0),
        msg,
        13.5,
        c,
        FontWeight::Medium,
    );
}

/// Cadre d'une ligne de liste (survol selon `hover_action`).
fn list_row(p: &mut Painter, row: Rect, hover_action: &UiAction) {
    let pal = p.pal;
    let fill = if p.is_hovered(hover_action) {
        pal.surface_hover
    } else {
        pal.surface
    };
    p.bordered(row, fill, 9.0, pal.border);
}

/// Bouton texte compact (bordure fine, rayon 8).
pub(crate) fn small_button(p: &mut Painter, rc: Rect, label: &str, action: UiAction) {
    let pal = p.pal;
    let fill = if p.is_hovered(&action) {
        pal.surface_hover
    } else {
        pal.surface_alt
    };
    p.bordered(rc, fill, 8.0, pal.border);
    p.centered(rc, label, 12.0, pal.text_secondary, FontWeight::Medium);
    p.hit(rc, action);
}

/// Itère les lignes visibles d'une liste scrollable ; `f(painter, index, row_rect)`.
#[allow(clippy::too_many_arguments)]
fn scroll_rows(
    p: &mut Painter,
    input: &RenderInput<'_>,
    rc: Rect,
    col: Rect,
    top: f32,
    n: usize,
    step: f32,
    row_h: f32,
    mut f: impl FnMut(&mut Painter, usize, Rect),
) {
    let bottom = rc.y + rc.height;
    for i in 0..n {
        let y = top + i as f32 * step - input.ui.page_scroll_y;
        if y < top - 0.5 || y + row_h > bottom {
            continue;
        }
        f(p, i, r(col.x, y, col.width, row_h));
    }
}

fn draw_history(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let ui = input.ui;
    let col = column(rc, 760.0);
    page_header(p, col, "Historique", None);
    small_button(
        p,
        r(col.x + col.width - 104.0, col.y + 2.0, 104.0, 30.0),
        "Tout effacer",
        UiAction::ClearHistory,
    );

    let field = r(col.x, col.y + 44.0, col.width, 36.0);
    let bd = if ui.history_search_focused {
        pal.accent_bright
    } else {
        pal.border
    };
    p.bordered(field, pal.surface_alt, 18.0, bd);
    p.magnifier(field.x + 16.0, field.y + 10.0, pal.text_muted);
    let (text, color) = if ui.history_search.is_empty() {
        ("Rechercher dans l'historique".to_string(), pal.text_muted)
    } else if ui.history_search_focused {
        (format!("{}|", ui.history_search), pal.text_primary)
    } else {
        (ui.history_search.clone(), pal.text_primary)
    };
    p.label(
        r(field.x + 42.0, field.y, field.width - 58.0, field.height),
        &text,
        13.0,
        color,
    );
    p.hit(field, UiAction::FocusHistorySearch);

    let q = ui.history_search.to_lowercase();
    let entries: Vec<_> = input
        .data
        .history
        .iter()
        .filter(|e| {
            q.is_empty() || e.title.to_lowercase().contains(&q) || e.url.to_lowercase().contains(&q)
        })
        .collect();
    let top = field.y + field.height + 16.0;
    if entries.is_empty() {
        empty_message(p, col, top, "Aucun historique trouvé");
        return;
    }
    scroll_rows(
        p,
        input,
        rc,
        col,
        top,
        entries.len(),
        LIST_ROW_STEP,
        LIST_ROW_H,
        |p, i, row| {
            let e = entries[i];
            list_row(p, row, &UiAction::OpenUrl(e.url.clone()));
            p.hit(row, UiAction::OpenUrl(e.url.clone()));
            let title = if e.title.is_empty() {
                short_host(&e.url)
            } else {
                e.title.clone()
            };
            let tw = row.width - 14.0 - 48.0;
            p.label(
                r(row.x + 14.0, row.y + 5.0, tw, 20.0),
                &truncate(&title, (tw / 7.0) as usize),
                13.0,
                pal.text_primary,
            );
            let visits = if e.visit_count == 1 {
                "1 visite".to_string()
            } else {
                format!("{} visites", e.visit_count)
            };
            p.label(
                r(row.x + 14.0, row.y + 24.0, tw, 16.0),
                &format!("{} · {}", short_host(&e.url), visits),
                11.5,
                pal.text_muted,
            );
            p.icon_button(
                r(row.x + row.width - 38.0, row.y + 9.0, 28.0, 28.0),
                "×",
                pal.text_muted,
                UiAction::DeleteHistoryEntry(e.id),
            );
        },
    );
}

fn draw_passwords(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let ui = input.ui;
    let col = column(rc, 780.0);
    page_header(p, col, "Mots de passe", None);
    let add = r(col.x + col.width - 104.0, col.y + 2.0, 104.0, 30.0);
    p.quad(add, pal.accent, 8.0);
    p.centered(add, "+ Ajouter", 12.5, pal.on_accent, FontWeight::SemiBold);
    p.hit(add, UiAction::OpenAddPassword);
    p.pill_badge(
        r(add.x - 12.0 - 208.0, col.y + 6.0, 208.0, 22.0),
        "Chiffrés · ChaCha20-Poly1305",
        11.0,
    );

    // Barre d'actions : import CSV, synchronisation et import du coffre du système.
    let vault = input.data.os_vault_name;
    let sync_on = input.browser.settings.sync_os_keychain;
    let sync_label = format!(
        "Sync {vault} : {}",
        if sync_on { "Activée" } else { "Désactivée" }
    );
    let import_label = format!("Importer {vault}");
    let mut bx = col.x;
    for (label, action) in [
        ("Importer CSV".to_string(), UiAction::ImportPasswordsCsv),
        (sync_label, UiAction::ToggleOsKeychainSync),
        (import_label, UiAction::ImportFromOsKeychain),
    ] {
        let bw = (approx_text_width(&label, 12.0) + 28.0).min((col.x + col.width - bx).max(60.0));
        small_button(
            p,
            r(bx, col.y + 40.0, bw, 28.0),
            &truncate(&label, (bw / 6.5) as usize),
            action,
        );
        bx += bw + 8.0;
    }

    let items = input.data.passwords;
    let top = col.y + 84.0;
    if items.is_empty() {
        empty_message(p, col, top, "Aucun mot de passe enregistré");
    }
    scroll_rows(
        p,
        input,
        rc,
        col,
        top,
        items.len(),
        LIST_ROW_STEP,
        LIST_ROW_H,
        |p, i, row| {
            let it = &items[i];
            p.bordered(row, pal.surface, 9.0, pal.border);
            p.label(
                r(row.x + 14.0, row.y + 5.0, 230.0, 20.0),
                &truncate(&short_host(&it.origin), 30),
                13.0,
                pal.text_primary,
            );
            p.label(
                r(row.x + 14.0, row.y + 24.0, 230.0, 16.0),
                &truncate(&it.username, 32),
                11.5,
                pal.text_muted,
            );
            let shown = match &ui.revealed_password {
                Some((id, secret)) if *id == it.id => secret.clone(),
                _ => "••••••••••••".to_string(),
            };
            let revealed = matches!(&ui.revealed_password, Some((id, _)) if *id == it.id);
            p.label(
                r(row.x + 260.0, row.y, 180.0, row.height),
                &truncate(&shown, 24),
                13.0,
                pal.text_secondary,
            );
            let bx = row.x + row.width - 38.0;
            p.icon_button(
                r(bx, row.y + 9.0, 28.0, 28.0),
                "×",
                pal.text_muted,
                UiAction::DeletePassword(it.id),
            );
            small_button(
                p,
                r(bx - 8.0 - 64.0, row.y + 8.0, 64.0, 30.0),
                "Copier",
                UiAction::CopyPassword(it.id),
            );
            small_button(
                p,
                r(bx - 16.0 - 64.0 - 76.0, row.y + 8.0, 76.0, 30.0),
                if revealed { "Masquer" } else { "Afficher" },
                UiAction::ToggleRevealPassword(it.id),
            );
        },
    );

    if ui.add_password_open {
        let mut modal = Painter::new(
            imagine_gpu::Color::TRANSPARENT,
            pal,
            ui.hovered_action.clone(),
        );
        let scrim = imagine_gpu::Color::from_hex_alpha(
            0x000000,
            if input.theme == ResolvedTheme::Dark {
                0.30
            } else {
                0.08
            },
        );
        modal.quad(rc, scrim, 0.0);
        modal.hit(rc, UiAction::NoOp);
        let fw = 420.0_f32.min(rc.width - 16.0);
        let fh = 292.0;
        let form = r(
            rc.x + (rc.width - fw) / 2.0,
            rc.y + ((rc.height - fh) / 2.0).max(8.0),
            fw,
            fh,
        );
        draw_add_password_form(&mut modal, input, form);
        p.append_as_overlay(modal);
    }
}

// ───────────────────────────── Import ─────────────────────────────

/// `true` si `rect` est entièrement dans la zone de contenu (les éléments partiellement
/// défilés ne sont pas dessinés pour ne jamais recouvrir la chrome).
fn fits(rc: Rect, rect: Rect) -> bool {
    rect.y >= rc.y - 0.5 && rect.y + rect.height <= rc.y + rc.height
}

pub(crate) fn accent_button(p: &mut Painter, rc: Rect, label: &str, action: UiAction) {
    let pal = p.pal;
    let fill = if p.is_hovered(&action) {
        pal.accent_bright
    } else {
        pal.accent
    };
    p.quad(rc, fill, 8.0);
    p.centered(rc, label, 12.5, pal.on_accent, FontWeight::SemiBold);
    p.hit(rc, action);
}

fn draw_import(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let col = column(rc, 780.0);
    let mut y = col.y - input.ui.page_scroll_y;

    let head = r(col.x, y, col.width, 34.0);
    if fits(rc, head) {
        p.text_ex(
            head,
            "Importer dans Imagine",
            22.0,
            pal.text_primary,
            FontWeight::Bold,
            TextAlign::Left,
        );
        p.label(
            r(col.x, y + 34.0, col.width, 20.0),
            "Navigateurs · Favoris HTML · Mots de passe CSV · Cookies",
            12.5,
            pal.text_muted,
        );
    }
    y += 70.0;

    if let Some(rep) = input.data.last_import_report {
        let warn_h = if rep.warnings.is_empty() { 0.0 } else { 20.0 };
        let banner = r(col.x, y, col.width, 46.0 + warn_h);
        if fits(rc, banner) {
            p.bordered(banner, pal.surface, 12.0, pal.accent_bright);
            let msg = format!(
                "Import {} : {} historiques, {} favoris, {} mots de passe, {} cookies",
                rep.source_label,
                rep.history_imported,
                rep.bookmarks_imported,
                rep.passwords_imported,
                rep.cookies_imported
            );
            let tw = banner.width - 32.0;
            p.text_ex(
                r(banner.x + 16.0, banner.y + 4.0, tw, 36.0),
                &truncate(&msg, (tw / 7.0) as usize),
                13.0,
                pal.text_primary,
                FontWeight::Medium,
                TextAlign::Left,
            );
            if !rep.warnings.is_empty() {
                let w = truncate(&rep.warnings.join(" · "), (tw / 6.5) as usize);
                p.label(
                    r(banner.x + 16.0, banner.y + 38.0, tw, 20.0),
                    &w,
                    11.5,
                    pal.text_muted,
                );
            }
        }
        y += banner.height + 18.0;
    }

    // Section 1 : navigateurs détectés.
    let title = r(col.x, y, col.width, 24.0);
    if fits(rc, title) {
        p.text_ex(
            title,
            "Navigateurs détectés",
            14.0,
            pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Left,
        );
    }
    y += 32.0;
    let detected = input.data.detected_browsers;
    if detected.is_empty() {
        let card = r(col.x, y, col.width, 56.0);
        if fits(rc, card) {
            p.bordered(card, pal.surface, 12.0, pal.border);
            p.centered(
                card,
                "Aucun profil de navigateur détecté automatiquement",
                13.0,
                pal.text_muted,
                FontWeight::Medium,
            );
        }
        y += 56.0 + 12.0;
    }
    for (i, b) in detected.iter().enumerate() {
        let card = r(col.x, y, col.width, 60.0);
        y += 68.0;
        if !fits(rc, card) {
            continue;
        }
        p.bordered(card, pal.surface, 12.0, pal.border);
        let name = if b.profile_name.is_empty() {
            b.source.label().to_string()
        } else {
            format!("{} · {}", b.source.label(), b.profile_name)
        };
        let status = match &b.note {
            Some(n) => n.clone(),
            None => {
                let parts: Vec<&str> =
                    [(b.has_history, "Historique"), (b.has_bookmarks, "Favoris")]
                        .into_iter()
                        .filter_map(|(on, l)| on.then_some(l))
                        .collect();
                if parts.is_empty() {
                    "Rien à importer".to_string()
                } else {
                    parts.join(" · ")
                }
            }
        };
        let tw = card.width - 32.0 - 110.0;
        p.label(
            r(card.x + 16.0, card.y + 8.0, tw, 22.0),
            &truncate(&name, (tw / 7.5) as usize),
            13.5,
            pal.text_primary,
        );
        p.label(
            r(card.x + 16.0, card.y + 31.0, tw, 20.0),
            &truncate(&status, (tw / 6.5) as usize),
            11.5,
            pal.text_muted,
        );
        accent_button(
            p,
            r(card.x + card.width - 16.0 - 90.0, card.y + 15.0, 90.0, 30.0),
            "Importer",
            UiAction::ImportBrowserProfile(i),
        );
    }

    // Section 2 : fichiers et coffre du système.
    y += 6.0;
    let title = r(col.x, y, col.width, 24.0);
    if fits(rc, title) {
        p.text_ex(
            title,
            "Fichiers & Trousseau système",
            14.0,
            pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Left,
        );
    }
    y += 32.0;
    let vault = input.data.os_vault_name;
    let cookies_desc = format!(
        "cookies.txt / .json · {} cookies stockés chiffrés",
        input.data.imported_cookies_count
    );
    let cards = [
        (
            "Google Password Manager".to_string(),
            "Ouvrir la page d'export officielle de votre compte Google".to_string(),
            "Ouvrir Google",
            UiAction::OpenGooglePasswordManager,
        ),
        (
            "Mots de passe (.csv)".to_string(),
            "Chrome, Safari, Arc, Edge, 1Password, Bitwarden".to_string(),
            "Choisir un CSV…",
            UiAction::ImportPasswordsCsv,
        ),
        (
            "Cookies".to_string(),
            cookies_desc,
            "Choisir un fichier…",
            UiAction::ImportCookiesFile,
        ),
        (
            "Favoris (.html)".to_string(),
            "Fichier de favoris exporté depuis un navigateur".to_string(),
            "Choisir un fichier…",
            UiAction::ImportBookmarksHtml,
        ),
        (
            vault.to_string(),
            "Identifiants enregistrés dans le coffre du système".to_string(),
            "Importer",
            UiAction::ImportFromOsKeychain,
        ),
    ];
    let compact = col.width < 360.0;
    let card_h = if compact { 86.0 } else { 60.0 };
    let padding = if compact { 8.0 } else { 16.0 };
    for (title, desc, button, action) in cards {
        let card = r(col.x, y, col.width, card_h);
        y += card.height + 8.0;
        let top = card.y.max(rc.y);
        let bottom = (card.y + card.height).min(rc.y + rc.height);
        if bottom <= top || card.width <= 2.0 * padding {
            continue;
        }
        p.bordered(
            r(card.x, top, card.width, bottom - top),
            pal.surface,
            12.0,
            pal.border,
        );
        let inner_w = card.width - 2.0 * padding;
        let text_w = inner_w - if compact { 0.0 } else { 160.0 };
        let label = r(card.x + padding, card.y + 8.0, text_w, 22.0);
        if fits(rc, label) {
            p.label(
                label,
                &truncate(&title, (text_w / 7.5) as usize),
                13.5,
                pal.text_primary,
            );
        }
        let description = r(label.x, card.y + 31.0, text_w, 20.0);
        if fits(rc, description) {
            p.label(
                description,
                &truncate(&desc, (text_w / 6.5) as usize),
                11.5,
                pal.text_muted,
            );
        }
        let bw = (if button == "Importer" {
            90.0_f32
        } else {
            140.0
        })
        .min(inner_w);
        let button_y = card.y + if compact { 51.0 } else { 15.0 };
        let button_rect = r(card.x + card.width - padding - bw, button_y, bw, 30.0);
        if fits(rc, button_rect) {
            accent_button(
                p,
                button_rect,
                &truncate(button, ((bw - 8.0) / 7.0) as usize),
                action,
            );
        }
    }
}

fn draw_add_password_form(p: &mut Painter, input: &RenderInput<'_>, form: Rect) {
    let pal = p.pal;
    let ui = input.ui;
    p.push_quad(
        Quad::rounded(
            form.x,
            form.y,
            form.width,
            form.height,
            pal.overlay_bg,
            14.0,
        )
        .with_border(pal.border_strong, 1.0)
        .with_shadow(pal.shadow, 24.0, 8.0),
    );
    p.hit(form, UiAction::NoOp);
    p.label(
        r(form.x + 20.0, form.y + 8.0, form.width - 40.0, 34.0),
        "+ Ajouter un mot de passe",
        14.0,
        pal.text_primary,
    );
    let masked = "•".repeat(ui.add_password_secret.chars().count());
    let fields = [
        ("Site https://...", ui.add_password_origin.clone()),
        ("Identifiant", ui.add_password_user.clone()),
        ("Mot de passe", masked),
    ];
    for (i, (placeholder, value)) in fields.into_iter().enumerate() {
        let f = r(
            form.x + 20.0,
            form.y + 46.0 + i as f32 * 48.0,
            form.width - 40.0,
            38.0,
        );
        let focused = ui.add_password_field as usize == i;
        let bd = if focused {
            pal.accent_bright
        } else {
            pal.border
        };
        p.bordered(f, pal.surface_alt, 9.0, bd);
        let shown = if value.is_empty() {
            placeholder.to_string()
        } else if focused {
            format!("{value}|")
        } else {
            value.clone()
        };
        let c = if value.is_empty() {
            pal.text_muted
        } else {
            pal.text_primary
        };
        p.label(
            r(f.x + 12.0, f.y, f.width - 24.0, f.height),
            &truncate(&shown, ((f.width - 24.0) / 7.5) as usize),
            13.0,
            c,
        );
        p.hit(f, UiAction::FocusAddPasswordField(i as u8));
    }
    let by = form.y + form.height - 50.0;
    let cancel = r(
        form.x + form.width - 20.0 - 110.0 - 8.0 - 84.0,
        by,
        84.0,
        34.0,
    );
    let ok = r(form.x + form.width - 20.0 - 110.0, by, 110.0, 34.0);
    p.bordered(cancel, pal.surface_alt, 9.0, pal.border);
    p.centered(
        cancel,
        "Annuler",
        13.0,
        pal.text_secondary,
        FontWeight::Medium,
    );
    p.hit(cancel, UiAction::CancelAddPassword);
    p.quad(ok, pal.accent, 9.0);
    p.centered(ok, "Enregistrer", 13.0, pal.on_accent, FontWeight::SemiBold);
    p.hit(ok, UiAction::SubmitAddPassword);
}

fn draw_downloads(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let col = column(rc, 760.0);
    let items = input.data.downloads;
    page_header(p, col, "Téléchargements", None);
    let top = col.y + 52.0;
    if items.is_empty() {
        empty_message(p, col, top, "Aucun téléchargement dans cette session");
        return;
    }
    scroll_rows(
        p,
        input,
        rc,
        col,
        top,
        items.len(),
        60.0,
        54.0,
        |p, i, row| {
            let d = &items[i];
            p.bordered(row, pal.surface, 9.0, pal.border);
            let tw = row.width - 28.0 - 170.0;
            p.label(
                r(row.x + 14.0, row.y + 6.0, tw, 20.0),
                &truncate(&d.filename, (tw / 7.0) as usize),
                13.0,
                pal.text_primary,
            );
            p.label(
                r(row.x + 14.0, row.y + 28.0, tw, 16.0),
                &truncate(&d.path, (tw / 6.0) as usize),
                11.5,
                pal.text_muted,
            );
            let (label, color) = match &d.status {
                DownloadStatus::InProgress => (
                    "En cours…".to_string(),
                    imagine_gpu::Color::from_hex(0xF59E0B),
                ),
                DownloadStatus::Completed => ("Terminé".to_string(), pal.text_secondary),
                DownloadStatus::Failed(e) => (
                    truncate(&format!("Échec : {e}"), 24),
                    imagine_gpu::Color::from_hex(0xEF4444),
                ),
            };
            p.text_ex(
                r(row.x + row.width - 14.0 - 160.0, row.y, 160.0, row.height),
                &label,
                12.5,
                color,
                FontWeight::Medium,
                TextAlign::Right,
            );
        },
    );
}

// ───────────────────────────── Mode Lecture ─────────────────────────────

const READER_BANNER_H: f32 = 44.0;

fn draw_reader(p: &mut Painter, doc: Option<&ReaderDocument>, scroll: f32, rc: Rect) {
    let pal = p.pal;
    let Some(doc) = doc else {
        p.centered(
            rc,
            "Chargement en Mode Lecture...",
            15.0,
            pal.text_secondary,
            FontWeight::Medium,
        );
        return;
    };
    let col_w = 720.0_f32.min(rc.width - 48.0).max(120.0).min(rc.width);
    let col_x = rc.x + (rc.width - col_w) / 2.0;
    let top = rc.y + READER_BANNER_H;
    let mut y = top + 24.0 - scroll;

    if !doc.title.is_empty() {
        let hh = text_height(&doc.title, 30.0, 38.0, col_w);
        reader_text(
            p,
            col_x,
            &mut y,
            col_w,
            hh,
            &doc.title,
            30.0,
            38.0,
            FontWeight::Bold,
            pal.text_primary,
            rc,
            top,
        );
        y += 6.0;
    }
    if let Some(b) = &doc.byline {
        reader_text(
            p,
            col_x,
            &mut y,
            col_w,
            20.0,
            b,
            13.0,
            20.0,
            FontWeight::Regular,
            pal.text_muted,
            rc,
            top,
        );
        y += 14.0;
    }
    for block in &doc.blocks {
        draw_block(p, block, col_x, &mut y, col_w, rc, top);
    }

    // Bandeau supérieur (dessiné en dernier : recouvre le contenu défilé).
    let banner = r(rc.x, rc.y, rc.width, READER_BANNER_H);
    p.quad(banner, pal.content_bg, 0.0);
    p.separator_h(rc.x, rc.y + READER_BANNER_H - 1.0, rc.width);
    let info = format!(
        "Mode Lecture · Rust pur · {} mots · {}",
        doc.word_count,
        format_bytes(doc.estimated_bytes as u64)
    );
    p.label(
        r(rc.x + 20.0, rc.y, rc.width - 220.0, READER_BANNER_H),
        &info,
        12.5,
        pal.text_secondary,
    );
    let btn = r(rc.x + rc.width - 176.0, rc.y + 8.0, 156.0, 28.0);
    p.bordered(btn, pal.surface_alt, 8.0, pal.border);
    p.centered(
        btn,
        "Ouvrir en WebView",
        12.0,
        pal.text_primary,
        FontWeight::Medium,
    );
    p.hit(btn, UiAction::ToggleReaderMode);
}

fn text_height(text: &str, size: f32, line_h: f32, width: f32) -> f32 {
    let cpl = (width / (size * 0.52)).max(1.0);
    let lines: usize = text
        .split('\n')
        .map(|l| ((l.chars().count() as f32 / cpl).ceil() as usize).max(1))
        .sum();
    lines as f32 * line_h
}

#[allow(clippy::too_many_arguments)]
fn reader_text(
    p: &mut Painter,
    x: f32,
    y: &mut f32,
    w: f32,
    h: f32,
    text: &str,
    size: f32,
    line_h: f32,
    weight: FontWeight,
    color: imagine_gpu::Color,
    rc: Rect,
    top: f32,
) {
    if *y + h >= top && *y <= rc.y + rc.height {
        p.list.push_text(
            TextSpan::new(x, *y, w, h, text, size, color)
                .with_weight(weight)
                .with_line_height(line_h)
                .multiline(),
        );
    }
    *y += h;
}

fn draw_block(
    p: &mut Painter,
    block: &ReaderBlock,
    x: f32,
    y: &mut f32,
    w: f32,
    rc: Rect,
    top: f32,
) {
    let pal = p.pal;
    match block {
        ReaderBlock::Heading { level, text } => {
            let (size, lh) = match level {
                1 => (26.0, 34.0),
                2 => (22.0, 30.0),
                _ => (18.0, 26.0),
            };
            *y += 12.0;
            let h = text_height(text, size, lh, w);
            reader_text(
                p,
                x,
                y,
                w,
                h,
                text,
                size,
                lh,
                FontWeight::Bold,
                pal.text_primary,
                rc,
                top,
            );
            *y += 6.0;
        }
        ReaderBlock::Paragraph(t) => {
            let h = text_height(t, 15.0, 24.0, w);
            reader_text(
                p,
                x,
                y,
                w,
                h,
                t,
                15.0,
                24.0,
                FontWeight::Regular,
                pal.text_primary,
                rc,
                top,
            );
            *y += 12.0;
        }
        ReaderBlock::Quote(t) => {
            let h = text_height(t, 15.0, 24.0, w - 24.0);
            if *y + h >= top && *y <= rc.y + rc.height {
                p.quad(r(x, *y, 3.0, h), pal.accent, 1.5);
            }
            reader_text(
                p,
                x + 20.0,
                y,
                w - 24.0,
                h,
                t,
                15.0,
                24.0,
                FontWeight::Regular,
                pal.text_secondary,
                rc,
                top,
            );
            *y += 12.0;
        }
        ReaderBlock::CodeBlock(t) => {
            let h = text_height(t, 13.0, 20.0, w - 24.0) + 20.0;
            if *y + h >= top && *y <= rc.y + rc.height {
                p.quad(r(x, *y, w, h), pal.surface_alt, 8.0);
                p.list.push_text(
                    TextSpan::new(
                        x + 12.0,
                        *y + 10.0,
                        w - 24.0,
                        h - 20.0,
                        t,
                        13.0,
                        pal.text_primary,
                    )
                    .with_line_height(20.0)
                    .multiline(),
                );
            }
            *y += h + 12.0;
        }
        ReaderBlock::ListItem(t) => {
            let h = text_height(t, 15.0, 24.0, w - 24.0);
            if *y + h >= top && *y <= rc.y + rc.height {
                p.quad(r(x + 6.0, *y + 10.0, 5.0, 5.0), pal.text_muted, 2.5);
            }
            reader_text(
                p,
                x + 24.0,
                y,
                w - 24.0,
                h,
                t,
                15.0,
                24.0,
                FontWeight::Regular,
                pal.text_primary,
                rc,
                top,
            );
            *y += 4.0;
        }
        ReaderBlock::Link { text, href } => {
            let label = if text.is_empty() { href } else { text };
            let h = text_height(label, 15.0, 24.0, w);
            if *y + h >= top && *y <= rc.y + rc.height {
                p.hit(r(x, *y, w, h), UiAction::OpenUrl(href.clone()));
            }
            reader_text(
                p,
                x,
                y,
                w,
                h,
                label,
                15.0,
                24.0,
                FontWeight::Medium,
                pal.accent_bright,
                rc,
                top,
            );
            *y += 8.0;
        }
    }
}
