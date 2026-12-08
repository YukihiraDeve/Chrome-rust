//! Pages internes (`NewTab`, `Memory`, `Settings`, `History`, `Bookmarks`, `Passwords`, `Downloads`) et Mode Lecture, dessinées dans `content_rect`.

use imagine_core::{
    DownloadStatus, EngineKind, InternalPage, LayoutMode, Lifecycle, MemoryPressure, ResolvedTheme, TabMeta, ThemeMode,
};
use imagine_engine::{ReaderBlock, Rect};
use imagine_gpu::{FontWeight, Quad, TextAlign, TextSpan};
use imagine_platform::format_bytes;

use crate::draw::{approx_text_width, r, short_host, truncate, Painter};
use crate::layout::RenderInput;
use crate::state::UiAction;

pub fn draw_page(p: &mut Painter, input: &RenderInput<'_>, tab: &TabMeta, rc: Rect) {
    match tab.engine {
        EngineKind::Native => match InternalPage::from_url(&tab.url) {
            Some(InternalPage::Memory) => draw_memory(p, input, rc),
            Some(InternalPage::Settings) => draw_settings(p, input, rc),
            Some(InternalPage::History) => draw_history(p, input, rc),
            Some(InternalPage::Bookmarks) => draw_bookmarks(p, input, rc),
            Some(InternalPage::Passwords) => draw_passwords(p, input, rc),
            Some(InternalPage::Downloads) => draw_downloads(p, input, rc),
            Some(InternalPage::Import) => draw_import(p, input, rc),
            _ => draw_newtab(p, input, rc),
        },
        EngineKind::Reader => draw_reader(p, input, rc),
        EngineKind::WebView => {}
    }
}

// ───────────────────────────── Nouvel onglet ─────────────────────────────

fn draw_newtab(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    if rc.width < 40.0 || rc.height < 30.0 {
        return;
    }
    let pal = p.pal;
    let cx = rc.x + rc.width / 2.0;
    let compact = rc.height < 220.0;
    let (bar_y, bar_h) = if compact {
        let top = 4.0_f32.min(rc.height - 30.0);
        (rc.y + top, 32.0_f32.min(rc.height - top))
    } else {
        let top = rc.y + (rc.height * 0.2).max(24.0);
        p.logo(r(cx - 27.0, top, 54.0, 54.0), 14.0, 20.0);
        (top + 82.0, 46.0)
    };

    let bw = 560.0_f32.min(rc.width - 48.0).max(200.0).min(rc.width);
    let bar = r(cx - bw / 2.0, bar_y, bw, bar_h);
    p.push_quad(
        Quad::rounded(bar.x, bar.y, bar.width, bar.height, pal.surface_alt, bar.height / 2.0)
            .with_border(pal.border, 1.0)
            .with_shadow(pal.shadow.with_alpha(pal.shadow.a * 0.35), 16.0, 4.0),
    );
    p.magnifier(bar.x + 14.0, bar.y + (bar.height - 15.0) / 2.0, pal.text_muted);
    let badge_space = if bar.width >= 300.0 { 90.0 } else { 8.0 };
    let text_w = (bar.width - 38.0 - badge_space).max(0.0);
    if text_w >= 8.0 {
        let label = truncate("Rechercher avec Google ou saisir une adresse", (text_w / 7.5) as usize);
        p.label(r(bar.x + 38.0, bar.y, text_w, bar.height), &label, 14.0, pal.text_muted);
    }
    if badge_space > 8.0 {
        p.pill_badge(r(bar.x + bar.width - 80.0, bar.y + (bar.height - 26.0) / 2.0, 64.0, 26.0), &input.browser.settings.search_engine_name, 11.0);
    }
    p.hit(bar, UiAction::OpenOmnibox);

    // Rangée de raccourcis + tuile « Ajouter ».
    let (tw, th, gap) = if compact { (32.0, 54.0, 12.0) } else { (56.0, 88.0, 24.0) };
    let count = input.browser.shortcuts.len() + 1;
    let margin = if compact { 16.0 } else { 48.0 };
    let per_row = (((rc.width - margin + gap) / (tw + gap)).floor() as usize).max(1);
    let mut y = bar.y + bar.height + if compact { 6.0 } else { 40.0 };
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
                let fill = if hov { pal.surface_hover } else { pal.surface_alt };
                p.bordered(tile, fill, 14.0, pal.border);
                p.centered(tile, &s.monogram, 18.0, pal.text_secondary, FontWeight::SemiBold);
                let label_len = if compact { 7 } else { 12 };
                p.centered(label, &truncate(&s.title, label_len), 12.0, pal.text_secondary, FontWeight::Medium);
                p.hit(tile, open);
                if hov {
                    p.icon_button(r(tile.x + tw - 20.0, tile.y + 2.0, 18.0, 18.0), "×", pal.text_muted, rm);
                }
            } else {
                p.push_quad(
                    Quad::rounded(tile.x, tile.y, tile.width, tile.height, pal.surface_alt.with_alpha(0.0), 14.0)
                        .with_dashed_border(pal.border_strong, 1.5),
                );
                p.centered(tile, "+", 24.0, pal.text_secondary, FontWeight::Regular);
                p.centered(label, "Ajouter", 12.0, pal.text_secondary, FontWeight::Medium);
                p.hit(tile, UiAction::OpenAddShortcut);
            }
        }
        y += th + gap;
    }

    if input.ui.add_shortcut_open {
        // Modale dans la couche overlay : aucun texte de la page ne traverse.
        let mut modal = Painter::new(imagine_gpu::Color::TRANSPARENT, pal, input.ui.hovered_action.clone());
        let scrim = imagine_gpu::Color::from_hex_alpha(0x000000, if input.theme == ResolvedTheme::Dark { 0.30 } else { 0.08 });
        modal.quad(rc, scrim, 0.0);
        modal.hit(rc, UiAction::NoOp);
        let fw = 400.0_f32.min(rc.width - 16.0);
        let fh = 196.0;
        draw_add_form(&mut modal, input, r(cx - fw / 2.0, rc.y + ((rc.height - fh) / 2.0).max(8.0), fw, fh));
        p.append_as_overlay(modal);
    }
}

fn draw_add_form(p: &mut Painter, input: &RenderInput<'_>, form: Rect) {
    let pal = p.pal;
    let ui = input.ui;
    p.push_quad(
        Quad::rounded(form.x, form.y, form.width, form.height, pal.overlay_bg, 14.0)
            .with_border(pal.border_strong, 1.0)
            .with_shadow(pal.shadow, 24.0, 8.0),
    );
    p.label(r(form.x + 20.0, form.y + 8.0, form.width - 40.0, 34.0), "+ Ajouter un raccourci", 14.0, pal.text_primary);
    let fields = [
        ("Titre", &ui.add_shortcut_title, false, UiAction::FocusAddShortcutTitle),
        ("URL", &ui.add_shortcut_url, true, UiAction::FocusAddShortcutUrl),
    ];
    for (i, (label, value, is_url, action)) in fields.into_iter().enumerate() {
        let f = r(form.x + 20.0, form.y + 46.0 + i as f32 * 44.0, form.width - 40.0, 36.0);
        let focused = ui.add_shortcut_focus_url == is_url;
        let bd = if focused { pal.accent_bright } else { pal.border };
        p.bordered(f, pal.surface_alt, 9.0, bd);
        let shown = if value.is_empty() { label.to_string() } else if focused { format!("{value}|") } else { value.clone() };
        let c = if value.is_empty() { pal.text_muted } else { pal.text_primary };
        p.label(r(f.x + 12.0, f.y, f.width - 24.0, f.height), &shown, 13.0, c);
        p.hit(f, action);
    }
    let by = form.y + form.height - 50.0;
    let cancel = r(form.x + form.width - 20.0 - 96.0 - 8.0 - 84.0, by, 84.0, 34.0);
    let ok = r(form.x + form.width - 20.0 - 96.0, by, 96.0, 34.0);
    p.bordered(cancel, pal.surface_alt, 9.0, pal.border);
    p.centered(cancel, "Annuler", 13.0, pal.text_secondary, FontWeight::Medium);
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

fn protection_badges(t: &TabMeta) -> Vec<&'static str> {
    let pr = &t.protection;
    [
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

fn column(rc: Rect, max_w: f32) -> Rect {
    let w = max_w.min(rc.width - 48.0).max(100.0).min(rc.width);
    r(rc.x + (rc.width - w) / 2.0, rc.y + 28.0, w, rc.height - 28.0)
}

fn draw_memory(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let col = column(rc, 960.0);
    p.text_ex(r(col.x, col.y, col.width, 34.0), "Moniteur Mémoire — Imagine", 22.0, pal.text_primary, FontWeight::Bold, TextAlign::Left);
    let free = r(col.x + col.width - 130.0, col.y + 34.0, 130.0, 30.0);
    let eco = r(free.x - 8.0 - 130.0, free.y, 130.0, free.height);
    let eco_action = UiAction::ToggleEcoMode;
    if input.browser.settings.memory_policy.max_live_webviews <= 1 {
        p.quad(eco, pal.accent, 15.0);
        p.centered(eco, "Mode Éco : ON", 12.5, pal.on_accent, FontWeight::SemiBold);
    } else {
        let fill = if p.is_hovered(&eco_action) { pal.surface_hover } else { pal.surface_alt };
        p.bordered(eco, fill, 15.0, pal.border);
        p.centered(eco, "Mode Éco : OFF", 12.5, pal.text_secondary, FontWeight::SemiBold);
    }
    p.hit(eco, eco_action);
    let free_action = UiAction::HibernateAllBackground;
    let free_fill = if p.is_hovered(&free_action) { pal.accent_bright } else { pal.accent };
    p.quad(free, free_fill, 15.0);
    p.centered(free, "Libérer RAM", 12.5, pal.on_accent, FontWeight::SemiBold);
    p.hit(free, free_action);
    let m = &input.memory;
    p.label(r(col.x, free.y, eco.x - col.x - 8.0, free.height), &format!("Mesure : {}", m.metric_name), 12.5, pal.text_muted);

    let pressure = match m.pressure {
        MemoryPressure::Normal => "Normale",
        MemoryPressure::Warning => "Élevée",
        MemoryPressure::Critical => "Critique",
    };
    let kpis = [
        ("RAM Totale", format_bytes(m.total_bytes)),
        ("App", format_bytes(m.app_bytes)),
        ("Sous-processus Web", format!("{} ({})", format_bytes(m.web_subprocesses_bytes), m.subprocess_count)),
        ("Pression OS", pressure.to_string()),
    ];
    let gap = 12.0;
    let kw = (col.width - 3.0 * gap) / 4.0;
    let ky = col.y + 68.0;
    for (i, (label, value)) in kpis.iter().enumerate() {
        let c = r(col.x + i as f32 * (kw + gap), ky, kw, 78.0);
        p.bordered(c, pal.surface, 12.0, pal.border);
        p.label(r(c.x + 16.0, c.y + 10.0, c.width - 32.0, 22.0), label, 12.0, pal.text_muted);
        p.text_ex(r(c.x + 16.0, c.y + 34.0, c.width - 32.0, 34.0), value, 19.0, pal.text_primary, FontWeight::SemiBold, TextAlign::Left);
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
        let title = if t.title.is_empty() { t.url.as_str() } else { t.title.as_str() };
        let active = input.browser.active_tab == Some(t.id);
        if active {
            p.quad(row, pal.surface, 8.0);
        }
        let w0 = cols[1] - cols[0] - 8.0;
        p.label(r(cols[0] + 10.0, y, w0, 48.0), &truncate(title, (w0 / 7.0) as usize), 13.0, pal.text_primary);
        p.label(r(cols[1], y, cols[2] - cols[1], 48.0), engine_label(t.engine), 12.5, pal.text_secondary);
        p.label(r(cols[2], y, cols[3] - cols[2], 48.0), lifecycle_label(t.lifecycle), 12.5, pal.text_secondary);
        let mut bx = cols[3];
        for b in protection_badges(t) {
            let bw = approx_text_width(b, 10.5) + 14.0;
            p.badge(r(bx, y + 14.0, bw, 20.0), b, 10.5);
            bx += bw + 4.0;
        }
        p.label(r(cols[4], y, cols[5] - cols[4], 48.0), &format_bytes(t.approx_ram_bytes), 12.5, pal.text_secondary);
        // Actions.
        let pin = r(cols[5], y + 9.0, 84.0, 30.0);
        p.bordered(pin, pal.surface_alt, 8.0, pal.border);
        let pin_label = if t.protection.pinned { "Désépingler" } else { "Épingler" };
        p.centered(pin, pin_label, 11.5, pal.text_secondary, FontWeight::Medium);
        p.hit(pin, UiAction::TogglePinTab(t.id));
        let hib = r(cols[5] + 90.0, y + 9.0, 78.0, 30.0);
        let can = t.engine != EngineKind::Native && !active && t.lifecycle != Lifecycle::Hibernated;
        p.bordered(hib, pal.surface_alt, 8.0, pal.border);
        let c = if can { pal.text_secondary } else { pal.text_muted.with_alpha(0.5) };
        p.centered(hib, "Hiberner", 11.5, c, FontWeight::Medium);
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

// ───────────────────────────── Réglages ─────────────────────────────

const SETTINGS_HEADER_H: f32 = 76.0;
const SETTINGS_SECTION_TITLE_H: f32 = 24.0;
const SETTINGS_SECTION_GAP: f32 = 22.0;
const SETTINGS_ROW_H: f32 = 68.0;
const SETTINGS_SECTION_ROWS: [usize; 4] = [2, 3, 2, 2];
const SETTINGS_LINK_H: f32 = 32.0;
const SETTINGS_LINK_GAP: f32 = 8.0;
const SETTINGS_LINKS: [(&str, InternalPage); 4] = [
    ("Favoris", InternalPage::Bookmarks),
    ("Historique", InternalPage::History),
    ("Mots de passe", InternalPage::Passwords),
    ("Importer un navigateur", InternalPage::Import),
];

fn settings_column(rc: Rect) -> Rect {
    column(rc, 880.0)
}

fn settings_links_per_row(col: Rect) -> usize {
    if col.width >= 480.0 { 4 } else { 2 }
}

pub fn settings_scroll_limit(rc: Rect) -> f32 {
    let col = settings_column(rc);
    let sections_h: f32 = SETTINGS_SECTION_ROWS.iter()
        .map(|&rows| SETTINGS_SECTION_TITLE_H + rows as f32 * SETTINGS_ROW_H + SETTINGS_SECTION_GAP)
        .sum();
    let link_rows = (SETTINGS_LINKS.len() / settings_links_per_row(col)) as f32;
    let links_h = link_rows * (SETTINGS_LINK_H + SETTINGS_LINK_GAP) - SETTINGS_LINK_GAP;
    (col.y - rc.y + SETTINGS_HEADER_H + sections_h + links_h + 20.0 - rc.height).max(0.0)
}

enum SettingControl<'a> {
    Segments(&'a [(&'a str, bool, UiAction)]),
    Switch(bool, UiAction),
    Stepper(usize),
    Buttons(&'a [(&'a str, UiAction)]),
}

type SettingRow<'a> = (&'a str, &'a str, SettingControl<'a>);

fn draw_settings(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let col = settings_column(rc);
    if col.width < 88.0 {
        return;
    }
    let mut y = col.y - input.ui.page_scroll_y.clamp(0.0, settings_scroll_limit(rc));
    let head = r(col.x, y, col.width, 34.0);
    if fits(rc, head) {
        p.text_ex(head, "Réglages", 24.0, pal.text_primary, FontWeight::Bold, TextAlign::Left);
    }
    let subtitle = r(col.x, y + 34.0, col.width, 22.0);
    if fits(rc, subtitle) {
        p.label(subtitle, &settings_label("Personnalisez l'apparence, la confidentialité, les performances et vos données", col.width, 13.0), 13.0, pal.text_muted);
    }
    y += SETTINGS_HEADER_H;

    let s = &input.browser.settings;
    let vault = format!("Synchronisation {}", input.data.os_vault_name);
    use SettingControl::{Buttons, Segments, Stepper, Switch};
    let appearance: [SettingRow<'_>; SETTINGS_SECTION_ROWS[0]] = [
        (
            "Disposition des onglets",
            "Barre supérieure classique ou barre latérale verticale",
            Segments(&[
                ("Horizontale", s.layout == LayoutMode::Horizontal, UiAction::SetLayout(LayoutMode::Horizontal)),
                ("Verticale", s.layout == LayoutMode::Vertical, UiAction::SetLayout(LayoutMode::Vertical)),
            ]),
        ),
        (
            "Thème",
            "Adapte les couleurs au système ou force un mode",
            Segments(&[
                ("Système", s.theme == ThemeMode::System, UiAction::SetTheme(ThemeMode::System)),
                ("Clair", s.theme == ThemeMode::Light, UiAction::SetTheme(ThemeMode::Light)),
                ("Sombre", s.theme == ThemeMode::Dark, UiAction::SetTheme(ThemeMode::Dark)),
            ]),
        ),
    ];
    let performance: [SettingRow<'_>; SETTINGS_SECTION_ROWS[1]] = [
        ("Mode Éco", "Limite à 1 seule WebView active pour réduire la RAM", Switch(s.memory_policy.max_live_webviews <= 1, UiAction::ToggleEcoMode)),
        ("WebViews vivantes (max)", "Onglets web gardés prêts en mémoire en parallèle", Stepper(s.memory_policy.max_live_webviews)),
        ("Moniteur Mémoire", "Inspecter la mémoire par onglet et libérer la RAM", Buttons(&[("Ouvrir", UiAction::OpenInternalPage(InternalPage::Memory))])),
    ];
    let privacy: [SettingRow<'_>; SETTINGS_SECTION_ROWS[2]] = [
        ("Bloqueur de traqueurs", "Bloque les domaines publicitaires et trackers réseau", Switch(s.adblock_enabled, UiAction::ToggleAdblock)),
        ("Suggestions Google", "Affiche les suggestions de recherche dans l'Omnibox", Switch(s.google_suggestions_enabled, UiAction::ToggleGoogleSuggestions)),
    ];
    let data: [SettingRow<'_>; SETTINGS_SECTION_ROWS[3]] = [
        (&vault, "Enregistre et remplit via le coffre du système", Switch(s.sync_os_keychain, UiAction::ToggleOsKeychainSync)),
        (
            "Google Password Manager",
            "Exportez vos mots de passe Google en CSV puis importez-les",
            Buttons(&[("Ouvrir Google", UiAction::OpenGooglePasswordManager), ("Importer CSV…", UiAction::ImportPasswordsCsv)]),
        ),
    ];
    for (title, rows) in [
        ("APPARENCE", appearance.as_slice()),
        ("PERFORMANCE & MÉMOIRE", performance.as_slice()),
        ("CONFIDENTIALITÉ & RECHERCHE", privacy.as_slice()),
        ("MOTS DE PASSE & DONNÉES", data.as_slice()),
    ] {
        let title_rect = r(col.x, y, col.width, SETTINGS_SECTION_TITLE_H);
        if fits(rc, title_rect) {
            p.text_ex(title_rect, &settings_label(title, col.width, 12.0), 12.0, pal.text_muted, FontWeight::SemiBold, TextAlign::Left);
        }
        y += title_rect.height;
        let card = r(col.x, y, col.width, rows.len() as f32 * SETTINGS_ROW_H);
        let top = card.y.max(rc.y);
        let bottom = (card.y + card.height).min(rc.y + rc.height);
        if bottom > top {
            p.bordered(r(card.x, top, card.width, bottom - top), pal.surface, 12.0, pal.border);
            for (i, setting) in rows.iter().enumerate() {
                let row = r(card.x, y + i as f32 * SETTINGS_ROW_H, card.width, SETTINGS_ROW_H);
                let separator = r(row.x + 8.0, row.y, row.width - 16.0, 1.0);
                if i > 0 && fits(rc, separator) {
                    p.separator_h(separator.x, separator.y, separator.width);
                }
                draw_setting_row(p, rc, row, setting);
            }
        }
        y += card.height + SETTINGS_SECTION_GAP;
    }

    let per_row = settings_links_per_row(col);
    let link_w = (col.width - (per_row - 1) as f32 * SETTINGS_LINK_GAP) / per_row as f32;
    for (i, (label, page)) in SETTINGS_LINKS.into_iter().enumerate() {
        let link = r(
            col.x + (i % per_row) as f32 * (link_w + SETTINGS_LINK_GAP),
            y + (i / per_row) as f32 * (SETTINGS_LINK_H + SETTINGS_LINK_GAP),
            link_w,
            SETTINGS_LINK_H,
        );
        if fits(rc, link) {
            let action = UiAction::OpenInternalPage(page);
            let fill = if p.is_hovered(&action) { pal.surface_hover } else { pal.surface_alt };
            p.bordered(link, fill, link.height / 2.0, pal.border);
            p.centered(link, &settings_label(label, link.width - 12.0, 12.0), 12.0, pal.text_secondary, FontWeight::Medium);
            p.hit(link, action);
        }
    }
}

fn settings_label(label: &str, width: f32, size: f32) -> String {
    truncate(label, (width / (size * 0.56)).floor() as usize)
}

fn draw_setting_row(p: &mut Painter, rc: Rect, row: Rect, (title, description, control): &SettingRow<'_>) {
    let pal = p.pal;
    let compact = row.width < 460.0;
    let padding = if compact { 8.0 } else { 16.0 };
    let inner_w = row.width - 2.0 * padding;
    let control_w = match control {
        SettingControl::Segments(segments) => 78.0 * segments.len() as f32,
        SettingControl::Switch(..) => 46.0,
        SettingControl::Stepper(_) => 100.0,
        SettingControl::Buttons(buttons) if buttons.len() == 1 => 88.0,
        SettingControl::Buttons(_) => 216.0,
    }.min(inner_w);
    let control_h = if matches!(control, SettingControl::Switch(..)) { 26.0 } else { 32.0 };
    let control_y = if compact { row.y + 30.0 } else { row.y + (row.height - control_h) / 2.0 };
    let controls = r(row.x + row.width - padding - control_w, control_y, control_w, control_h);
    let text_w = if compact { inner_w } else { inner_w - control_w - 12.0 };
    let ty = row.y + if compact { 4.0 } else { 12.0 };
    let label = r(row.x + padding, ty, text_w, 22.0);
    if fits(rc, label) {
        p.text_ex(label, &settings_label(title, text_w, 14.0), 14.0, pal.text_primary, FontWeight::SemiBold, TextAlign::Left);
    }
    let sub = r(label.x, label.y + label.height, text_w, 22.0);
    if !compact && fits(rc, sub) {
        p.label(sub, &settings_label(description, text_w, 12.0), 12.0, pal.text_muted);
    }
    if !fits(rc, controls) {
        return;
    }

    match control {
        SettingControl::Segments(items) => segmented(p, controls, items),
        SettingControl::Switch(on, action) => toggle(p, controls, *on, action.clone()),
        SettingControl::Stepper(value) => {
            let button_w = 28.0;
            let minus = r(controls.x, controls.y, button_w, controls.height);
            let plus = r(controls.x + controls.width - button_w, controls.y, button_w, controls.height);
            let count = r(minus.x + button_w, controls.y, controls.width - 2.0 * button_w, controls.height);
            small_button(p, minus, "-", UiAction::AdjustMaxLiveWebviews(-1));
            p.centered(count, &value.to_string(), 14.0, pal.text_primary, FontWeight::SemiBold);
            small_button(p, plus, "+", UiAction::AdjustMaxLiveWebviews(1));
        }
        SettingControl::Buttons(buttons) => {
            let gap = 6.0;
            let width = (controls.width - (buttons.len() - 1) as f32 * gap) / buttons.len() as f32;
            for (i, (label, action)) in buttons.iter().enumerate() {
                let button = r(controls.x + i as f32 * (width + gap), controls.y, width, controls.height);
                let label = settings_label(label, width - 8.0, 12.0);
                if *action == UiAction::ImportPasswordsCsv {
                    accent_button(p, button, &label, action.clone());
                } else {
                    small_button(p, button, &label, action.clone());
                }
            }
        }
    }
}

fn segmented(p: &mut Painter, rc: Rect, items: &[(&str, bool, UiAction)]) {
    let pal = p.pal;
    p.bordered(rc, pal.surface_alt, 9.0, pal.border);
    let width = (rc.width - 4.0) / items.len() as f32;
    for (i, (label, on, action)) in items.iter().enumerate() {
        let seg = r(rc.x + 2.5 + i as f32 * width, rc.y + 2.0, width - 1.0, rc.height - 4.0);
        if *on {
            p.quad(seg, pal.accent, 7.0);
        } else if p.is_hovered(action) {
            p.quad(seg, pal.surface_hover, 7.0);
        }
        let c = if *on { pal.on_accent } else { pal.text_secondary };
        p.centered(seg, &settings_label(label, width - 4.0, 12.0), 12.0, c, FontWeight::Medium);
        p.hit(seg, action.clone());
    }
}

fn toggle(p: &mut Painter, rc: Rect, on: bool, action: UiAction) {
    let pal = p.pal;
    p.quad(rc, if on { pal.accent } else { pal.border_strong }, 13.0);
    let kx = rc.x + if on { 23.0 } else { 3.0 };
    p.quad(r(kx, rc.y + 3.0, 20.0, 20.0), pal.on_accent, 10.0);
    p.hit(rc, action);
}

// ───────────────────────────── Historique / Favoris / Mots de passe / Téléchargements ─────────────────────────────

const LIST_ROW_H: f32 = 46.0;
const LIST_ROW_STEP: f32 = 50.0;

/// Titre de page (+ sous-titre optionnel) ; renvoie le `y` de fin d'en-tête.
fn page_header(p: &mut Painter, col: Rect, title: &str, subtitle: Option<&str>) {
    let pal = p.pal;
    p.text_ex(r(col.x, col.y, col.width, 34.0), title, 22.0, pal.text_primary, FontWeight::Bold, TextAlign::Left);
    if let Some(s) = subtitle {
        p.label(r(col.x, col.y + 34.0, col.width, 20.0), s, 12.5, pal.text_muted);
    }
}

fn empty_message(p: &mut Painter, col: Rect, top: f32, msg: &str) {
    let c = p.pal.text_muted;
    p.centered(r(col.x, top + 40.0, col.width, 30.0), msg, 13.5, c, FontWeight::Medium);
}

/// Cadre d'une ligne de liste (survol selon `hover_action`).
fn list_row(p: &mut Painter, row: Rect, hover_action: &UiAction) {
    let pal = p.pal;
    let fill = if p.is_hovered(hover_action) { pal.surface_hover } else { pal.surface };
    p.bordered(row, fill, 9.0, pal.border);
}

/// Bouton texte compact (bordure fine, rayon 8).
fn small_button(p: &mut Painter, rc: Rect, label: &str, action: UiAction) {
    let pal = p.pal;
    let fill = if p.is_hovered(&action) { pal.surface_hover } else { pal.surface_alt };
    p.bordered(rc, fill, 8.0, pal.border);
    p.centered(rc, label, 12.0, pal.text_secondary, FontWeight::Medium);
    p.hit(rc, action);
}

/// Itère les lignes visibles d'une liste scrollable ; `f(painter, index, row_rect)`.
#[allow(clippy::too_many_arguments)]
fn scroll_rows(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, col: Rect, top: f32, n: usize, step: f32, row_h: f32, mut f: impl FnMut(&mut Painter, usize, Rect)) {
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
    small_button(p, r(col.x + col.width - 104.0, col.y + 2.0, 104.0, 30.0), "Tout effacer", UiAction::ClearHistory);

    let field = r(col.x, col.y + 44.0, col.width, 36.0);
    let bd = if ui.history_search_focused { pal.accent_bright } else { pal.border };
    p.bordered(field, pal.surface_alt, 18.0, bd);
    p.magnifier(field.x + 16.0, field.y + 10.0, pal.text_muted);
    let (text, color) = if ui.history_search.is_empty() {
        ("Rechercher dans l'historique".to_string(), pal.text_muted)
    } else if ui.history_search_focused {
        (format!("{}|", ui.history_search), pal.text_primary)
    } else {
        (ui.history_search.clone(), pal.text_primary)
    };
    p.label(r(field.x + 42.0, field.y, field.width - 58.0, field.height), &text, 13.0, color);
    p.hit(field, UiAction::FocusHistorySearch);

    let q = ui.history_search.to_lowercase();
    let entries: Vec<_> = input
        .data
        .history
        .iter()
        .filter(|e| q.is_empty() || e.title.to_lowercase().contains(&q) || e.url.to_lowercase().contains(&q))
        .collect();
    let top = field.y + field.height + 16.0;
    if entries.is_empty() {
        empty_message(p, col, top, "Aucun historique trouvé");
        return;
    }
    scroll_rows(p, input, rc, col, top, entries.len(), LIST_ROW_STEP, LIST_ROW_H, |p, i, row| {
        let e = entries[i];
        list_row(p, row, &UiAction::OpenUrl(e.url.clone()));
        p.hit(row, UiAction::OpenUrl(e.url.clone()));
        let title = if e.title.is_empty() { short_host(&e.url) } else { e.title.clone() };
        let tw = row.width - 14.0 - 48.0;
        p.label(r(row.x + 14.0, row.y + 5.0, tw, 20.0), &truncate(&title, (tw / 7.0) as usize), 13.0, pal.text_primary);
        let visits = if e.visit_count == 1 { "1 visite".to_string() } else { format!("{} visites", e.visit_count) };
        p.label(r(row.x + 14.0, row.y + 24.0, tw, 16.0), &format!("{} · {}", short_host(&e.url), visits), 11.5, pal.text_muted);
        p.icon_button(r(row.x + row.width - 38.0, row.y + 9.0, 28.0, 28.0), "×", pal.text_muted, UiAction::DeleteHistoryEntry(e.id));
    });
}

fn draw_bookmarks(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let col = column(rc, 760.0);
    let items = input.data.bookmarks;
    page_header(p, col, "Favoris", None);
    p.pill_badge(r(col.x + col.width - 40.0, col.y + 6.0, 40.0, 22.0), &items.len().to_string(), 11.0);
    let top = col.y + 52.0;
    if items.is_empty() {
        empty_message(p, col, top, "Aucun favori — appuyez sur ⌘D ou cliquez sur ☆ dans la barre d'adresse");
        return;
    }
    scroll_rows(p, input, rc, col, top, items.len(), LIST_ROW_STEP, LIST_ROW_H, |p, i, row| {
        let b = &items[i];
        list_row(p, row, &UiAction::OpenUrl(b.url.clone()));
        p.hit(row, UiAction::OpenUrl(b.url.clone()));
        let host = short_host(&b.url);
        let mono: String = host.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".into());
        p.monogram(r(row.x + 12.0, row.y + 11.0, 24.0, 24.0), &mono, 11.0);
        let title = if b.title.is_empty() { host.clone() } else { b.title.clone() };
        let tw = row.width - 52.0 - 150.0;
        p.label(r(row.x + 48.0, row.y + 5.0, tw, 20.0), &truncate(&title, (tw / 7.0) as usize), 13.0, pal.text_primary);
        p.label(r(row.x + 48.0, row.y + 24.0, tw, 16.0), &host, 11.5, pal.text_muted);
        if !b.folder.is_empty() {
            p.label(r(row.x + row.width - 38.0 - 130.0, row.y, 124.0, row.height), &truncate(&b.folder, 16), 11.5, pal.text_muted);
        }
        p.icon_button(r(row.x + row.width - 38.0, row.y + 9.0, 28.0, 28.0), "×", pal.text_muted, UiAction::DeleteBookmark(b.id));
    });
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
    p.pill_badge(r(add.x - 12.0 - 208.0, col.y + 6.0, 208.0, 22.0), "Chiffrés · ChaCha20-Poly1305", 11.0);

    // Barre d'actions : import CSV, synchronisation et import du coffre du système.
    let vault = input.data.os_vault_name;
    let sync_on = input.browser.settings.sync_os_keychain;
    let sync_label = format!("Sync {vault} : {}", if sync_on { "Activée" } else { "Désactivée" });
    let import_label = format!("Importer {vault}");
    let mut bx = col.x;
    for (label, action) in [
        ("Importer CSV".to_string(), UiAction::ImportPasswordsCsv),
        (sync_label, UiAction::ToggleOsKeychainSync),
        (import_label, UiAction::ImportFromOsKeychain),
    ] {
        let bw = (approx_text_width(&label, 12.0) + 28.0).min((col.x + col.width - bx).max(60.0));
        small_button(p, r(bx, col.y + 40.0, bw, 28.0), &truncate(&label, (bw / 6.5) as usize), action);
        bx += bw + 8.0;
    }

    let items = input.data.passwords;
    let top = col.y + 84.0;
    if items.is_empty() {
        empty_message(p, col, top, "Aucun mot de passe enregistré");
    }
    scroll_rows(p, input, rc, col, top, items.len(), LIST_ROW_STEP, LIST_ROW_H, |p, i, row| {
        let it = &items[i];
        p.bordered(row, pal.surface, 9.0, pal.border);
        p.label(r(row.x + 14.0, row.y + 5.0, 230.0, 20.0), &truncate(&short_host(&it.origin), 30), 13.0, pal.text_primary);
        p.label(r(row.x + 14.0, row.y + 24.0, 230.0, 16.0), &truncate(&it.username, 32), 11.5, pal.text_muted);
        let shown = match &ui.revealed_password {
            Some((id, secret)) if *id == it.id => secret.clone(),
            _ => "••••••••••••".to_string(),
        };
        let revealed = matches!(&ui.revealed_password, Some((id, _)) if *id == it.id);
        p.label(r(row.x + 260.0, row.y, 180.0, row.height), &truncate(&shown, 24), 13.0, pal.text_secondary);
        let bx = row.x + row.width - 38.0;
        p.icon_button(r(bx, row.y + 9.0, 28.0, 28.0), "×", pal.text_muted, UiAction::DeletePassword(it.id));
        small_button(p, r(bx - 8.0 - 64.0, row.y + 8.0, 64.0, 30.0), "Copier", UiAction::CopyPassword(it.id));
        small_button(
            p,
            r(bx - 16.0 - 64.0 - 76.0, row.y + 8.0, 76.0, 30.0),
            if revealed { "Masquer" } else { "Afficher" },
            UiAction::ToggleRevealPassword(it.id),
        );
    });

    if ui.add_password_open {
        let mut modal = Painter::new(imagine_gpu::Color::TRANSPARENT, pal, ui.hovered_action.clone());
        let scrim = imagine_gpu::Color::from_hex_alpha(0x000000, if input.theme == ResolvedTheme::Dark { 0.30 } else { 0.08 });
        modal.quad(rc, scrim, 0.0);
        modal.hit(rc, UiAction::NoOp);
        let fw = 420.0_f32.min(rc.width - 16.0);
        let fh = 292.0;
        let form = r(rc.x + (rc.width - fw) / 2.0, rc.y + ((rc.height - fh) / 2.0).max(8.0), fw, fh);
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

fn accent_button(p: &mut Painter, rc: Rect, label: &str, action: UiAction) {
    let pal = p.pal;
    let fill = if p.is_hovered(&action) { pal.accent_bright } else { pal.accent };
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
        p.text_ex(head, "Importer dans Imagine", 22.0, pal.text_primary, FontWeight::Bold, TextAlign::Left);
        p.label(r(col.x, y + 34.0, col.width, 20.0), "Chrome · Safari · Arc · Edge · Mots de passe CSV · Cookies", 12.5, pal.text_muted);
    }
    y += 70.0;

    if let Some(rep) = input.data.last_import_report {
        let warn_h = if rep.warnings.is_empty() { 0.0 } else { 20.0 };
        let banner = r(col.x, y, col.width, 46.0 + warn_h);
        if fits(rc, banner) {
            p.bordered(banner, pal.surface, 12.0, pal.accent_bright);
            let msg = format!(
                "Import {} : {} historiques, {} favoris, {} mots de passe, {} cookies",
                rep.source_label, rep.history_imported, rep.bookmarks_imported, rep.passwords_imported, rep.cookies_imported
            );
            let tw = banner.width - 32.0;
            p.text_ex(r(banner.x + 16.0, banner.y + 4.0, tw, 36.0), &truncate(&msg, (tw / 7.0) as usize), 13.0, pal.text_primary, FontWeight::Medium, TextAlign::Left);
            if !rep.warnings.is_empty() {
                let w = truncate(&rep.warnings.join(" · "), (tw / 6.5) as usize);
                p.label(r(banner.x + 16.0, banner.y + 38.0, tw, 20.0), &w, 11.5, pal.text_muted);
            }
        }
        y += banner.height + 18.0;
    }

    // Section 1 : navigateurs détectés.
    let title = r(col.x, y, col.width, 24.0);
    if fits(rc, title) {
        p.text_ex(title, "Navigateurs détectés", 14.0, pal.text_primary, FontWeight::SemiBold, TextAlign::Left);
    }
    y += 32.0;
    let detected = input.data.detected_browsers;
    if detected.is_empty() {
        let card = r(col.x, y, col.width, 56.0);
        if fits(rc, card) {
            p.bordered(card, pal.surface, 12.0, pal.border);
            p.centered(card, "Aucun profil Chrome / Arc / Safari détecté automatiquement", 13.0, pal.text_muted, FontWeight::Medium);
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
        let name = if b.profile_name.is_empty() { b.source.label().to_string() } else { format!("{} · {}", b.source.label(), b.profile_name) };
        let status = match &b.note {
            Some(n) => n.clone(),
            None => {
                let parts: Vec<&str> = [(b.has_history, "Historique"), (b.has_bookmarks, "Favoris")]
                    .into_iter()
                    .filter_map(|(on, l)| on.then_some(l))
                    .collect();
                if parts.is_empty() { "Rien à importer".to_string() } else { parts.join(" · ") }
            }
        };
        let tw = card.width - 32.0 - 110.0;
        p.label(r(card.x + 16.0, card.y + 8.0, tw, 22.0), &truncate(&name, (tw / 7.5) as usize), 13.5, pal.text_primary);
        p.label(r(card.x + 16.0, card.y + 31.0, tw, 20.0), &truncate(&status, (tw / 6.5) as usize), 11.5, pal.text_muted);
        accent_button(p, r(card.x + card.width - 16.0 - 90.0, card.y + 15.0, 90.0, 30.0), "Importer", UiAction::ImportBrowserProfile(i));
    }

    // Section 2 : fichiers et coffre du système.
    y += 6.0;
    let title = r(col.x, y, col.width, 24.0);
    if fits(rc, title) {
        p.text_ex(title, "Fichiers & Trousseau système", 14.0, pal.text_primary, FontWeight::SemiBold, TextAlign::Left);
    }
    y += 32.0;
    let vault = input.data.os_vault_name;
    let cookies_desc = format!("cookies.txt / .json · {} cookies stockés chiffrés", input.data.imported_cookies_count);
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
        ("Cookies".to_string(), cookies_desc, "Choisir un fichier…", UiAction::ImportCookiesFile),
        (vault.to_string(), "Identifiants enregistrés dans le coffre du système".to_string(), "Importer", UiAction::ImportFromOsKeychain),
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
        p.bordered(r(card.x, top, card.width, bottom - top), pal.surface, 12.0, pal.border);
        let inner_w = card.width - 2.0 * padding;
        let text_w = inner_w - if compact { 0.0 } else { 160.0 };
        let label = r(card.x + padding, card.y + 8.0, text_w, 22.0);
        if fits(rc, label) {
            p.label(label, &truncate(&title, (text_w / 7.5) as usize), 13.5, pal.text_primary);
        }
        let description = r(label.x, card.y + 31.0, text_w, 20.0);
        if fits(rc, description) {
            p.label(description, &truncate(&desc, (text_w / 6.5) as usize), 11.5, pal.text_muted);
        }
        let bw = (if button == "Importer" { 90.0_f32 } else { 140.0 }).min(inner_w);
        let button_y = card.y + if compact { 51.0 } else { 15.0 };
        let button_rect = r(card.x + card.width - padding - bw, button_y, bw, 30.0);
        if fits(rc, button_rect) {
            accent_button(p, button_rect, &truncate(button, ((bw - 8.0) / 7.0) as usize), action);
        }
    }
}

fn draw_add_password_form(p: &mut Painter, input: &RenderInput<'_>, form: Rect) {
    let pal = p.pal;
    let ui = input.ui;
    p.push_quad(
        Quad::rounded(form.x, form.y, form.width, form.height, pal.overlay_bg, 14.0)
            .with_border(pal.border_strong, 1.0)
            .with_shadow(pal.shadow, 24.0, 8.0),
    );
    p.hit(form, UiAction::NoOp);
    p.label(r(form.x + 20.0, form.y + 8.0, form.width - 40.0, 34.0), "+ Ajouter un mot de passe", 14.0, pal.text_primary);
    let masked = "•".repeat(ui.add_password_secret.chars().count());
    let fields = [
        ("Site https://...", ui.add_password_origin.clone()),
        ("Identifiant", ui.add_password_user.clone()),
        ("Mot de passe", masked),
    ];
    for (i, (placeholder, value)) in fields.into_iter().enumerate() {
        let f = r(form.x + 20.0, form.y + 46.0 + i as f32 * 48.0, form.width - 40.0, 38.0);
        let focused = ui.add_password_field as usize == i;
        let bd = if focused { pal.accent_bright } else { pal.border };
        p.bordered(f, pal.surface_alt, 9.0, bd);
        let shown = if value.is_empty() { placeholder.to_string() } else if focused { format!("{value}|") } else { value.clone() };
        let c = if value.is_empty() { pal.text_muted } else { pal.text_primary };
        p.label(r(f.x + 12.0, f.y, f.width - 24.0, f.height), &truncate(&shown, ((f.width - 24.0) / 7.5) as usize), 13.0, c);
        p.hit(f, UiAction::FocusAddPasswordField(i as u8));
    }
    let by = form.y + form.height - 50.0;
    let cancel = r(form.x + form.width - 20.0 - 110.0 - 8.0 - 84.0, by, 84.0, 34.0);
    let ok = r(form.x + form.width - 20.0 - 110.0, by, 110.0, 34.0);
    p.bordered(cancel, pal.surface_alt, 9.0, pal.border);
    p.centered(cancel, "Annuler", 13.0, pal.text_secondary, FontWeight::Medium);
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
    scroll_rows(p, input, rc, col, top, items.len(), 60.0, 54.0, |p, i, row| {
        let d = &items[i];
        p.bordered(row, pal.surface, 9.0, pal.border);
        let tw = row.width - 28.0 - 170.0;
        p.label(r(row.x + 14.0, row.y + 6.0, tw, 20.0), &truncate(&d.filename, (tw / 7.0) as usize), 13.0, pal.text_primary);
        p.label(r(row.x + 14.0, row.y + 28.0, tw, 16.0), &truncate(&d.path, (tw / 6.0) as usize), 11.5, pal.text_muted);
        let (label, color) = match &d.status {
            DownloadStatus::InProgress => ("En cours…".to_string(), imagine_gpu::Color::from_hex(0xF59E0B)),
            DownloadStatus::Completed => ("Terminé".to_string(), pal.text_secondary),
            DownloadStatus::Failed(e) => (truncate(&format!("Échec : {e}"), 24), imagine_gpu::Color::from_hex(0xEF4444)),
        };
        p.text_ex(r(row.x + row.width - 14.0 - 160.0, row.y, 160.0, row.height), &label, 12.5, color, FontWeight::Medium, TextAlign::Right);
    });
}

// ───────────────────────────── Mode Lecture ─────────────────────────────

const READER_BANNER_H: f32 = 44.0;

fn draw_reader(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let Some(doc) = input.reader_doc else {
        p.centered(rc, "Chargement en Mode Lecture...", 15.0, pal.text_secondary, FontWeight::Medium);
        return;
    };
    let col_w = 720.0_f32.min(rc.width - 48.0).max(120.0).min(rc.width);
    let col_x = rc.x + (rc.width - col_w) / 2.0;
    let top = rc.y + READER_BANNER_H;
    let mut y = top + 24.0 - input.ui.reader_scroll_y;

    if !doc.title.is_empty() {
        let hh = text_height(&doc.title, 30.0, 38.0, col_w);
        reader_text(p, col_x, &mut y, col_w, hh, &doc.title, 30.0, 38.0, FontWeight::Bold, pal.text_primary, rc, top);
        y += 6.0;
    }
    if let Some(b) = &doc.byline {
        reader_text(p, col_x, &mut y, col_w, 20.0, b, 13.0, 20.0, FontWeight::Regular, pal.text_muted, rc, top);
        y += 14.0;
    }
    for block in &doc.blocks {
        draw_block(p, block, col_x, &mut y, col_w, rc, top);
    }

    // Bandeau supérieur (dessiné en dernier : recouvre le contenu défilé).
    let banner = r(rc.x, rc.y, rc.width, READER_BANNER_H);
    p.quad(banner, pal.content_bg, 0.0);
    p.separator_h(rc.x, rc.y + READER_BANNER_H - 1.0, rc.width);
    let info = format!("Mode Lecture · Rust pur · {} mots · {}", doc.word_count, format_bytes(doc.estimated_bytes as u64));
    p.label(r(rc.x + 20.0, rc.y, rc.width - 220.0, READER_BANNER_H), &info, 12.5, pal.text_secondary);
    let btn = r(rc.x + rc.width - 176.0, rc.y + 8.0, 156.0, 28.0);
    p.bordered(btn, pal.surface_alt, 8.0, pal.border);
    p.centered(btn, "Ouvrir en WebView", 12.0, pal.text_primary, FontWeight::Medium);
    p.hit(btn, UiAction::ToggleReaderMode);
}

fn text_height(text: &str, size: f32, line_h: f32, width: f32) -> f32 {
    let cpl = (width / (size * 0.52)).max(1.0);
    let lines: usize = text.split('\n').map(|l| ((l.chars().count() as f32 / cpl).ceil() as usize).max(1)).sum();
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
            TextSpan::new(x, *y, w, h, text, size, color).with_weight(weight).with_line_height(line_h).multiline(),
        );
    }
    *y += h;
}

fn draw_block(p: &mut Painter, block: &ReaderBlock, x: f32, y: &mut f32, w: f32, rc: Rect, top: f32) {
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
            reader_text(p, x, y, w, h, text, size, lh, FontWeight::Bold, pal.text_primary, rc, top);
            *y += 6.0;
        }
        ReaderBlock::Paragraph(t) => {
            let h = text_height(t, 15.0, 24.0, w);
            reader_text(p, x, y, w, h, t, 15.0, 24.0, FontWeight::Regular, pal.text_primary, rc, top);
            *y += 12.0;
        }
        ReaderBlock::Quote(t) => {
            let h = text_height(t, 15.0, 24.0, w - 24.0);
            if *y + h >= top && *y <= rc.y + rc.height {
                p.quad(r(x, *y, 3.0, h), pal.accent, 1.5);
            }
            reader_text(p, x + 20.0, y, w - 24.0, h, t, 15.0, 24.0, FontWeight::Regular, pal.text_secondary, rc, top);
            *y += 12.0;
        }
        ReaderBlock::CodeBlock(t) => {
            let h = text_height(t, 13.0, 20.0, w - 24.0) + 20.0;
            if *y + h >= top && *y <= rc.y + rc.height {
                p.quad(r(x, *y, w, h), pal.surface_alt, 8.0);
                p.list.push_text(TextSpan::new(x + 12.0, *y + 10.0, w - 24.0, h - 20.0, t, 13.0, pal.text_primary).with_line_height(20.0).multiline());
            }
            *y += h + 12.0;
        }
        ReaderBlock::ListItem(t) => {
            let h = text_height(t, 15.0, 24.0, w - 24.0);
            if *y + h >= top && *y <= rc.y + rc.height {
                p.quad(r(x + 6.0, *y + 10.0, 5.0, 5.0), pal.text_muted, 2.5);
            }
            reader_text(p, x + 24.0, y, w - 24.0, h, t, 15.0, 24.0, FontWeight::Regular, pal.text_primary, rc, top);
            *y += 4.0;
        }
        ReaderBlock::Link { text, href } => {
            let label = if text.is_empty() { href } else { text };
            let h = text_height(label, 15.0, 24.0, w);
            if *y + h >= top && *y <= rc.y + rc.height {
                p.hit(r(x, *y, w, h), UiAction::OpenUrl(href.clone()));
            }
            reader_text(p, x, y, w, h, label, 15.0, 24.0, FontWeight::Medium, pal.accent_bright, rc, top);
            *y += 8.0;
        }
    }
}
