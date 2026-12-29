//! Pages internes (`NewTab`, `Memory`, `Settings`, `History`, `Bookmarks`, `Passwords`, `Downloads`, `Extensions`) et Mode Lecture, dessinées dans `content_rect`.

use imagine_core::{
    DownloadItem, DownloadStatus, EngineKind, InternalPage, Lifecycle, MemoryPressure, TabMeta,
};
use imagine_engine::{ReaderBlock, ReaderDocument, Rect};
use imagine_gpu::{Color, FontWeight, ImageId, ImageQuad, Quad, TextAlign, TextSpan};
use imagine_platform::format_bytes;

use crate::components::{self, BadgeTone, ButtonSize, ButtonVariant, ControlState};
use crate::dialog;
use crate::draw::{approx_text_width, counted, r, short_host, truncate, Painter};
use crate::layout::{FrameOutput, RenderInput};
use crate::state::{HitBox, PlatformChrome, UiAction};
use crate::tokens::{ControlH, MaxWidth, Radius, Space, TypeScale};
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
            Some(InternalPage::Memory) => draw_memory(p, input, rc, out),
            Some(InternalPage::Settings) => draw_settings(p, input, rc, out),
            Some(InternalPage::History) => draw_history(p, input, rc, out),
            Some(InternalPage::Bookmarks) => bookmarks_page::draw(p, input, rc, out),
            Some(InternalPage::Passwords) => draw_passwords(p, input, rc, out),
            Some(InternalPage::Downloads) => draw_downloads(p, input, rc, out),
            Some(InternalPage::Extensions) => crate::extensions_page::draw(p, input, rc, out),
            Some(InternalPage::Import) => draw_import(p, input, rc, out),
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
            draw_reader(p, doc, scroll, rc, out);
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
        &fit_label("Que voulez-vous ouvrir ici ?", col.width, 16.0),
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
        &fit_label("Onglets ouverts", col.width, TypeScale::CAPTION.size),
        TypeScale::CAPTION.size,
        pal.text_secondary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    let group = input.browser.active_split_group();
    let candidates: Vec<_> = input
        .browser
        .tabs
        .iter()
        .filter(|other| {
            other.id != tab.id
                && !group.is_some_and(|group| group.panes.contains(&other.id))
                && InternalPage::from_url(&other.url) != Some(InternalPage::SplitPicker)
        })
        .collect();
    if candidates.is_empty() {
        if list_y + 46.0 <= rc.y + rc.height {
            let hint = "Aucun autre onglet ouvert · saisissez une adresse ci-dessus.";
            p.label(
                r(col.x, list_y + 24.0, col.width, 22.0),
                &fit_label(hint, col.width, 12.0),
                12.0,
                pal.text_muted,
            );
        }
        return;
    }
    for (index, other) in candidates.into_iter().enumerate() {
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
            &fit_label(&url.domain, domain_w, TypeScale::CAPTION.size),
            TypeScale::CAPTION.size,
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
const MEDIUM_SHORTCUT_HEIGHT: f32 = 74.0;
const MEDIUM_SHORTCUT_GAP: f32 = 16.0;

pub(crate) fn newtab_search_bar_rect(input: &RenderInput<'_>, rc: Rect) -> Option<Rect> {
    newtab_search_geometry(input, rc).map(|(bar, _)| bar)
}

fn newtab_search_geometry(input: &RenderInput<'_>, rc: Rect) -> Option<(Rect, Option<Rect>)> {
    if rc.width < 40.0 || rc.height < 30.0 {
        return None;
    }
    let cx = rc.x + rc.width / 2.0;
    let has_shortcuts = show_newtab_shortcuts(input);
    let compact = rc.height < 220.0;
    let medium = !compact && has_shortcuts && rc.height < 360.0;
    let (top, bar_h, shortcut_space) = if compact {
        let top = 4.0_f32.min(rc.height - 30.0);
        let space = if has_shortcuts {
            COMPACT_SHORTCUT_GAP + COMPACT_SHORTCUT_HEIGHT
        } else {
            0.0
        };
        (top, 32.0_f32.min(rc.height - top), space)
    } else if medium {
        let bar_h = 42.0;
        let space = MEDIUM_SHORTCUT_GAP + MEDIUM_SHORTCUT_HEIGHT;
        let slack = (rc.height - (80.0 + LOGO_GAP + bar_h + space)).max(0.0);
        ((slack * 0.45).clamp(12.0, 32.0), bar_h, space)
    } else {
        ((rc.height * 0.2).max(24.0), 46.0, 0.0)
    };
    let logo_size = 80.0_f32
        .min(rc.width)
        .min(rc.height - top - bar_h - LOGO_GAP - shortcut_space);
    let logo_y = rc.y + top;
    let logo = (logo_size >= 24.0).then(|| r(cx - logo_size / 2.0, logo_y, logo_size, logo_size));
    let bar_y = logo.map_or(logo_y, |_| logo_y + logo_size + LOGO_GAP);
    let bw = 560.0_f32
        .min(rc.width - 48.0)
        .max(200.0)
        .min(rc.width - 16.0);
    Some((r(cx - bw / 2.0, bar_y, bw, bar_h), logo))
}

fn show_newtab_shortcuts(input: &RenderInput<'_>) -> bool {
    input.browser.settings.show_newtab_shortcuts && !crate::layout::uses_vertical_layout(input)
}

/// Dessine le badge du moteur et renvoie la zone de texte disponible.
pub(crate) fn newtab_search_text_rect(p: &mut Painter, bar: Rect, engine: &str) -> Rect {
    let badge_width = (approx_text_width(engine, TypeScale::CAPTION.size) + 22.0).max(66.0);
    let badge_space = if bar.width >= badge_width + 56.0 {
        components::badge(
            p,
            r(
                bar.x + bar.width - badge_width - 12.0,
                bar.y + (bar.height - 24.0) / 2.0,
                badge_width,
                24.0,
            ),
            engine,
            BadgeTone::Info,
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
                &crate::omnibox::address_placeholder(input),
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
        let medium = !compact && rc.height < 360.0;
        // Rangée de raccourcis + tuile « Ajouter ».
        let (tw, th, gap, top_gap) = if compact {
            (32.0, COMPACT_SHORTCUT_HEIGHT, 12.0, COMPACT_SHORTCUT_GAP)
        } else if medium {
            (48.0, MEDIUM_SHORTCUT_HEIGHT, 18.0, MEDIUM_SHORTCUT_GAP)
        } else {
            (56.0, 88.0, 24.0, 40.0)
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
        let margin = if compact {
            16.0
        } else if medium {
            32.0
        } else {
            48.0
        };
        let grid_w = rc.width.min(MaxWidth::CONTENT);
        let per_row = (((grid_w - margin + gap) / (tw + gap)).floor() as usize).max(1);
        let mut y = bar.y + bar.height + top_gap;
        let avail_h = (rc.y + rc.height - y).max(0.0);
        let max_rows = if avail_h >= th {
            1 + ((avail_h - th) / (th + gap)).floor() as usize
        } else {
            0
        };
        let max_slots = max_rows * per_row;
        let visible_count = count.min(max_slots);
        let items_shown = visible_count.saturating_sub(1);
        for start in (0..visible_count).step_by(per_row) {
            if y + th > rc.y + rc.height {
                break;
            }
            let end = (start + per_row).min(visible_count);
            let n = (end - start) as f32;
            let x0 = cx - (n * tw + (n - 1.0) * gap) / 2.0;
            for (col, idx) in (start..end).enumerate() {
                let tile = r(x0 + col as f32 * (tw + gap), y, tw, tw);
                let label = r(tile.x - gap / 2.0, tile.y + tw + 2.0, tw + gap, 20.0);
                let label_len = if compact {
                    7
                } else if medium {
                    10
                } else {
                    12
                };
                if idx < items_shown {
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
                            TypeScale::CAPTION.size,
                            pal.text_muted,
                            FontWeight::Regular,
                        );
                        p.hit(tile, open);
                    }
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
        let ui = input.ui;
        dialog::draw_form(
            p,
            rc,
            dialog::Form {
                title: "Ajouter un raccourci",
                fields: vec![
                    dialog::FormField {
                        label: "Nom",
                        placeholder: "Nom du site",
                        value: &ui.add_shortcut_title,
                        focus: FieldFocus::new(
                            !ui.add_shortcut_focus_url
                                && ui.focused_action.as_ref().is_none_or(|a| {
                                    matches!(
                                        a,
                                        UiAction::FocusAddShortcutTitle
                                            | UiAction::FocusAddShortcutUrl
                                    )
                                }),
                            ui,
                        ),
                        action: UiAction::FocusAddShortcutTitle,
                    },
                    dialog::FormField {
                        label: "Adresse",
                        placeholder: "https://",
                        value: &ui.add_shortcut_url,
                        focus: FieldFocus::new(
                            ui.add_shortcut_focus_url
                                && ui.focused_action.as_ref().is_none_or(|a| {
                                    matches!(
                                        a,
                                        UiAction::FocusAddShortcutTitle
                                            | UiAction::FocusAddShortcutUrl
                                    )
                                }),
                            ui,
                        ),
                        action: UiAction::FocusAddShortcutUrl,
                    },
                ],
                cancel: UiAction::CancelAddShortcut,
                submit: ("Ajouter", UiAction::SubmitAddShortcut),
            },
            input.ui.motion.dialog,
        );
    }
}

// ───────────────────────────── Mémoire ─────────────────────────────

fn lifecycle_label(l: Lifecycle) -> &'static str {
    match l {
        Lifecycle::Live => "Actif",
        Lifecycle::Lazy => "Non chargé",
        Lifecycle::Throttled => "Ralenti",
        Lifecycle::Hibernated => "En veille",
    }
}

fn engine_label(e: EngineKind) -> &'static str {
    match e {
        EngineKind::Native => "Imagine",
        EngineKind::Reader => "Lecture",
        EngineKind::WebView => "Page Web",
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
        .map(|b| (approx_text_width(b, TypeScale::CAPTION.size) + 14.0).min(width.max(0.0)))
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
    let side = if rc.width < 360.0 {
        Space::LG
    } else {
        Space::XL
    };
    let w = max_w
        .min((rc.width - 2.0 * side).max(0.0))
        .max(100.0_f32.min(rc.width))
        .min(rc.width);
    r(
        rc.x + (rc.width - w) / 2.0,
        rc.y + 28.0,
        w,
        (rc.height - 28.0).max(0.0),
    )
}

fn draw_memory(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, out: &mut FrameOutput) {
    let pal = p.pal;
    let short = rc.height < 360.0;
    let mut col = column(rc, MaxWidth::WIDE);
    if short {
        let top = 12.0_f32.min(rc.height * 0.1);
        col.y = rc.y + top;
        col.height = (rc.height - top).max(0.0);
    }
    let title_h = if short { 28.0 } else { 34.0 };
    let title_size = if short || col.width < 340.0 {
        19.0
    } else {
        22.0
    };
    p.text_ex(
        r(col.x, col.y, col.width, title_h),
        &fit_label("Moniteur Mémoire", col.width, title_size),
        title_size,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    let m = &input.memory;
    let stacked_actions = col.width < 360.0;
    let btn_w = if stacked_actions {
        ((col.width - 8.0) * 0.5).clamp(40.0, 156.0)
    } else {
        156.0
    };
    let action_y = if stacked_actions {
        p.label(
            r(col.x, col.y + title_h, col.width, 20.0),
            &fit_label(&format!("Mesure : {}", m.metric_name), col.width, 12.0),
            12.0,
            pal.text_muted,
        );
        col.y + title_h + 22.0
    } else {
        col.y + title_h
    };
    let free = r(
        col.x + col.width - btn_w,
        action_y,
        btn_w,
        ControlH::COMPACT,
    );
    let eco = r(free.x - 8.0 - btn_w, free.y, btn_w, ControlH::COMPACT);
    let eco_on = input.browser.settings.memory_policy.max_live_webviews <= 1;
    let eco_text = if eco_on {
        "Mode Éco activé"
    } else {
        "Mode Éco désactivé"
    };
    if eco_on {
        accent_button(p, eco, eco_text, UiAction::ToggleEcoMode);
    } else {
        small_button(p, eco, eco_text, UiAction::ToggleEcoMode);
    }
    accent_button(p, free, "Libérer la RAM", UiAction::HibernateAllBackground);
    if !stacked_actions {
        let metric_w = (eco.x - col.x - 8.0).max(0.0);
        p.label(
            r(col.x, free.y, metric_w, free.height),
            &fit_label(&format!("Mesure : {}", m.metric_name), metric_w, 12.5),
            12.5,
            pal.text_muted,
        );
    }

    let pressure = match m.pressure {
        MemoryPressure::Normal => "Normale",
        MemoryPressure::Warning => "Élevée",
        MemoryPressure::Critical => "Critique",
    };
    let kpis = [
        ("RAM totale", format_bytes(m.total_bytes)),
        ("Imagine", format_bytes(m.app_bytes)),
        (
            "Processus Web",
            format!(
                "{} ({})",
                format_bytes(m.web_subprocesses_bytes),
                m.subprocess_count
            ),
        ),
        ("Pression mémoire", pressure.to_string()),
    ];
    let ky = free.y + free.height + if short { 6.0 } else { 14.0 };
    let two_cols = col.width < 560.0;
    let ty = if two_cols {
        let gap = 8.0;
        let kw = ((col.width - gap) / 2.0).max(40.0);
        let kh = if short { 40.0 } else { 62.0 };
        for (i, (label, value)) in kpis.iter().enumerate() {
            let cx = col.x + (i % 2) as f32 * (kw + gap);
            let cy = ky + (i / 2) as f32 * (kh + 6.0);
            let c = r(cx, cy, kw, kh);
            p.bordered(c, pal.surface, 10.0, pal.border);
            if short && c.width >= 150.0 {
                let val_w = (approx_text_width(value, 13.5) + 8.0).min(c.width * 0.46);
                let lbl_w = (c.width - 24.0 - val_w - 6.0).max(0.0);
                p.label(
                    r(c.x + 12.0, c.y, lbl_w, c.height),
                    &fit_label(label, lbl_w, TypeScale::CAPTION.size),
                    TypeScale::CAPTION.size,
                    pal.text_muted,
                );
                p.text_ex(
                    r(c.x + c.width - 12.0 - val_w, c.y, val_w, c.height),
                    &fit_label(value, val_w, 13.5),
                    13.5,
                    pal.text_primary,
                    FontWeight::SemiBold,
                    TextAlign::Right,
                );
            } else {
                let inner_w = (c.width - 20.0).max(0.0);
                p.label(
                    r(c.x + 10.0, c.y + 4.0, inner_w, 18.0),
                    &fit_label(label, inner_w, TypeScale::CAPTION.size),
                    TypeScale::CAPTION.size,
                    pal.text_muted,
                );
                p.text_ex(
                    r(c.x + 10.0, c.y + 21.0, inner_w, kh - 23.0),
                    &fit_label(value, inner_w, 14.5),
                    14.5,
                    pal.text_primary,
                    FontWeight::SemiBold,
                    TextAlign::Left,
                );
            }
        }
        ky + 2.0 * kh + 6.0 + if short { 8.0 } else { 18.0 }
    } else {
        let gap = 12.0;
        let kw = (col.width - 3.0 * gap) / 4.0;
        for (i, (label, value)) in kpis.iter().enumerate() {
            let c = r(col.x + i as f32 * (kw + gap), ky, kw, 78.0);
            p.bordered(c, pal.surface, 12.0, pal.border);
            let inner_w = (c.width - 32.0).max(0.0);
            // Entre 560 et ~700 px, « 200.0 Mo (3) » en 19 pt dépasse la carte : on réduit
            // la taille avant de tronquer pour garder le nombre de sous-processus lisible.
            let value_size = [19.0_f32, 17.0, 15.0]
                .into_iter()
                .find(|s| value.chars().count() as f32 <= inner_w / (s * 0.53))
                .unwrap_or(15.0);
            p.label(
                r(c.x + 16.0, c.y + 10.0, inner_w, 22.0),
                &fit_label(label, inner_w, 12.0),
                12.0,
                pal.text_muted,
            );
            p.text_ex(
                r(c.x + 16.0, c.y + 34.0, inner_w, 34.0),
                &fit_label(value, inner_w, value_size),
                value_size,
                pal.text_primary,
                FontWeight::SemiBold,
                TextAlign::Left,
            );
        }
        ky + 78.0 + 24.0
    };

    // Tableau des onglets.
    // Sous 560 px, les colonnes seraient coupées : le détail passe sous le titre de l'onglet, et
    // sous 340 px les actions passent aussi à la ligne.
    let stacked_rows = col.width < 340.0;
    let two_line_rows = !stacked_rows && col.width < 560.0;
    let hdr_h = if short { 26.0 } else { 32.0 };
    let hdr = r(col.x, ty, col.width, hdr_h);
    let (cols, pin_w, hib_w) = memory_columns(col);
    if stacked_rows || two_line_rows {
        p.label(hdr, "Onglets", TypeScale::CAPTION.size, pal.text_muted);
    } else {
        for (x, w, name, align) in [
            (cols[0], cols[1] - cols[0], "Onglet", TextAlign::Left),
            (cols[1], cols[2] - cols[1], "Moteur", TextAlign::Left),
            (cols[2], cols[3] - cols[2], "État", TextAlign::Left),
            (cols[3], cols[4] - cols[3], "Protection", TextAlign::Left),
            (
                cols[4],
                (cols[5] - cols[4] - 12.0).max(0.0),
                "RAM",
                TextAlign::Right,
            ),
        ] {
            p.text_ex(
                r(x, hdr.y, w, hdr.height),
                &fit_label(name, w - 2.0, TypeScale::CAPTION.size),
                TypeScale::CAPTION.size,
                pal.text_muted,
                FontWeight::Regular,
                align,
            );
        }
    }
    p.separator_h(col.x, hdr.y + hdr.height, col.width);
    let rows_top = hdr.y + hdr.height + 4.0;
    let row_h = if stacked_rows { 76.0 } else { 48.0 };
    let avail_h = (rc.y + rc.height - rows_top).max(0.0);
    let view = r(col.x, rows_top, col.width, avail_h);
    let total_h = input.browser.tabs.len() as f32 * row_h;
    let max_scroll = (total_h - avail_h).max(0.0);
    let scroll = input.ui.page_scroll_y.clamp(0.0, max_scroll);
    let mut rows_p = page_painter(p, input);
    rows_p.with_clip(view, |rows_p| {
        let draw_row = |rows_p: &mut Painter, t: &TabMeta, y: f32| {
            let row = r(col.x, y, col.width, row_h);
            let title = if t.title.is_empty() {
                t.url.as_str()
            } else {
                t.title.as_str()
            };
            let active = input.browser.active_tab == Some(t.id);
            if active {
                rows_p.quad(row, pal.surface, Radius::MD);
            }
            let sensitive = t.is_sensitive_page();
            let badges = protection_badges(t, sensitive);
            let pin_label = if t.protection.pinned {
                "Désépingler"
            } else {
                "Épingler"
            };
            let can = t.engine != EngineKind::Native
                && !active
                && !sensitive
                && t.lifecycle != Lifecycle::Hibernated;
            // Une page sensible n'est jamais mise en veille : action désactivée et libellé explicite.
            let hib_action = can.then_some(UiAction::HibernateTab(t.id));
            let hib_label = |w: f32| match sensitive {
                true => "Protégée",
                false if w >= 104.0 => "Mettre en veille",
                false => "Veille",
            };

            if stacked_rows {
                let ram = format_bytes(t.approx_ram_bytes);
                let ram_w =
                    (approx_text_width(&ram, TypeScale::CAPTION.size) + 8.0).min(col.width * 0.4);
                let title_w = (col.width - 16.0 - ram_w - 6.0).max(0.0);
                rows_p.label_clipped(
                    r(col.x + 8.0, y + 4.0, title_w, 20.0),
                    &fit_label(title, title_w, 12.5),
                    12.5,
                    pal.text_primary,
                );
                rows_p.text_clipped(
                    r(col.x + col.width - 8.0 - ram_w, y + 4.0, ram_w, 20.0),
                    &fit_label(&ram, ram_w, TypeScale::CAPTION.size),
                    TypeScale::CAPTION.size,
                    pal.text_secondary,
                    FontWeight::Regular,
                    TextAlign::Right,
                );
                let mut meta = format!(
                    "{} · {}",
                    engine_label(t.engine),
                    lifecycle_label(t.lifecycle)
                );
                for badge in &badges {
                    meta.push_str(" · ");
                    meta.push_str(badge);
                }
                rows_p.label_clipped(
                    r(col.x + 8.0, y + 22.0, col.width - 16.0, 16.0),
                    &fit_label(&meta, col.width - 16.0, TypeScale::CAPTION.size),
                    TypeScale::CAPTION.size,
                    pal.text_muted,
                );
                let bw = ((col.width - 22.0) * 0.48).clamp(32.0, 84.0);
                let hib = r(
                    col.x + col.width - 8.0 - bw,
                    y + 42.0,
                    bw,
                    ControlH::COMPACT,
                );
                let pin = r(hib.x - 6.0 - bw, y + 42.0, bw, ControlH::COMPACT);
                let pin_action = Some(UiAction::TogglePinTab(t.id));
                button(rows_p, pin, pin_label, TypeScale::CAPTION.size, pin_action);
                button(
                    rows_p,
                    hib,
                    hib_label(bw),
                    TypeScale::CAPTION.size,
                    hib_action,
                );
            } else if two_line_rows {
                let ram = format_bytes(t.approx_ram_bytes);
                let avail_text_w = (cols[5] - cols[0] - 20.0).max(0.0);
                let ram_w = (approx_text_width(&ram, TypeScale::CAPTION.size) + 8.0)
                    .min(avail_text_w * 0.4);
                let title_w = (avail_text_w - ram_w - 8.0).max(0.0);
                rows_p.label_clipped(
                    r(cols[0] + 8.0, y + 5.0, title_w, 20.0),
                    &fit_label(title, title_w, 12.5),
                    12.5,
                    pal.text_primary,
                );
                rows_p.text_clipped(
                    r(cols[0] + 8.0 + avail_text_w - ram_w, y + 5.0, ram_w, 20.0),
                    &fit_label(&ram, ram_w, TypeScale::CAPTION.size),
                    TypeScale::CAPTION.size,
                    pal.text_secondary,
                    FontWeight::Regular,
                    TextAlign::Right,
                );
                // Du plus utile au moins utile : seule la fin est coupée si la place manque.
                let mut details = vec![lifecycle_label(t.lifecycle)];
                details.extend(&badges);
                details.push(engine_label(t.engine));
                rows_p.label_clipped(
                    r(cols[0] + 8.0, y + 24.0, avail_text_w, 16.0),
                    &fit_label(&details.join(" · "), avail_text_w, TypeScale::CAPTION.size),
                    TypeScale::CAPTION.size,
                    pal.text_muted,
                );
                let pin = r(cols[5], y + 10.0, pin_w, ControlH::COMPACT);
                let pin_action = Some(UiAction::TogglePinTab(t.id));
                button(rows_p, pin, pin_label, TypeScale::CAPTION.size, pin_action);
                let hib = r(cols[5] + pin_w + 6.0, y + 10.0, hib_w, ControlH::COMPACT);
                button(
                    rows_p,
                    hib,
                    hib_label(hib_w),
                    TypeScale::CAPTION.size,
                    hib_action,
                );
            } else {
                let w0 = (cols[1] - cols[0] - 12.0).max(0.0);
                rows_p.label_clipped(
                    r(cols[0] + 10.0, y, w0, 48.0),
                    &fit_label(title, w0, 13.0),
                    13.0,
                    pal.text_primary,
                );
                let w1 = (cols[2] - cols[1] - 4.0).max(0.0);
                rows_p.label_clipped(
                    r(cols[1], y, w1, 48.0),
                    &fit_label(engine_label(t.engine), w1, 12.5),
                    12.5,
                    pal.text_secondary,
                );
                let w2 = (cols[3] - cols[2] - 4.0).max(0.0);
                rows_p.label_clipped(
                    r(cols[2], y, w2, 48.0),
                    &fit_label(lifecycle_label(t.lifecycle), w2, 12.5),
                    12.5,
                    pal.text_secondary,
                );
                for (b, slot) in
                    badge_slots(&badges, cols[3], (cols[4] - cols[3] - 4.0).max(0.0), y)
                {
                    let tone = match b {
                        SENSITIVE_BADGE | "Capture" => BadgeTone::Warning,
                        _ => BadgeTone::Info,
                    };
                    components::badge(rows_p, slot, b, tone);
                }
                let w4 = (cols[5] - cols[4] - 12.0).max(0.0);
                rows_p.text_clipped(
                    r(cols[4], y, w4, 48.0),
                    &fit_label(&format_bytes(t.approx_ram_bytes), w4, 12.5),
                    12.5,
                    pal.text_secondary,
                    FontWeight::Regular,
                    TextAlign::Right,
                );
                // Actions.
                let pin = r(cols[5], y + 10.0, pin_w, ControlH::COMPACT);
                let pin_action = Some(UiAction::TogglePinTab(t.id));
                button(rows_p, pin, pin_label, TypeScale::CAPTION.size, pin_action);
                let hib = r(cols[5] + pin_w + 6.0, y + 10.0, hib_w, ControlH::COMPACT);
                button(
                    rows_p,
                    hib,
                    hib_label(hib_w),
                    TypeScale::CAPTION.size,
                    hib_action,
                );
            }
            rows_p.separator_h(col.x, y + row_h - 1.0, col.width);
        };
        for (idx, t) in input.browser.tabs.iter().enumerate() {
            let y = rows_top + idx as f32 * row_h - scroll;
            if y + row_h <= view.y || y >= view.y + view.height {
                rows_p.targets_only(|rows_p| draw_row(rows_p, t, y));
            } else {
                draw_row(rows_p, t, y);
            }
        }
    });
    out.record_page_scroll(view, total_h, rows_p.hits.iter().cloned());
    append_page_view(p, rows_p, view);
}

/// Positions x des colonnes du tableau (6 bornes) et largeurs des 2 boutons d'action.
fn memory_columns(col: Rect) -> ([f32; 6], f32, f32) {
    if col.width < 560.0 {
        let (pin_w, hib_w) = (90.0, 78.0);
        let actions = pin_w + 6.0 + hib_w;
        let rest = (col.width - actions).max(0.0);
        (
            [
                col.x,
                col.x + rest * 0.25,
                col.x + rest * 0.38,
                col.x + rest * 0.50,
                col.x + rest * 0.83,
                col.x + col.width - actions,
            ],
            pin_w,
            hib_w,
        )
    } else {
        let (pin_w, hib_w) = (84.0, 108.0);
        let actions = pin_w + 6.0 + hib_w;
        let rest = (col.width - actions).max(300.0);
        (
            [
                col.x,
                col.x + rest * 0.30,
                col.x + rest * 0.42,
                col.x + rest * 0.54,
                col.x + rest * 0.88,
                col.x + col.width - actions,
            ],
            pin_w,
            hib_w,
        )
    }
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

/// État de saisie d'un champ : le curseur et la sélection se voient partout de la même façon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldFocus {
    None,
    Caret,
    /// Tout le contenu est sélectionné : la prochaine frappe le remplace.
    AllSelected,
}

impl FieldFocus {
    pub(crate) fn new(focused: bool, ui: &crate::state::UiState) -> Self {
        match (focused, ui.field_all_selected) {
            (false, _) => Self::None,
            (true, false) => Self::Caret,
            (true, true) => Self::AllSelected,
        }
    }
}

const FIELD_TEXT: f32 = 12.5;

/// Raccourci affiché dans les champs que « Rechercher dans la page » active.
pub(crate) fn find_shortcut(platform: PlatformChrome) -> &'static str {
    match platform {
        PlatformChrome::MacOs => "⌘F",
        PlatformChrome::Windows => "Ctrl+F",
    }
}

pub(crate) fn text_field(
    p: &mut Painter,
    rc: Rect,
    value: &str,
    placeholder: &str,
    focus: FieldFocus,
    action: UiAction,
) {
    draw_field(p, rc, value, placeholder, focus, None);
    p.hit(rc, action);
}

pub(crate) fn search_field(
    p: &mut Painter,
    rc: Rect,
    value: &str,
    placeholder: &str,
    focus: FieldFocus,
    shortcut: &str,
) {
    draw_field(p, rc, value, placeholder, focus, Some(shortcut));
}

/// Contenu visible d'un champ : en cours de saisie, la fin du texte et le curseur restent
/// toujours affichés ; sinon on montre le début, avec « … » si la place manque.
pub(crate) fn field_text(value: &str, width: f32, size: f32, focus: FieldFocus) -> String {
    if focus == FieldFocus::None {
        return fit_label(value, width, size);
    }
    let max = ((width / (size * 0.53)) as usize).max(2);
    let len = value.chars().count();
    let mut shown = if len < max {
        value.to_string()
    } else {
        let tail: String = value.chars().skip(len + 2 - max).collect();
        format!("…{tail}")
    };
    if focus == FieldFocus::Caret {
        shown.push('|');
    }
    shown
}

fn draw_field(
    p: &mut Painter,
    rc: Rect,
    value: &str,
    placeholder: &str,
    focus: FieldFocus,
    search: Option<&str>,
) {
    let pal = p.pal;
    let focused = focus != FieldFocus::None;
    let state = ControlState {
        hovered: false,
        pressed: false,
        focused,
        keyboard_focus_visible: false,
        disabled: false,
    };

    if search.is_none() {
        let pad = Space::SM.min(rc.width * 0.25);
        let inner_w = (rc.width - 2.0 * pad).max(0.0);
        let fitted_placeholder = fit_label(placeholder, inner_w, TypeScale::BODY.size);
        if value.is_empty() {
            components::text_field(p, rc, "", &fitted_placeholder, state, None);
            if focused {
                let lh = TypeScale::BODY.size + 4.0;
                p.quad(
                    r(rc.x + pad - 2.0, rc.y + (rc.height - lh) * 0.5, 1.5, lh),
                    pal.text_primary,
                    0.0,
                );
            }
        } else if focus == FieldFocus::AllSelected {
            components::text_field(p, rc, "", "", state, None);
            let inner = r(rc.x + pad, rc.y, inner_w, rc.height);
            let lh = TypeScale::BODY.size + 4.0;
            p.quad(
                r(
                    inner.x - 2.0,
                    rc.y + (rc.height - lh) * 0.5,
                    inner.width + 4.0,
                    lh,
                ),
                pal.accent_soft,
                Radius::SM,
            );
            let shown = field_text(value, inner.width, TypeScale::BODY.size, focus);
            p.label_clipped(inner, &shown, TypeScale::BODY.size, pal.text_primary);
        } else {
            let shown = field_text(value, inner_w, TypeScale::BODY.size, focus);
            components::text_field(p, rc, &shown, &fitted_placeholder, state, None);
        }
        return;
    }

    components::text_field(p, rc, "", "", state, None);
    let mut field = inset_x(rc, Space::MD);
    if field.width >= 24.0 && field.height >= 18.0 {
        p.magnifier(field.x, rc.y + (rc.height - 14.0) / 2.0, pal.text_secondary);
        field = r(field.x + 23.0, field.y, field.width - 23.0, field.height);
    }
    if let Some(shortcut) = search.filter(|s| !s.is_empty() && field.width >= 106.0) {
        let width = if shortcut == "⌘F" { 32.0 } else { 48.0 };
        components::badge(
            p,
            r(
                field.x + field.width - width,
                rc.y + (rc.height - 20.0) / 2.0,
                width,
                20.0,
            ),
            shortcut,
            BadgeTone::Info,
        );
        field.width -= width + 9.0;
    }
    draw_field_text(p, field, value, placeholder, FIELD_TEXT, focus);
}

/// Texte, indication, curseur et sélection d'un champ (le cadre est à la charge de l'appelant).
pub(crate) fn draw_field_text(
    p: &mut Painter,
    field: Rect,
    value: &str,
    placeholder: &str,
    size: f32,
    focus: FieldFocus,
) {
    let pal = p.pal;
    let line = r(
        field.x,
        field.y + (field.height - (size + 5.0)) / 2.0,
        field.width,
        size + 5.0,
    );
    if value.is_empty() {
        if focus != FieldFocus::None {
            p.quad(
                r(line.x - 3.0, line.y, 1.5, line.height),
                pal.text_primary,
                0.0,
            );
        }
        // Le moteur de texte coupe une ligne trop longue au milieu d'un glyphe : on raccourcit
        // l'indication (« … ») sur les fenêtres étroites.
        p.label(
            field,
            &fit_label(placeholder, field.width, size),
            size,
            pal.text_muted,
        );
        return;
    }
    if focus == FieldFocus::AllSelected {
        p.quad(
            r(line.x - 3.0, line.y, line.width + 6.0, line.height),
            pal.accent_soft,
            4.0,
        );
    }
    p.label(
        field,
        &field_text(value, field.width, size, focus),
        size,
        pal.text_primary,
    );
}

/// Découpe la scène et ses zones de clic au rectangle de défilement (y compris via `clip_rect`).
pub(crate) fn append_page_view(p: &mut Painter, content: Painter, view: Rect) {
    let list = content.list;
    let view_clip = [view.x, view.y, view.width.max(0.0), view.height.max(0.0)];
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
            let clip = match text.clip_rect {
                Some(outer) => crate::draw::intersect_clip(outer, view_clip),
                None => view_clip,
            };
            let left = text.x.max(clip[0]);
            let top = text.y.max(clip[1]);
            let right = (text.x + text.max_width).min(clip[0] + clip[2]);
            let bottom = (text.y + text.max_height).min(clip[1] + clip[3]);
            if right > left && bottom > top {
                text.clip_rect = Some(clip);
                out_texts.push(text);
            }
        }
    }
    let modal_hit_start = content.modal_hit_start;
    let hit_base = p.hits.len();
    let mut kept_before_modal = 0usize;
    for (idx, hit) in content.hits.into_iter().enumerate() {
        let visible = page_intersection(hit.rect, view);
        if visible.width > 0.0 && visible.height > 0.0 {
            if modal_hit_start.is_some_and(|s| idx < s) {
                kept_before_modal += 1;
            }
            p.hit(visible, hit.action);
        }
    }
    if p.modal_hit_start.is_none() && modal_hit_start.is_some() {
        p.modal_hit_start = Some(hit_base + kept_before_modal);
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
        .with_pressed(input.ui.pressed_action.clone())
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

pub fn search_key(value: &str) -> String {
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
            // Le clavier produit l'apostrophe droite, les libellés portent la typographique.
            '’' => '\'',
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

fn empty_state(p: &mut Painter, col: Rect, top: f32, bottom: f32, title: &str, detail: &str) {
    empty_state_with_action(p, col, top, bottom, title, detail, None);
}

fn empty_state_with_action(
    p: &mut Painter,
    col: Rect,
    top: f32,
    bottom: f32,
    title: &str,
    detail: &str,
    action: Option<(&str, UiAction)>,
) {
    let pal = p.pal;
    let avail = (bottom - top).max(0.0);
    if avail < 24.0 {
        return;
    }
    let detail_lines = if detail.is_empty() {
        Vec::new()
    } else {
        dialog::clamp_lines(dialog::wrap_text(detail, col.width, 12.5), 3)
    };
    let detail_h = (detail_lines.len() as f32) * 18.0;
    let btn_h = 32.0;
    let has_btn_space = action.is_some() && avail >= 26.0 + detail_h + 10.0 + btn_h + 4.0;
    let block_h = 26.0 + detail_h + if has_btn_space { 10.0 + btn_h } else { 0.0 };
    let pad = ((avail - block_h) * 0.4).clamp(4.0, 36.0);
    let title_y = top + pad;
    p.centered(
        r(col.x, title_y, col.width, 24.0),
        &fit_label(title, col.width, 14.5),
        14.5,
        pal.text_primary,
        FontWeight::SemiBold,
    );
    let detail_y = title_y + 26.0;
    let avail_detail_h = (bottom - detail_y).min(detail_h + 2.0);
    if avail_detail_h >= 16.0 && !detail.is_empty() {
        p.list.push_text(
            TextSpan::new(
                col.x,
                detail_y,
                col.width,
                avail_detail_h,
                detail,
                12.5,
                pal.text_secondary,
            )
            .with_align(TextAlign::Center)
            .multiline(),
        );
    }
    if has_btn_space {
        if let Some((label, btn_action)) = action {
            let btn_y = detail_y + detail_h + 10.0;
            if btn_y + btn_h <= bottom {
                let bw = (crate::draw::safe_text_width(label, TypeScale::BODY.size) + 28.0)
                    .min(col.width);
                if bw >= 32.0 {
                    accent_button(
                        p,
                        r(col.x + (col.width - bw) * 0.5, btn_y, bw, btn_h),
                        label,
                        btn_action,
                    );
                }
            }
        }
    }
}

fn button_control_state(p: &Painter, action: Option<&UiAction>) -> ControlState {
    match action {
        Some(act) => ControlState {
            hovered: p.is_hovered(act),
            pressed: p.is_pressed(act),
            focused: false,
            keyboard_focus_visible: false,
            disabled: false,
        },
        None => ControlState::disabled(),
    }
}

fn button_size_for(rc: Rect) -> ButtonSize {
    if rc.height >= ControlH::PRIMARY - 2.0 {
        ButtonSize::Primary
    } else if rc.height <= ControlH::COMPACT + 2.0 {
        ButtonSize::Compact
    } else {
        ButtonSize::Standard
    }
}

fn fitted_button(
    p: &mut Painter,
    rc: Rect,
    label: &str,
    variant: ButtonVariant,
    action: Option<UiAction>,
) {
    let size = button_size_for(rc);
    let pad = if matches!(size, ButtonSize::Compact) {
        Space::SM
    } else {
        Space::MD
    }
    .min(rc.width * 0.25);
    let font = if matches!(size, ButtonSize::Compact) {
        TypeScale::CHROME.size
    } else {
        TypeScale::BODY.size
    };
    let inner_w = (rc.width - 2.0 * pad).max(0.0);
    let fitted = crate::dialog::fit_text(label, inner_w, font);
    let aligned = r(
        rc.x,
        rc.y + (rc.height - size.height()) * 0.5,
        rc.width,
        size.height(),
    );
    let state = button_control_state(p, action.as_ref());
    components::button(p, aligned, &fitted, variant, size, state, action);
}

/// Cadre d'une ligne de liste (survol et appui sur les tokens du système).
fn list_row(p: &mut Painter, row: Rect, hover_action: &UiAction) {
    let pal = p.pal;
    let fill = if p.is_pressed(hover_action) {
        pal.state_pressed
    } else if p.is_hovered(hover_action) {
        pal.surface_hover
    } else {
        pal.surface
    };
    p.bordered(row, fill, Radius::MD, pal.border);
}

/// Bouton texte secondaire (délègue à `components::button`).
pub(crate) fn small_button(p: &mut Painter, rc: Rect, label: &str, action: UiAction) {
    fitted_button(p, rc, label, ButtonVariant::Secondary, Some(action));
}

/// Bouton secondaire. Sans action, il est désactivé : libellé estompé, ni survol ni clic.
pub(crate) fn button(p: &mut Painter, rc: Rect, label: &str, _size: f32, action: Option<UiAction>) {
    fitted_button(p, rc, label, ButtonVariant::Secondary, action);
}

/// Dessine les lignes visibles d'une liste défilante, avec découpe `clip_rect` et crop des
/// hit-boxes. Les lignes hors écran ne laissent que leurs cibles dans `out.page_focus_targets`.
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
    out: &mut FrameOutput,
    mut f: impl FnMut(&mut Painter, usize, Rect),
) {
    let bottom = rc.y + rc.height;
    let avail = (bottom - top).max(0.0);
    let view = r(col.x, top, col.width, avail);
    if n == 0 || avail <= 0.0 {
        out.record_page_scroll(view, 0.0, []);
        return;
    }
    let content_h = (n.saturating_sub(1) as f32) * step + row_h;
    let max_scroll = (content_h - avail).max(0.0);
    let scroll = input.ui.page_scroll_y.clamp(0.0, max_scroll);
    let mut list_p = page_painter(p, input);
    list_p.with_clip(view, |list_p| {
        for i in 0..n {
            let row = r(col.x, top + i as f32 * step - scroll, col.width, row_h);
            if row.y + row_h <= view.y || row.y >= bottom {
                list_p.targets_only(|list_p| f(list_p, i, row));
            } else {
                f(list_p, i, row);
            }
        }
    });
    out.record_page_scroll(view, content_h, list_p.hits.iter().cloned());
    append_page_view(p, list_p, view);
}

fn draw_history(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, out: &mut FrameOutput) {
    let pal = p.pal;
    let ui = input.ui;
    let col = column(rc, MaxWidth::CONTENT);
    let stacked_header = col.width < 236.0;
    let clear_w = 112.0_f32.min(col.width);
    let title_w = if stacked_header {
        col.width
    } else {
        (col.width - clear_w - 8.0).max(0.0)
    };
    p.text_ex(
        r(col.x, col.y, title_w, 34.0),
        &fit_label("Historique", title_w, 22.0),
        22.0,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    let clear_rc = if stacked_header {
        r(col.x, col.y + 36.0, clear_w, 30.0)
    } else {
        r(col.x + col.width - clear_w, col.y + 2.0, clear_w, 30.0)
    };
    // Rien à effacer tant que l'historique est vide (une recherche sans résultat ne le dit pas).
    let has_history = !input.data.history.is_empty() || !ui.history_search.trim().is_empty();
    button(
        p,
        clear_rc,
        "Tout effacer…",
        12.0,
        has_history.then_some(UiAction::ClearHistory),
    );

    let field_y = if stacked_header {
        col.y + 74.0
    } else {
        col.y + 44.0
    };
    let field = r(col.x, field_y, col.width, 34.0);
    search_field(
        p,
        field,
        &ui.history_search,
        "Rechercher dans l’historique",
        FieldFocus::new(ui.history_search_focused, ui),
        find_shortcut(input.platform),
    );
    p.hit(field, UiAction::FocusHistorySearch);

    // `app.rs` fournit déjà soit `recent_history`, soit `search_history` (FTS5 multi-termes / accents).
    let entries = input.data.history;
    let query = ui.history_search.trim();
    let top = field.y + field.height + 16.0;
    if entries.is_empty() {
        if query.is_empty() {
            empty_state(
                p,
                col,
                top,
                rc.y + rc.height,
                "Aucun historique de navigation",
                "Les pages que vous consultez hors navigation privée s’afficheront ici.",
            );
        } else {
            empty_state(
                p,
                col,
                top,
                rc.y + rc.height,
                &format!("Aucun résultat pour « {query} »"),
                "Vérifiez l’orthographe ou essayez d’autres mots-clés dans le champ ci-dessus.",
            );
        }
        let view = r(col.x, top, col.width, (rc.y + rc.height - top).max(0.0));
        out.record_page_scroll(view, 0.0, []);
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
        out,
        |p, i, row| {
            let e = &entries[i];
            list_row(p, row, &UiAction::OpenUrl(e.url.clone()));
            p.hit(row, UiAction::OpenUrl(e.url.clone()));
            let title = if e.title.is_empty() {
                short_host(&e.url)
            } else {
                e.title.clone()
            };
            let tw = (row.width - 14.0 - 48.0).max(0.0);
            p.label_clipped(
                r(row.x + 14.0, row.y + 5.0, tw, 20.0),
                &fit_label(&title, tw, 13.0),
                13.0,
                pal.text_primary,
            );
            let visits = counted(e.visit_count as usize, "visite", "visites");
            p.label_clipped(
                r(row.x + 14.0, row.y + 24.0, tw, 16.0),
                &fit_label(
                    &format!("{} · {}", short_host(&e.url), visits),
                    tw,
                    TypeScale::CAPTION.size,
                ),
                TypeScale::CAPTION.size,
                pal.text_muted,
            );
            if row.width >= 44.0 {
                p.icon_button(
                    r(row.x + row.width - 38.0, row.y + 9.0, 28.0, 28.0),
                    "×",
                    pal.text_muted,
                    UiAction::DeleteHistoryEntry(e.id),
                );
            }
        },
    );
}

fn draw_passwords(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, out: &mut FrameOutput) {
    let pal = p.pal;
    let ui = input.ui;
    let short = rc.height < 340.0;
    let mut col = column(rc, MaxWidth::CONTENT);
    if short {
        let top = 12.0_f32.min(rc.height * 0.08);
        col.y = rc.y + top;
        col.height = (rc.height - top).max(0.0);
    }
    let inline_badge = col.width >= 520.0;
    let stacked_add = col.width < 276.0;
    let add_w = 104.0_f32.min(col.width);
    let title_w = if stacked_add {
        col.width
    } else if inline_badge {
        (col.width - add_w - 232.0 - 12.0).max(0.0)
    } else {
        (col.width - add_w - 10.0).max(0.0)
    };
    let title_h = if short { 28.0 } else { 34.0 };
    let title_size = if short || col.width < 300.0 {
        19.0
    } else {
        22.0
    };
    p.text_ex(
        r(col.x, col.y, title_w, title_h),
        &fit_label("Mots de passe", title_w, title_size),
        title_size,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    let mut header_bottom = col.y + title_h;
    if !inline_badge && !short {
        p.label(
            r(col.x, header_bottom, col.width, 18.0),
            &fit_label(
                "Chiffrés · ChaCha20-Poly1305",
                col.width,
                TypeScale::CAPTION.size,
            ),
            TypeScale::CAPTION.size,
            pal.text_muted,
        );
        header_bottom += 18.0;
    }
    let add = if stacked_add {
        let rc_add = r(col.x, header_bottom + 4.0, add_w, ControlH::COMPACT);
        header_bottom = rc_add.y + rc_add.height;
        rc_add
    } else {
        r(
            col.x + col.width - add_w,
            col.y + 3.0,
            add_w,
            ControlH::COMPACT,
        )
    };
    accent_button(
        p,
        add,
        &fit_label("+ Ajouter", add_w - 8.0, 12.5),
        UiAction::OpenAddPassword,
    );
    if inline_badge {
        components::badge(
            p,
            r(add.x - 12.0 - 220.0, col.y + 6.0, 220.0, 22.0),
            "Chiffrés · ChaCha20-Poly1305",
            BadgeTone::Success,
        );
    }

    // Barre d'actions : import CSV, synchronisation et import du coffre du système (retour à la ligne si étroit).
    let vault = if input.data.os_vault_name.trim().is_empty() {
        "Trousseau"
    } else {
        input.data.os_vault_name
    };
    let sync_on = input.browser.settings.sync_os_keychain;
    let sync_label = format!(
        "Synchro {vault} {}",
        if sync_on { "activée" } else { "désactivée" }
    );
    let import_label = format!("Importer {vault}");
    let btn_h = if short { 26.0 } else { 28.0 };
    let mut bx = col.x;
    let mut by = header_bottom + if short { 4.0 } else { 6.0 };
    for (label, action) in [
        ("Importer un CSV…".to_string(), UiAction::ImportPasswordsCsv),
        (sync_label, UiAction::ToggleOsKeychainSync),
        (import_label, UiAction::ImportFromOsKeychain),
    ] {
        let bw = (crate::draw::safe_text_width(&label, TypeScale::CHROME.size)
            .max(approx_text_width(&label, TypeScale::CHROME.size))
            + 24.0)
            .min(col.width);
        if bx > col.x && bx + bw > col.x + col.width {
            bx = col.x;
            by += btn_h + if short { 4.0 } else { 6.0 };
        }
        small_button(p, r(bx, by, bw, btn_h), &label, action);
        bx += bw + 8.0;
    }

    let items = input.data.passwords;
    let top = by + btn_h + if short { 8.0 } else { 14.0 };
    if items.is_empty() {
        empty_state_with_action(
            p,
            col,
            top,
            rc.y + rc.height,
            "Aucun mot de passe enregistré",
            "Ajoutez un identifiant avec « + Ajouter », importez un CSV ou synchronisez le coffre système.",
            Some(("Ajouter un mot de passe", UiAction::OpenAddPassword)),
        );
    }
    let compact_rows = col.width < 560.0;
    let (row_h, row_step) = if compact_rows {
        (78.0, 84.0)
    } else {
        (LIST_ROW_H, LIST_ROW_STEP)
    };
    scroll_rows(
        p,
        input,
        rc,
        col,
        top,
        items.len(),
        row_step,
        row_h,
        out,
        |p, i, row| {
            let it = &items[i];
            p.bordered(row, pal.surface, 9.0, pal.border);
            let shown = match &ui.revealed_password {
                Some((id, secret)) if *id == it.id => secret.clone(),
                _ => "••••••••••••".to_string(),
            };
            let revealed = matches!(&ui.revealed_password, Some((id, _)) if *id == it.id);
            let reveal_text = if revealed { "Masquer" } else { "Afficher" };

            if compact_rows {
                let del_x = row.x + row.width - 38.0;
                let info_w = (del_x - (row.x + 14.0) - 6.0).max(0.0);
                p.label_clipped(
                    r(row.x + 14.0, row.y + 5.0, info_w, 20.0),
                    &fit_label(&short_host(&it.origin), info_w, 13.0),
                    13.0,
                    pal.text_primary,
                );
                p.label_clipped(
                    r(row.x + 14.0, row.y + 23.0, info_w, 16.0),
                    &fit_label(&it.username, info_w, TypeScale::CAPTION.size),
                    TypeScale::CAPTION.size,
                    pal.text_muted,
                );
                if row.width >= 48.0 {
                    p.icon_button(
                        r(del_x, row.y + 7.0, 28.0, 28.0),
                        "×",
                        pal.text_muted,
                        UiAction::DeletePassword(it.id),
                    );
                }
                let copy_w = 64.0_f32.min(((row.width - 28.0) * 0.34).max(32.0));
                let rev_w = 76.0_f32.min(((row.width - 28.0) * 0.40).max(36.0));
                let copy_rc = r(
                    row.x + row.width - 10.0 - copy_w,
                    row.y + 44.0,
                    copy_w,
                    ControlH::COMPACT,
                );
                let rev_rc = r(
                    copy_rc.x - 6.0 - rev_w,
                    row.y + 44.0,
                    rev_w,
                    ControlH::COMPACT,
                );
                let secret_w = (rev_rc.x - (row.x + 14.0) - 8.0).max(0.0);
                if secret_w >= 24.0 {
                    p.label_clipped(
                        r(row.x + 14.0, row.y + 44.0, secret_w, 28.0),
                        &fit_label(&shown, secret_w, 13.0),
                        13.0,
                        pal.text_secondary,
                    );
                }
                small_button(
                    p,
                    rev_rc,
                    &fit_label(reveal_text, rev_w - 8.0, TypeScale::CAPTION.size),
                    UiAction::ToggleRevealPassword(it.id),
                );
                small_button(
                    p,
                    copy_rc,
                    &fit_label("Copier", copy_w - 8.0, TypeScale::CAPTION.size),
                    UiAction::CopyPassword(it.id),
                );
            } else {
                let bx = row.x + row.width - 38.0;
                let copy_rc = r(bx - 8.0 - 64.0, row.y + 9.0, 64.0, ControlH::COMPACT);
                let rev_rc = r(copy_rc.x - 8.0 - 76.0, row.y + 9.0, 76.0, ControlH::COMPACT);
                let avail_left = (rev_rc.x - (row.x + 14.0) - 12.0).max(0.0);
                let info_w = (avail_left * 0.56).clamp(120.0, 230.0).min(avail_left);
                let secret_x = row.x + 14.0 + info_w + 12.0;
                let secret_w = (rev_rc.x - secret_x - 10.0).max(0.0);
                p.label_clipped(
                    r(row.x + 14.0, row.y + 5.0, info_w, 20.0),
                    &fit_label(&short_host(&it.origin), info_w, 13.0),
                    13.0,
                    pal.text_primary,
                );
                p.label_clipped(
                    r(row.x + 14.0, row.y + 24.0, info_w, 16.0),
                    &fit_label(&it.username, info_w, TypeScale::CAPTION.size),
                    TypeScale::CAPTION.size,
                    pal.text_muted,
                );
                p.label_clipped(
                    r(secret_x, row.y, secret_w, row.height),
                    &fit_label(&shown, secret_w, 13.0),
                    13.0,
                    pal.text_secondary,
                );
                p.icon_button(
                    r(bx, row.y + 9.0, 28.0, 28.0),
                    "×",
                    pal.text_muted,
                    UiAction::DeletePassword(it.id),
                );
                small_button(p, copy_rc, "Copier", UiAction::CopyPassword(it.id));
                small_button(
                    p,
                    rev_rc,
                    reveal_text,
                    UiAction::ToggleRevealPassword(it.id),
                );
            }
        },
    );

    if ui.add_password_open {
        draw_add_password_form(p, input, rc);
    }
}

// ───────────────────────────── Import ─────────────────────────────

pub(crate) fn accent_button(p: &mut Painter, rc: Rect, label: &str, action: UiAction) {
    fitted_button(p, rc, label, ButtonVariant::Primary, Some(action));
}

fn draw_import(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, out: &mut FrameOutput) {
    let pal = p.pal;
    let col = column(rc, MaxWidth::NARROW);
    let compact = col.width < 360.0;
    let card_h = if compact { 86.0 } else { 60.0 };
    let padding = if compact { 8.0 } else { 16.0 };
    let detected = input.data.detected_browsers;
    let report_h = input.data.last_import_report.map_or(0.0, |rep| {
        46.0 + if rep.warnings.is_empty() { 0.0 } else { 20.0 } + 18.0
    });
    let detected_h = if detected.is_empty() {
        56.0 + 12.0
    } else {
        detected.len() as f32 * (card_h + 8.0)
    };
    let total_h = 70.0 + report_h + 32.0 + detected_h + 6.0 + 32.0 + 5.0 * (card_h + 8.0);
    let max_scroll = (total_h - col.height).max(0.0);
    let mut y = col.y - input.ui.page_scroll_y.clamp(0.0, max_scroll);
    let bottom = rc.y + rc.height;
    let mut list_p = page_painter(p, input);
    list_p.with_clip(rc, |lp| {
        let head = r(col.x, y, col.width, 34.0);
        if head.y + 54.0 > rc.y && head.y < bottom {
            lp.text_clipped(
                head,
                &fit_label("Importer dans Imagine", col.width, 22.0),
                22.0,
                pal.text_primary,
                FontWeight::Bold,
                TextAlign::Left,
            );
            lp.label_clipped(
                r(col.x, y + 34.0, col.width, 20.0),
                &fit_label(
                    "Navigateurs · Favoris HTML · Mots de passe CSV · Cookies",
                    col.width,
                    12.5,
                ),
                12.5,
                pal.text_muted,
            );
        }
        y += 70.0;

        if let Some(rep) = input.data.last_import_report {
            let warn_h = if rep.warnings.is_empty() { 0.0 } else { 20.0 };
            let banner = r(col.x, y, col.width, 46.0 + warn_h);
            if banner.y + banner.height > rc.y && banner.y < bottom {
                lp.bordered(banner, pal.surface, Radius::LG, pal.accent_bright);
                let msg = format!(
                    "Import {} : {}, {}, {}, {}",
                    rep.source_label,
                    counted(
                        rep.history_imported,
                        "page d’historique",
                        "pages d’historique"
                    ),
                    counted(rep.bookmarks_imported, "favori", "favoris"),
                    counted(rep.passwords_imported, "mot de passe", "mots de passe"),
                    counted(rep.cookies_imported, "cookie", "cookies"),
                );
                let tw = (banner.width - 32.0).max(0.0);
                lp.text_clipped(
                    r(banner.x + 16.0, banner.y + 4.0, tw, 36.0),
                    &truncate(&msg, (tw / 7.0) as usize),
                    13.0,
                    pal.text_primary,
                    FontWeight::Medium,
                    TextAlign::Left,
                );
                if !rep.warnings.is_empty() {
                    let w = truncate(&rep.warnings.join(" · "), (tw / 6.5) as usize);
                    lp.label_clipped(
                        r(banner.x + 16.0, banner.y + 38.0, tw, 20.0),
                        &w,
                        TypeScale::CAPTION.size,
                        pal.text_muted,
                    );
                }
            }
            y += banner.height + 18.0;
        }

        // Section 1 : navigateurs détectés.
        let title = r(col.x, y, col.width, 24.0);
        if title.y + title.height > rc.y && title.y < bottom {
            lp.text_clipped(
                title,
                &fit_label("Navigateurs détectés", col.width, 14.0),
                14.0,
                pal.text_primary,
                FontWeight::SemiBold,
                TextAlign::Left,
            );
        }
        y += 32.0;
        if detected.is_empty() {
            let card = r(col.x, y, col.width, 56.0);
            if card.y + card.height > rc.y && card.y < bottom {
                lp.bordered(card, pal.surface, Radius::LG, pal.border);
                lp.text_clipped(
                    card,
                    &fit_label(
                        "Aucun profil de navigateur détecté automatiquement",
                        (card.width - 16.0).max(0.0),
                        13.0,
                    ),
                    13.0,
                    pal.text_muted,
                    FontWeight::Medium,
                    TextAlign::Center,
                );
            }
            y += 56.0 + 12.0;
        }
        for (i, b) in detected.iter().enumerate() {
            let card = r(col.x, y, col.width, card_h);
            y += card.height + 8.0;
            // Hors écran, la carte est dessinée quand même : `append_page_view` n'en garde que la
            // cible du bouton, atteignable au clavier.
            if card.width <= 2.0 * padding {
                continue;
            }
            lp.bordered(card, pal.surface, Radius::LG, pal.border);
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
            let inner_w = (card.width - 2.0 * padding).max(0.0);
            let tw = (inner_w - if compact { 0.0 } else { 110.0 }).max(0.0);
            lp.label_clipped(
                r(card.x + padding, card.y + 8.0, tw, 22.0),
                &truncate(&name, (tw / 7.5) as usize),
                13.5,
                pal.text_primary,
            );
            lp.label_clipped(
                r(card.x + padding, card.y + 31.0, tw, 20.0),
                &truncate(&status, (tw / 6.5) as usize),
                TypeScale::CAPTION.size,
                pal.text_muted,
            );
            let bw = 90.0_f32.min(inner_w);
            let btn_y = card.y + if compact { 51.0 } else { 16.0 };
            accent_button(
                lp,
                r(
                    card.x + card.width - padding - bw,
                    btn_y,
                    bw,
                    ControlH::COMPACT,
                ),
                &fit_label("Importer", (bw - 8.0).max(0.0), 12.5),
                UiAction::ImportBrowserProfile(i),
            );
        }

        // Section 2 : fichiers et coffre du système.
        y += 6.0;
        let title = r(col.x, y, col.width, 24.0);
        if title.y + title.height > rc.y && title.y < bottom {
            lp.text_clipped(
                title,
                &fit_label("Fichiers & Trousseau système", col.width, 14.0),
                14.0,
                pal.text_primary,
                FontWeight::SemiBold,
                TextAlign::Left,
            );
        }
        y += 32.0;
        let vault = input.data.os_vault_name;
        let cookies_desc = format!(
            "cookies.txt / .json · {}",
            counted(
                input.data.imported_cookies_count,
                "cookie stocké chiffré",
                "cookies stockés chiffrés"
            )
        );
        let cards = [
            (
                "Google Password Manager".to_string(),
                "Ouvrir la page d’export officielle de votre compte Google".to_string(),
                "Ouvrir Google",
                UiAction::OpenGooglePasswordManager,
            ),
            (
                "Mots de passe (.csv)".to_string(),
                "Chrome, Safari, Arc, Edge, 1Password, Bitwarden".to_string(),
                "Choisir un fichier…",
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
        for (title, desc, button, action) in cards {
            let card = r(col.x, y, col.width, card_h);
            y += card.height + 8.0;
            // Hors écran, la carte est dessinée quand même : `append_page_view` n'en garde que la
            // cible du bouton, atteignable au clavier.
            if card.width <= 2.0 * padding {
                continue;
            }
            lp.bordered(card, pal.surface, Radius::LG, pal.border);
            let inner_w = card.width - 2.0 * padding;
            let text_w = inner_w - if compact { 0.0 } else { 160.0 };
            let label = r(card.x + padding, card.y + 8.0, text_w, 22.0);
            lp.label_clipped(
                label,
                &truncate(&title, (text_w / 7.5) as usize),
                13.5,
                pal.text_primary,
            );
            let description = r(label.x, card.y + 31.0, text_w, 20.0);
            lp.label_clipped(
                description,
                &truncate(&desc, (text_w / 6.5) as usize),
                TypeScale::CAPTION.size,
                pal.text_muted,
            );
            let bw = (if button == "Importer" {
                90.0_f32
            } else {
                140.0
            })
            .min(inner_w);
            let button_y = card.y + if compact { 51.0 } else { 16.0 };
            let button_rect = r(
                card.x + card.width - padding - bw,
                button_y,
                bw,
                ControlH::COMPACT,
            );
            accent_button(
                lp,
                button_rect,
                &truncate(button, ((bw - 8.0) / 7.0) as usize),
                action,
            );
        }
    });
    out.record_page_scroll(
        rc,
        total_h + (rc.height - col.height),
        list_p.hits.iter().cloned(),
    );
    append_page_view(p, list_p, rc);
}

fn draw_add_password_form(p: &mut Painter, input: &RenderInput<'_>, area: Rect) {
    let ui = input.ui;
    let masked = "•".repeat(ui.add_password_secret.chars().count());
    let field = |i: u8, label, placeholder, value| {
        let active = ui.add_password_field == i
            && ui
                .focused_action
                .as_ref()
                .is_none_or(|a| matches!(a, UiAction::FocusAddPasswordField(_)));
        dialog::FormField {
            label,
            placeholder,
            value,
            focus: FieldFocus::new(active, ui),
            action: UiAction::FocusAddPasswordField(i),
        }
    };
    dialog::draw_form(
        p,
        area,
        dialog::Form {
            title: "Ajouter un mot de passe",
            fields: vec![
                field(0, "Site", "https://", &ui.add_password_origin),
                field(
                    1,
                    "Identifiant",
                    "Nom ou adresse e-mail",
                    &ui.add_password_user,
                ),
                field(2, "Mot de passe", "Mot de passe du compte", &masked),
            ],
            cancel: UiAction::CancelAddPassword,
            submit: ("Enregistrer", UiAction::SubmitAddPassword),
        },
        ui.motion.dialog,
    );
}

fn is_valid_download_retry_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn download_actions(d: &imagine_core::DownloadItem, compact: bool) -> Vec<(String, UiAction)> {
    let mut actions = Vec::new();
    match &d.status {
        DownloadStatus::Completed => {
            actions.push(("Ouvrir".to_string(), UiAction::OpenDownload(d.id)));
            actions.push((
                if compact {
                    "Dossier".to_string()
                } else {
                    "Afficher dans le dossier".to_string()
                },
                UiAction::OpenDownloadFolder(d.id),
            ));
            actions.push(("Retirer".to_string(), UiAction::RemoveDownload(d.id)));
        }
        DownloadStatus::Failed(_) | DownloadStatus::Cancelled => {
            if is_valid_download_retry_url(&d.url) {
                actions.push(("Réessayer".to_string(), UiAction::RetryDownload(d.id)));
            }
            actions.push(("Retirer".to_string(), UiAction::RemoveDownload(d.id)));
        }
        // Retirer la ligne ne stoppe pas le transfert : rien à proposer avant la fin.
        DownloadStatus::InProgress => {}
    }
    actions
}

fn layout_download_buttons(
    actions: &[(String, UiAction)],
    inner_w: f32,
) -> (Vec<(usize, f32, f32, f32)>, f32) {
    const BTN_H: f32 = 28.0;
    const GAP: f32 = 8.0;
    let mut placed = Vec::with_capacity(actions.len());
    let mut x = 0.0_f32;
    let mut y = 0.0_f32;
    for (i, (label, _)) in actions.iter().enumerate() {
        let bw = (crate::draw::safe_text_width(label, 12.0) + 20.0)
            .max(54.0)
            .min(inner_w);
        if x > 0.0 && x + bw > inner_w + 0.5 {
            x = 0.0;
            y += BTN_H + 6.0;
        }
        placed.push((i, x, y, bw));
        x += bw + GAP;
    }
    let total_h = if actions.is_empty() { 0.0 } else { y + BTN_H };
    (placed, total_h)
}

fn draw_downloads(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, out: &mut FrameOutput) {
    let pal = p.pal;
    let col = column(rc, MaxWidth::CONTENT);
    let items = input.data.downloads;
    page_header(p, col, &fit_label("Téléchargements", col.width, 22.0), None);
    let top = col.y + 52.0;
    if items.is_empty() {
        empty_state(
            p,
            col,
            top,
            rc.y + rc.height,
            "Aucun téléchargement dans cette session",
            "Les fichiers que vous téléchargez depuis le Web s’affichent ici avec leur état.",
        );
        let view = r(col.x, top, col.width, (rc.y + rc.height - top).max(0.0));
        out.record_page_scroll(view, 0.0, []);
        return;
    }

    let pad = 14.0_f32.min(col.width * 0.08);
    let inner_w = (col.width - 2.0 * pad).max(0.0);
    let stacked = col.width < 420.0;
    let compact_btns = col.width < 460.0;
    let view = r(col.x, top, col.width, (rc.y + rc.height - top).max(0.0));
    let bottom = view.y + view.height;

    struct CardSpec {
        status_label: String,
        status_color: Color,
        progress: Option<f32>,
        error_lines: Vec<String>,
        actions: Vec<(String, UiAction)>,
        buttons_layout: Vec<(usize, f32, f32, f32)>,
        buttons_h: f32,
        height: f32,
    }

    let specs: Vec<CardSpec> = items
        .iter()
        .map(|d| {
            let progress = (d.status == DownloadStatus::InProgress)
                .then(|| d.progress())
                .flatten();
            let (status_label, status_color, error_lines) = match &d.status {
                DownloadStatus::InProgress => {
                    let label = match d.progress_pct() {
                        Some(pct) => format!("↓ En cours… {pct} %"),
                        None => "↓ En cours…".to_string(),
                    };
                    (label, pal.accent_text, Vec::new())
                }
                DownloadStatus::Completed => ("✓ Terminé".to_string(), pal.success, Vec::new()),
                DownloadStatus::Failed(err) => {
                    let clean_err = dialog::clean(err.trim());
                    let lines = if clean_err.is_empty() {
                        Vec::new()
                    } else {
                        dialog::clamp_lines(
                            dialog::wrap_text(&clean_err, inner_w, TypeScale::CAPTION.size),
                            2,
                        )
                    };
                    ("✕ Échec".to_string(), pal.danger, lines)
                }
                DownloadStatus::Cancelled => ("! Annulé".to_string(), pal.danger, Vec::new()),
            };
            let actions = download_actions(d, compact_btns);
            let (buttons_layout, buttons_h) = layout_download_buttons(&actions, inner_w);
            let header_h = if stacked { 42.0 } else { 22.0 };
            let path_h = 18.0;
            let bar_h = if progress.is_some() { 10.0 } else { 0.0 };
            let err_h = if error_lines.is_empty() {
                0.0
            } else {
                error_lines.len() as f32 * 16.0 + 4.0
            };
            let act_gap = if buttons_h > 0.0 { 8.0 } else { 0.0 };
            let height = 10.0 + header_h + path_h + bar_h + err_h + act_gap + buttons_h + 10.0;
            CardSpec {
                status_label,
                status_color,
                progress,
                error_lines,
                actions,
                buttons_layout,
                buttons_h,
                height,
            }
        })
        .collect();

    const CARD_GAP: f32 = 8.0;
    let total_h: f32 = specs.iter().map(|s| s.height).sum::<f32>()
        + CARD_GAP * specs.len().saturating_sub(1) as f32;
    let max_scroll = (total_h - view.height).max(0.0);
    let scroll = input.ui.page_scroll_y.clamp(0.0, max_scroll);
    let mut y = top - scroll;
    let mut list_p = page_painter(p, input);
    list_p.with_clip(view, |lp| {
        let draw_card = |lp: &mut Painter, d: &DownloadItem, spec: &CardSpec, card_y: f32| {
            let row = r(col.x, card_y, col.width, spec.height);
            lp.bordered(row, pal.surface, Radius::MD, pal.border);
            let x0 = row.x + pad;
            let mut cy = row.y + 10.0;
            if stacked {
                lp.label_clipped(
                    r(x0, cy, inner_w, 20.0),
                    &fit_label(&d.filename, inner_w, 13.0),
                    13.0,
                    pal.text_primary,
                );
                cy += 20.0;
                lp.text_clipped(
                    r(x0, cy, inner_w, 20.0),
                    &fit_label(&spec.status_label, inner_w, TypeScale::CAPTION.size),
                    TypeScale::CAPTION.size,
                    spec.status_color,
                    FontWeight::Medium,
                    TextAlign::Left,
                );
                cy += 22.0;
            } else {
                let status_w = (crate::draw::safe_text_width(&spec.status_label, 12.5) + 4.0)
                    .min(inner_w * 0.45);
                let name_w = (inner_w - status_w - 10.0).max(0.0);
                lp.label_clipped(
                    r(x0, cy, name_w, 20.0),
                    &fit_label(&d.filename, name_w, 13.0),
                    13.0,
                    pal.text_primary,
                );
                lp.text_clipped(
                    r(x0 + inner_w - status_w, cy, status_w, 20.0),
                    &fit_label(&spec.status_label, status_w, 12.5),
                    12.5,
                    spec.status_color,
                    FontWeight::Medium,
                    TextAlign::Right,
                );
                cy += 22.0;
            }
            lp.label_clipped(
                r(x0, cy, inner_w, 16.0),
                &fit_label(&d.path, inner_w, TypeScale::CAPTION.size),
                TypeScale::CAPTION.size,
                pal.text_muted,
            );
            cy += 18.0;
            if let Some(progress) = spec.progress {
                let bar = r(x0, cy + 2.0, inner_w, 4.0);
                lp.quad(bar, pal.border, 2.0);
                if progress > 0.0 {
                    lp.quad(
                        r(bar.x, bar.y, (bar.width * progress).max(4.0), bar.height),
                        pal.accent,
                        2.0,
                    );
                }
                cy += 10.0;
            }
            for line in &spec.error_lines {
                lp.label_clipped(
                    r(x0, cy, inner_w, 16.0),
                    line,
                    TypeScale::CAPTION.size,
                    pal.danger,
                );
                cy += 16.0;
            }
            if !spec.error_lines.is_empty() {
                cy += 4.0;
            }
            if spec.buttons_h > 0.0 {
                cy += 8.0;
                for &(idx, bx, by, bw) in &spec.buttons_layout {
                    let (label, action) = &spec.actions[idx];
                    small_button(
                        lp,
                        r(x0 + bx, cy + by, bw, ControlH::COMPACT),
                        label,
                        action.clone(),
                    );
                }
            }
        };
        for (d, spec) in items.iter().zip(&specs) {
            let card_y = y;
            y += spec.height + CARD_GAP;
            if card_y + spec.height <= view.y || card_y >= bottom {
                lp.targets_only(|lp| draw_card(lp, d, spec, card_y));
            } else {
                draw_card(lp, d, spec, card_y);
            }
        }
    });
    out.record_page_scroll(view, total_h, list_p.hits.iter().cloned());
    append_page_view(p, list_p, view);
}

// ───────────────────────────── Mode Lecture ─────────────────────────────

const READER_BANNER_H: f32 = 44.0;
/// Respiration au-dessus et en dessous du texte.
const READER_PAD: f32 = 24.0;

fn draw_reader(
    p: &mut Painter,
    doc: Option<&ReaderDocument>,
    scroll: f32,
    rc: Rect,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    let Some(doc) = doc else {
        p.centered(
            rc,
            "Chargement en Mode Lecture…",
            15.0,
            pal.text_secondary,
            FontWeight::Medium,
        );
        return;
    };
    let col_w = MaxWidth::CONTENT
        .min((rc.width - 48.0).max(0.0))
        .max(120.0_f32.min(rc.width))
        .min(rc.width);
    let col_x = rc.x + (rc.width - col_w) / 2.0;
    let top = rc.y + READER_BANNER_H;
    let view = r(rc.x, top, rc.width, (rc.y + rc.height - top).max(0.0));
    // Mise en page complète d'abord : elle donne la hauteur exacte et les liens hors écran.
    let mut y = top + READER_PAD;
    let title = r(col_x, y, col_w, text_height(&doc.title, 30.0, 38.0, col_w));
    if !doc.title.is_empty() {
        y += title.height + 6.0;
    }
    let byline = r(col_x, y, col_w, 20.0);
    if doc.byline.is_some() {
        y += byline.height + 14.0;
    }
    let mut blocks = Vec::with_capacity(doc.blocks.len());
    for block in &doc.blocks {
        let (rect, next_y) = reader_block_layout(block, col_x, y, col_w);
        blocks.push((rect, block));
        y = next_y;
    }
    let content_h = y + READER_PAD - top;
    let scroll = scroll.clamp(0.0, (content_h - view.height).max(0.0));
    let scrolled = |rect: Rect| r(rect.x, rect.y - scroll, rect.width, rect.height);
    out.record_page_scroll(
        view,
        content_h,
        blocks.iter().filter_map(|(rect, block)| match block {
            ReaderBlock::Link { href, .. } => Some(HitBox {
                rect: scrolled(*rect),
                action: UiAction::OpenUrl(href.clone()),
            }),
            _ => None,
        }),
    );

    p.with_clip(view, |p| {
        if !doc.title.is_empty() {
            let bold = FontWeight::Bold;
            let rect = scrolled(title);
            reader_text(
                p,
                view,
                rect,
                &doc.title,
                (30.0, 38.0),
                bold,
                pal.text_primary,
            );
        }
        if let Some(b) = &doc.byline {
            let regular = FontWeight::Regular;
            let rect = scrolled(byline);
            reader_text(p, view, rect, b, (13.0, 20.0), regular, pal.text_muted);
        }
        for (rect, block) in blocks {
            draw_block(p, view, scrolled(rect), block);
        }
    });

    // Bandeau supérieur (dessiné en dernier : recouvre le contenu défilé).
    let banner = r(rc.x, rc.y, rc.width, READER_BANNER_H);
    p.quad(banner, pal.content_bg, 0.0);
    p.separator_h(rc.x, rc.y + READER_BANNER_H - 1.0, rc.width);
    let info = format!(
        "Mode Lecture · {} · {}",
        counted(doc.word_count, "mot", "mots"),
        format_bytes(doc.estimated_bytes as u64)
    );
    let quit_label = if rc.width >= 420.0 {
        "Quitter le Mode Lecture"
    } else {
        "Quitter"
    };
    let btn_w = 164.0_f32.min((rc.width - 32.0).max(48.0) * 0.48);
    let btn = r(
        rc.x + rc.width - 20.0 - btn_w,
        rc.y + 8.0,
        btn_w,
        ControlH::COMPACT,
    );
    let info_w = (btn.x - (rc.x + 20.0) - 12.0).max(0.0);
    p.label(
        r(rc.x + 20.0, rc.y, info_w, READER_BANNER_H),
        &fit_label(&info, info_w, 12.5),
        12.5,
        pal.text_secondary,
    );
    small_button(p, btn, quit_label, UiAction::ToggleReaderMode);
}

fn text_height(text: &str, size: f32, line_h: f32, width: f32) -> f32 {
    let cpl = (width / (size * 0.52)).max(1.0);
    let lines: usize = text
        .split('\n')
        .map(|l| ((l.chars().count() as f32 / cpl).ceil() as usize).max(1))
        .sum();
    lines as f32 * line_h
}

/// Texte multiligne du Mode Lecture, ignoré hors de `view`.
fn reader_text(
    p: &mut Painter,
    view: Rect,
    rect: Rect,
    text: &str,
    (size, line_h): (f32, f32),
    weight: FontWeight,
    color: Color,
) {
    if rect.y + rect.height >= view.y && rect.y <= view.y + view.height {
        p.push_text(
            TextSpan::new(rect.x, rect.y, rect.width, rect.height, text, size, color)
                .with_weight(weight)
                .with_line_height(line_h)
                .multiline(),
        );
    }
}

/// Corps et interligne d'un bloc de lecture.
fn reader_type(block: &ReaderBlock) -> (f32, f32) {
    match block {
        ReaderBlock::Heading { level: 1, .. } => (26.0, 34.0),
        ReaderBlock::Heading { level: 2, .. } => (22.0, 30.0),
        ReaderBlock::Heading { .. } => (18.0, 26.0),
        ReaderBlock::CodeBlock(_) => (13.0, 20.0),
        _ => (15.0, 24.0),
    }
}

/// Rectangle du texte (ou du cadre de code) d'un bloc posé en `y`, et position du bloc suivant.
fn reader_block_layout(block: &ReaderBlock, x: f32, y: f32, w: f32) -> (Rect, f32) {
    let (size, line_h) = reader_type(block);
    let height = |text: &str, width: f32| text_height(text, size, line_h, width);
    let (rect, gap) = match block {
        ReaderBlock::Heading { text, .. } => (r(x, y + 12.0, w, height(text, w)), 6.0),
        ReaderBlock::Paragraph(t) => (r(x, y, w, height(t, w)), 12.0),
        ReaderBlock::Quote(t) => (r(x + 20.0, y, w - 24.0, height(t, w - 24.0)), 12.0),
        ReaderBlock::CodeBlock(t) => (r(x, y, w, height(t, w - 24.0) + 20.0), 12.0),
        ReaderBlock::ListItem(t) => (r(x + 24.0, y, w - 24.0, height(t, w - 24.0)), 4.0),
        ReaderBlock::Link { text, href } => {
            let label = if text.is_empty() { href } else { text };
            (r(x, y, w, height(label, w)), 8.0)
        }
    };
    (rect, rect.y + rect.height + gap)
}

fn draw_block(p: &mut Painter, view: Rect, rect: Rect, block: &ReaderBlock) {
    let pal = p.pal;
    let mark = |p: &mut Painter, mark: Rect, color: Color, radius: f32| {
        let visible = page_intersection(mark, view);
        if visible.width > 0.0 && visible.height > 0.0 {
            p.quad(visible, color, radius);
        }
    };
    let (mut rect, mut weight, mut color) = (rect, FontWeight::Regular, pal.text_primary);
    let text = match block {
        ReaderBlock::Heading { text, .. } => {
            weight = FontWeight::Bold;
            text
        }
        ReaderBlock::Paragraph(t) => t,
        ReaderBlock::Quote(t) => {
            let bar = r(rect.x - 20.0, rect.y, 3.0, rect.height);
            mark(p, bar, pal.accent, 1.5);
            color = pal.text_secondary;
            t
        }
        ReaderBlock::CodeBlock(t) => {
            mark(p, rect, pal.surface_alt, 8.0);
            rect = r(
                rect.x + 12.0,
                rect.y + 10.0,
                rect.width - 24.0,
                rect.height - 20.0,
            );
            t
        }
        ReaderBlock::ListItem(t) => {
            let bullet = r(rect.x - 18.0, rect.y + 10.0, 5.0, 5.0);
            mark(p, bullet, pal.text_muted, 2.5);
            t
        }
        ReaderBlock::Link { text, href } => {
            let hit = page_intersection(rect, view);
            if hit.width > 0.0 && hit.height > 0.0 {
                p.hit(hit, UiAction::OpenUrl(href.clone()));
            }
            weight = FontWeight::Medium;
            color = pal.accent_text;
            if text.is_empty() {
                href
            } else {
                text
            }
        }
    };
    reader_text(p, view, rect, text, reader_type(block), weight, color);
}

#[cfg(test)]
mod mission_c_tests {
    use imagine_core::{
        Bookmark, BookmarksBarMode, BrowserState, DownloadItem, DownloadStatus, InternalPage,
        LayoutMode, MemoryPressure, PasswordMeta, ResolvedTheme, SplitLayout,
        BOOKMARKS_BAR_FOLDER_ID,
    };
    use imagine_engine::Rect;
    use imagine_platform::MemorySnapshot;
    use imagine_search::HistoryEntry;

    use crate::draw::contains;
    use crate::layout::{build_frame, FrameOutput, PageData, RenderInput};
    use crate::state::{PlatformChrome, UiAction, UiState};

    fn mem() -> MemorySnapshot {
        MemorySnapshot {
            app_bytes: 40 << 20,
            web_subprocesses_bytes: 200 << 20,
            total_bytes: 240 << 20,
            subprocess_count: 3,
            pressure: MemoryPressure::Normal,
            metric_name: "resident",
        }
    }

    fn browser(layout: LayoutMode) -> BrowserState {
        let mut b = BrowserState::new_with_defaults(0);
        b.settings.layout = layout;
        b.settings.classic_tabs_autohide = false;
        b
    }

    fn render(
        b: &BrowserState,
        ui: &UiState,
        data: PageData<'_>,
        width: f32,
        height: f32,
    ) -> FrameOutput {
        build_frame(&RenderInput {
            browser: b,
            ui,
            theme: ResolvedTheme::Light,
            chrome_translucent_effective: b.settings.chrome_translucent,
            platform: PlatformChrome::MacOs,
            memory: mem(),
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
            data,
        })
    }

    fn center(rc: Rect) -> (f32, f32) {
        (rc.x + rc.width * 0.5, rc.y + rc.height * 0.5)
    }

    fn rects_overlap(a: Rect, b: Rect) -> bool {
        a.x < b.x + b.width - 0.5
            && b.x < a.x + a.width - 0.5
            && a.y < b.y + b.height - 0.5
            && b.y < a.y + a.height - 0.5
    }

    fn hit_rect(f: &FrameOutput, action: &UiAction) -> Rect {
        f.hit_boxes
            .iter()
            .find(|h| &h.action == action)
            .unwrap_or_else(|| panic!("action absente : {action:?}"))
            .rect
    }

    #[test]
    fn history_distinguishes_empty_collection_failed_search_and_preserves_fts_matches() {
        let mut b = browser(LayoutMode::Horizontal);
        b.navigate_active(InternalPage::History.url(), 1);

        for (w, h) in [(480.0, 400.0), (1280.0, 800.0)] {
            // 1. Collection vide (aucune visite, aucune recherche).
            let empty_frame = render(&b, &UiState::default(), PageData::default(), w, h);
            let texts: Vec<&str> = empty_frame
                .main_list
                .texts
                .iter()
                .map(|t| t.text.as_str())
                .collect();
            assert!(
                texts
                    .iter()
                    .any(|t| t.contains("Aucun historique") && !t.contains("trouvé")),
                "collection vide à {w}x{h}: {texts:?}"
            );
            assert!(
                texts.iter().any(|t| t.contains("navigation privée")),
                "indication absente à {w}x{h}: {texts:?}"
            );

            // 2. Recherche infructueuse.
            let search_ui = UiState {
                history_search: "introuvable".into(),
                history_search_focused: true,
                ..UiState::default()
            };
            let miss_frame = render(&b, &search_ui, PageData::default(), w, h);
            let miss_texts: Vec<&str> = miss_frame
                .main_list
                .texts
                .iter()
                .map(|t| t.text.as_str())
                .collect();
            assert!(
                miss_texts.iter().any(|t| t.contains("Aucun résultat")),
                "recherche infructueuse à {w}x{h}: {miss_texts:?}"
            );
            assert!(
                !miss_texts
                    .iter()
                    .any(|t| t.contains("Aucun historique de navigation")),
                "confusion état vide / recherche à {w}x{h}"
            );
            let search_rect = hit_rect(&miss_frame, &UiAction::FocusHistorySearch);
            let (sx, sy) = center(search_rect);
            assert_eq!(
                miss_frame.hit_test_main(sx, sy),
                Some(UiAction::FocusHistorySearch)
            );

            // 3. Correspondance FTS multi-termes / accents déjà filtrée par le stockage (app.rs:704).
            let entries = [HistoryEntry {
                id: 42,
                url: "https://doc.rust-lang.org/book/".into(),
                title: "Écosystème et guide".into(),
                visit_count: 5,
                last_visited_ms: 100,
            }];
            let fts_ui = UiState {
                history_search: "  ecosysteme book  ".into(),
                ..UiState::default()
            };
            let fts_frame = render(
                &b,
                &fts_ui,
                PageData {
                    history: &entries,
                    ..PageData::default()
                },
                w,
                h,
            );
            let open = UiAction::OpenUrl("https://doc.rust-lang.org/book/".into());
            let row = hit_rect(&fts_frame, &open);
            let (rx, ry) = center(row);
            assert_eq!(fts_frame.hit_test_main(rx, ry), Some(open));
        }
    }

    #[test]
    fn passwords_controls_and_rows_fit_without_overlap_at_480x400_and_1280x800() {
        let pws = [PasswordMeta {
            id: 9,
            origin: "https://comptes.exemple.fr/connexion".into(),
            username: "alice@exemple.fr".into(),
            updated_at_ms: 1,
        }];
        let data = PageData {
            passwords: &pws,
            os_vault_name: "Trousseau macOS",
            ..PageData::default()
        };

        for layout in [LayoutMode::Horizontal, LayoutMode::Compact] {
            let mut b = browser(layout);
            b.settings.bookmarks_bar_mode = BookmarksBarMode::Always;
            b.navigate_active(InternalPage::Passwords.url(), 1);

            for (w, h) in [(480.0, 400.0), (1280.0, 800.0)] {
                let f = render(&b, &UiState::default(), data, w, h);
                let rc = f.content_rect;
                let actions = [
                    UiAction::OpenAddPassword,
                    UiAction::ImportPasswordsCsv,
                    UiAction::ToggleOsKeychainSync,
                    UiAction::ImportFromOsKeychain,
                    UiAction::ToggleRevealPassword(9),
                    UiAction::CopyPassword(9),
                    UiAction::DeletePassword(9),
                ];
                let mut rects = Vec::new();
                for action in &actions {
                    let rect = hit_rect(&f, action);
                    assert!(
                        rect.x >= rc.x - 0.5
                            && rect.x + rect.width <= rc.x + rc.width + 0.5
                            && rect.y >= rc.y - 0.5
                            && rect.y + rect.height <= rc.y + rc.height + 0.5,
                        "{action:?} hors content_rect à {w}x{h} ({layout:?}): {rect:?} vs {rc:?}"
                    );
                    let (cx, cy) = center(rect);
                    assert_eq!(
                        f.hit_test_main(cx, cy).as_ref(),
                        Some(action),
                        "clic {action:?} à {w}x{h}"
                    );
                    for prev in &rects {
                        assert!(
                            !rects_overlap(*prev, rect),
                            "chevauchement de boutons à {w}x{h}: {prev:?} vs {rect:?}"
                        );
                    }
                    rects.push(rect);
                }
                let secret = f
                    .main_list
                    .texts
                    .iter()
                    .find(|t| t.text.contains("••••"))
                    .expect("secret masqué affiché");
                let secret_rc = Rect {
                    x: secret.x,
                    y: secret.y,
                    width: secret.max_width,
                    height: secret.max_height,
                };
                let reveal_rc = hit_rect(&f, &UiAction::ToggleRevealPassword(9));
                assert!(
                    !rects_overlap(secret_rc, reveal_rc),
                    "le secret chevauche Afficher à {w}x{h}: {secret_rc:?} vs {reveal_rc:?}"
                );
            }
        }
    }

    #[test]
    fn newtab_keeps_add_shortcut_accessible_at_480x400_and_when_many_bookmarks_exist() {
        let mut b = browser(LayoutMode::Horizontal);
        b.settings.bookmarks_bar_mode = BookmarksBarMode::default();
        let bookmarks: Vec<Bookmark> = (1..=12)
            .map(|id| Bookmark {
                id,
                url: format!("https://fav-{id}.exemple.fr/"),
                title: format!("Favori {id}"),
                folder: String::new(),
                folder_id: BOOKMARKS_BAR_FOLDER_ID,
                created_at_ms: 1,
                position: id,
            })
            .collect();
        let data = PageData {
            bookmarks: &bookmarks,
            ..PageData::default()
        };
        for (w, h) in [(480.0, 400.0), (1280.0, 800.0)] {
            let f = render(&b, &UiState::default(), data, w, h);
            let rc = f.content_rect;
            let add = hit_rect(&f, &UiAction::OpenAddShortcut);
            assert!(
                contains(&rc, add.x + 1.0, add.y + 1.0)
                    && add.x + add.width <= rc.x + rc.width + 0.5
                    && add.y + add.height <= rc.y + rc.height + 0.5,
                "tuile Ajouter hors écran à {w}x{h}: {add:?} vs {rc:?}"
            );
            let (ax, ay) = center(add);
            assert_eq!(f.hit_test_main(ax, ay), Some(UiAction::OpenAddShortcut));
        }
    }

    #[test]
    fn memory_and_split_picker_avoid_overlap_and_blank_empty_state_at_480x400() {
        let mut b = browser(LayoutMode::Horizontal);
        let pinned = b.open_url_in_new_tab("https://shop.test/checkout", 1);
        b.toggle_pin(pinned);
        b.open_url_in_new_tab("https://site.test/article", 2);
        b.navigate_active(InternalPage::Memory.url(), 3);

        let f = render(&b, &UiState::default(), PageData::default(), 480.0, 400.0);
        let pin_rc = hit_rect(&f, &UiAction::TogglePinTab(pinned));
        for label in ["Sensible", "Épinglé"] {
            if let Some(span) = f.main_list.texts.iter().find(|t| t.text == label) {
                assert!(
                    span.x + span.max_width <= pin_rc.x + 0.5,
                    "badge {label} chevauche Épingler à 480x400: {} > {}",
                    span.x + span.max_width,
                    pin_rc.x
                );
            }
        }

        // SplitPicker sans onglet candidat disponible.
        let mut sb = browser(LayoutMode::Compact);
        sb.navigate_active("https://unique.exemple.fr", 1);
        sb.set_active_split_layout(SplitLayout::TwoColumns, 2);
        let sf = render(&sb, &UiState::default(), PageData::default(), 480.0, 400.0);
        assert!(
            sf.main_list
                .texts
                .iter()
                .any(|t| t.text.contains("Aucun autre onglet")),
            "état vide du sélecteur Split View absent"
        );

        // Downloads : indication d'état vide et absence de chevauchement en largeur étroite.
        let mut db = browser(LayoutMode::Vertical);
        db.navigate_active(InternalPage::Downloads.url(), 1);
        let df_empty = render(&db, &UiState::default(), PageData::default(), 480.0, 400.0);
        assert!(
            df_empty
                .main_list
                .texts
                .iter()
                .any(|t| t.text.contains("téléchargez")),
            "indication utile absente de l’état vide des téléchargements"
        );
        let dls = [DownloadItem {
            id: 1,
            url: "https://exemple.fr/archive.tar.gz".into(),
            filename: "archive-longue-2026.tar.gz".into(),
            path: "/Users/test/Downloads/archive-longue-2026.tar.gz".into(),
            status: DownloadStatus::InProgress,
            started_at_ms: 1,
            received_bytes: 0,
            total_bytes: 0,
        }];
        let df = render(
            &db,
            &UiState::default(),
            PageData {
                downloads: &dls,
                ..PageData::default()
            },
            480.0,
            400.0,
        );
        let name_span = df
            .main_list
            .texts
            .iter()
            .find(|t| t.text.contains("archive"))
            .expect("nom du fichier affiché");
        let status_span = df
            .main_list
            .texts
            .iter()
            .find(|t| t.text.contains("En cours"))
            .expect("statut affiché");
        assert!(
            !rects_overlap(
                Rect {
                    x: name_span.x,
                    y: name_span.y,
                    width: name_span.max_width,
                    height: name_span.max_height,
                },
                Rect {
                    x: status_span.x,
                    y: status_span.y,
                    width: status_span.max_width,
                    height: status_span.max_height,
                }
            ),
            "nom et statut du téléchargement se chevauchent à 480x400 Vertical"
        );
    }

    #[test]
    /// Balayage des pages internes (vides, remplies, recherche infructueuse) : aucune action
    /// rognée ou masquée par un autre élément, aucun texte hors du contenu ni coupé sans « … ».
    /// Les lignes partiellement visibles d'une liste défilante restent permises.
    fn internal_pages_have_no_cut_text_or_hidden_actions_from_480x400_to_1280x800() {
        use crate::draw::approx_text_width;
        let hist: Vec<HistoryEntry> = (0..30)
            .map(|i| HistoryEntry {
                id: i,
                url: format!("https://www.site-tres-long-numero-{i}.exemple.fr/chemin/article?x=1"),
                title: format!("Un titre de page relativement long pour l’entrée numéro {i}"),
                visit_count: 3,
                last_visited_ms: 1,
            })
            .collect();
        let pws: Vec<PasswordMeta> = (0..6)
            .map(|i| PasswordMeta {
                id: i,
                origin: format!("https://comptes-{i}.exemple.fr/connexion"),
                username: format!("utilisateur.{i}@exemple.fr"),
                updated_at_ms: 1,
            })
            .collect();
        let dls: Vec<DownloadItem> = (0..4)
            .map(|i| DownloadItem {
                id: i,
                url: "https://exemple.fr/a".into(),
                filename: format!("rapport-annuel-tres-long-{i}.pdf"),
                path: format!("/Users/test/Downloads/rapport-annuel-tres-long-{i}.pdf"),
                status: if i == 0 {
                    DownloadStatus::Failed("réseau interrompu".into())
                } else {
                    DownloadStatus::Completed
                },
                started_at_ms: 1,
                received_bytes: 0,
                total_bytes: 0,
            })
            .collect();
        let bms: Vec<Bookmark> = (1..=14)
            .map(|id| Bookmark {
                id,
                url: format!("https://fav-{id}.exemple.fr/"),
                title: format!("Favori numéro {id} au titre long"),
                folder: String::new(),
                folder_id: BOOKMARKS_BAR_FOLDER_ID,
                created_at_ms: 1,
                position: id,
            })
            .collect();
        let full = PageData {
            history: &hist,
            passwords: &pws,
            downloads: &dls,
            bookmarks: &bms,
            os_vault_name: "Trousseau macOS",
            ..PageData::default()
        };
        let pages = [
            InternalPage::NewTab,
            InternalPage::Memory,
            InternalPage::Settings,
            InternalPage::History,
            InternalPage::Bookmarks,
            InternalPage::Passwords,
            InternalPage::Downloads,
            InternalPage::Import,
            InternalPage::Extensions,
            InternalPage::Welcome,
        ];
        let mut report = Vec::new();
        for page in pages {
            for layout in LayoutMode::ALL {
                for (w, h) in [
                    (480.0, 400.0),
                    (640.0, 480.0),
                    (800.0, 600.0),
                    (1280.0, 800.0),
                ] {
                    let search_ui = UiState {
                        history_search: "introuvable".into(),
                        bookmarks_search: "introuvable".into(),
                        settings_search: "introuvable".into(),
                        ..UiState::default()
                    };
                    for (dname, data, ui) in [
                        ("vide", PageData::default(), UiState::default()),
                        ("plein", full, UiState::default()),
                        ("recherche", PageData::default(), search_ui),
                    ] {
                        let mut b = browser(layout);
                        b.settings.compact_hint_dismissed = true;
                        b.navigate_active(page.url(), 1);
                        let f = render(&b, &ui, data, w, h);
                        let rc = f.content_rect;
                        let tag = format!("{page:?} {layout:?} {w}x{h} {dname}");
                        for t in &f.main_list.texts {
                            let inside = t.x >= rc.x - 1.0 && t.y >= rc.y - 1.0;
                            if !inside || t.text.trim().is_empty() {
                                continue;
                            }
                            let (eff_x, eff_y, eff_r, eff_b) = match t.clip_rect {
                                Some(c) => (
                                    t.x.max(c[0]),
                                    t.y.max(c[1]),
                                    (t.x + t.max_width).min(c[0] + c[2]),
                                    (t.y + t.max_height).min(c[1] + c[3]),
                                ),
                                None => (t.x, t.y, t.x + t.max_width, t.y + t.max_height),
                            };
                            if eff_r > eff_x
                                && eff_b > eff_y
                                && (eff_r > rc.x + rc.width + 1.0
                                    || (eff_b > rc.y + rc.height + 1.0 && eff_y < rc.y + rc.height))
                            {
                                report.push(format!(
                                    "{tag}: TEXTE DEBORDE {:?} x={} w={} y={} h={} rc={:?}",
                                    t.text, t.x, t.max_width, t.y, t.max_height, rc
                                ));
                            }
                            if t.single_line
                                && !t.text.ends_with('…')
                                && approx_text_width(&t.text, t.size) * 0.9 > t.max_width + 2.0
                            {
                                report.push(format!(
                                    "{tag}: TEXTE COUPE {:?} natural~{:.0} max_w={:.0}",
                                    t.text,
                                    approx_text_width(&t.text, t.size),
                                    t.max_width
                                ));
                            }
                        }
                        let mut seen = Vec::new();
                        for hb in &f.hit_boxes {
                            let r0 = hb.rect;
                            let inter = r0.x < rc.x + rc.width
                                && r0.x + r0.width > rc.x
                                && r0.y < rc.y + rc.height
                                && r0.y + r0.height > rc.y;
                            if !inter
                                || matches!(hb.action, UiAction::NoOp)
                                || seen.contains(&hb.action)
                            {
                                continue;
                            }
                            seen.push(hb.action.clone());
                            if r0.x < rc.x - 0.5
                                || r0.x + r0.width > rc.x + rc.width + 0.5
                                || r0.y + r0.height > rc.y + rc.height + 0.5
                            {
                                report
                                    .push(format!("{tag}: ACTION ROGNEE {:?} {:?}", hb.action, r0));
                            }
                            let (cx, cy) = center(r0);
                            if contains(&rc, cx, cy) {
                                let got = f.hit_test_main(cx, cy);
                                if got.as_ref() != Some(&hb.action) {
                                    // une cible plus petite au-dessus (ex. ×) est normale si elle est contenue
                                    let cover = got.as_ref().and_then(|g| {
                                        f.hit_boxes
                                            .iter()
                                            .rev()
                                            .find(|o| &o.action == g && contains(&o.rect, cx, cy))
                                            .map(|o| o.rect)
                                    });
                                    let nested = cover.is_some_and(|c| {
                                        c.width * c.height < r0.width * r0.height * 0.5
                                    });
                                    if !nested {
                                        report.push(format!(
                                            "{tag}: ACTION MASQUEE {:?} par {:?} {:?}",
                                            hb.action, got, r0
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        report.sort();
        report.dedup();
        assert!(
            report.is_empty(),
            "{} défaut(s) :\n{}",
            report.len(),
            report.join("\n")
        );
    }
}
