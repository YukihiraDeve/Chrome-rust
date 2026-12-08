//! Composition d'une frame : chrome (onglets, barre d'outils / sidebar), page, overlay.

use imagine_core::{Bookmark, BrowserState, DownloadItem, EngineKind, PasswordMeta, InternalPage, LayoutMode, Lifecycle, ResolvedTheme, TabMeta};
use imagine_engine::{Rect, ReaderDocument};
use imagine_gpu::{Color, DrawList, FontWeight, Quad, TextAlign};
use imagine_platform::{format_bytes, MemorySnapshot};
use imagine_search::HistoryEntry;

use crate::draw::{approx_text_width, contains, r, short_host, truncate, Painter};
use crate::state::{ContextMenuState, HitBox, PlatformChrome, UiAction, UiState};
use crate::theme::ThemePalette;
use crate::{omnibox, pages};

pub const TAB_BAR_H: f32 = 38.0;
pub const TOOLBAR_H: f32 = 44.0;
pub const SIDEBAR_W: f32 = 240.0;
pub const MAC_TRAFFIC_LIGHTS_W: f32 = 78.0;
const WIN_BTN_H: f32 = 38.0;
const WIN_BTN_V: f32 = 38.0;
const PROGRESS_H: f32 = 2.5;
const RAM_W: f32 = 76.0;
const DOTS_W: f32 = 30.0;
const READER_W: f32 = 72.0;
const ZOOM_W: f32 = 54.0;

/// Données de pages et d'état de la page active fournies par l'application.
#[derive(Debug, Default, Clone, Copy)]
pub struct PageData<'a> {
    pub active_bookmarked: bool,
    pub matching_passwords: &'a [PasswordMeta],
    pub history: &'a [HistoryEntry],
    pub bookmarks: &'a [Bookmark],
    pub passwords: &'a [PasswordMeta],
    pub downloads: &'a [DownloadItem],
    pub detected_browsers: &'a [imagine_core::DetectedBrowser],
    pub last_import_report: Option<&'a imagine_core::ImportReport>,
    pub imported_cookies_count: usize,
    pub os_vault_name: &'a str,
}

pub struct RenderInput<'a> {
    pub browser: &'a BrowserState,
    pub ui: &'a UiState,
    pub theme: ResolvedTheme,
    pub platform: PlatformChrome,
    pub memory: MemorySnapshot,
    pub reader_doc: Option<&'a ReaderDocument>,
    pub width: f32,
    pub height: f32,
    pub inline_overlay: bool,
    /// La fenêtre overlay est opaque (pas de surface transparente) : pas de marge d'ombre.
    pub overlay_opaque: bool,
    pub data: PageData<'a>,
}

#[derive(Debug, Clone)]
pub struct FrameOutput {
    pub main_list: DrawList,
    pub overlay_list: Option<DrawList>,
    pub overlay_rect: Option<Rect>,
    /// Rectangle exact du panneau overlay (sans marge d'ombre), en coordonnées fenêtre.
    pub overlay_panel_rect: Option<Rect>,
    pub content_rect: Rect,
    pub hit_boxes: Vec<HitBox>,
    pub overlay_hit_boxes: Vec<HitBox>,
}

fn hit_in(boxes: &[HitBox], x: f32, y: f32) -> Option<UiAction> {
    boxes.iter().rev().find(|h| contains(&h.rect, x, y)).map(|h| h.action.clone())
}

impl FrameOutput {
    /// Action située sous `(x, y)` (coordonnées fenêtre) ; le dernier dessiné gagne.
    pub fn hit_test_main(&self, x: f32, y: f32) -> Option<UiAction> {
        hit_in(&self.hit_boxes, x, y)
    }

    /// Action sous `(local_x, local_y)` (coordonnées locales à `overlay_rect`).
    pub fn hit_test_overlay(&self, local_x: f32, local_y: f32) -> Option<UiAction> {
        hit_in(&self.overlay_hit_boxes, local_x, local_y)
    }
}

/// Rectangle de la barre d'adresse en mode Horizontal (centrée entre boutons gauche et contrôles droite).
pub fn address_bar_rect(width: f32, show_reader: bool) -> Rect {
    address_bar_rect_ex(width, show_reader, false)
}

/// Variante réservant aussi la largeur du badge de zoom (affiché quand le zoom ≠ 100 %).
fn address_bar_rect_ex(width: f32, show_reader: bool, show_zoom: bool) -> Rect {
    let left = 12.0 + 3.0 * 32.0 + 8.0;
    let right = 12.0
        + DOTS_W
        + 8.0
        + RAM_W
        + 8.0
        + if show_zoom { ZOOM_W + 8.0 } else { 0.0 }
        + if show_reader { READER_W + 8.0 } else { 0.0 };
    let avail = (width - left - right).max(120.0);
    let w = avail.min(660.0);
    r(left + (avail - w) / 2.0, TAB_BAR_H + (TOOLBAR_H - 30.0) / 2.0, w, 30.0)
}

fn shows_reader(tab: Option<&TabMeta>) -> bool {
    tab.is_some_and(|t| t.engine != EngineKind::Native)
}

pub fn build_frame(input: &RenderInput<'_>) -> FrameOutput {
    let pal = ThemePalette::for_theme(input.theme);
    let mut p = Painter::new(pal.chrome_bg, pal, input.ui.hovered_action.clone());
    let (w, h) = (input.width.max(1.0), input.height.max(1.0));
    let vertical = input.browser.settings.layout == LayoutMode::Vertical;

    let (mut cr, anchor) = if vertical {
        let cr = r(SIDEBAR_W + 8.0, 8.0, w - SIDEBAR_W - 16.0, h - 16.0);
        draw_sidebar(&mut p, input, h);
        (cr, Anchor::Vertical)
    } else {
        draw_tab_bar(&mut p, input, w);
        let bar = draw_toolbar(&mut p, input, w);
        (r(0.0, TAB_BAR_H + TOOLBAR_H, w, h - TAB_BAR_H - TOOLBAR_H), Anchor::Horizontal(bar))
    };

    // Bandeaux dockés dans la chrome : ils réduisent la zone de la WebView au lieu de la recouvrir.
    if input.ui.find_open {
        draw_find_bar(&mut p, input, r(cr.x, cr.y, cr.width, FIND_BAR_H));
        cr.y += FIND_BAR_H;
        cr.height = (cr.height - FIND_BAR_H).max(0.0);
    }
    if let Some(pending) = &input.ui.pending_password {
        draw_pending_password(&mut p, pending, r(cr.x, cr.y, cr.width, PASSWORD_BAR_H));
        cr.y += PASSWORD_BAR_H;
        cr.height = (cr.height - PASSWORD_BAR_H).max(0.0);
    }
    let content_rect = cr;

    draw_content(&mut p, input, content_rect, vertical);

    let mut out = FrameOutput {
        main_list: DrawList::default(),
        overlay_list: None,
        overlay_rect: None,
        overlay_panel_rect: None,
        content_rect,
        hit_boxes: Vec::new(),
        overlay_hit_boxes: Vec::new(),
    };

    let overlay = build_overlay(input, pal, anchor, w, h);
    if let Some((rect, panel, mut op)) = overlay {
        if input.inline_overlay {
            // Fond cliquable : un clic hors du panneau ferme l'overlay (omnibox / menu).
            let modal = true;
            let ctx = input.ui.context_menu.is_some();
            let backdrop = if ctx {
                UiAction::CloseContextMenu
            } else if input.ui.omnibox_open {
                UiAction::CloseOmnibox
            } else {
                UiAction::ToggleMenu
            };
            if input.ui.omnibox_open && !ctx {
                // Scrim subtil dans la couche overlay (sous le panneau, au-dessus de la page).
                let alpha = if input.theme == ResolvedTheme::Dark { 0.30 } else { 0.08 };
                let mut scrim = Painter::new(Color::TRANSPARENT, pal, None);
                scrim.quad(r(0.0, 0.0, w, h), Color::from_hex_alpha(0x000000, alpha), 0.0);
                p.append_as_overlay(scrim);
            }
            if modal {
                p.hit(r(0.0, 0.0, w, h), backdrop);
            }
            p.append_as_overlay(op);
        } else {
            op.translate(-rect.x, -rect.y);
            out.overlay_rect = Some(rect);
            out.overlay_panel_rect = Some(panel);
            out.overlay_hit_boxes = op.hits;
            out.overlay_list = Some(op.list);
        }
    }
    if let Some(msg) = &input.ui.toast {
        draw_toast(&mut p, msg, w, h);
    }
    out.main_list = p.list;
    out.hit_boxes = p.hits;
    out
}

enum Anchor {
    Horizontal(Rect),
    Vertical,
}

/// Construit l'overlay (omnibox / menu) en coordonnées fenêtre ; renvoie son `Rect` englobant
/// (ombre incluse, sauf en mode opaque), le panneau exact et le `Painter`.
fn build_overlay(input: &RenderInput<'_>, pal: ThemePalette, anchor: Anchor, w: f32, h: f32) -> Option<(Rect, Rect, Painter)> {
    let pad: f32 = if input.overlay_opaque { 0.0 } else { 28.0 };
    let clear = if input.overlay_opaque { pal.overlay_bg } else { imagine_gpu::Color::TRANSPARENT };
    let mut op = Painter::new(clear, pal, input.ui.hovered_action.clone());
    let panel = if let Some(menu) = &input.ui.context_menu {
        let panel = context_menu_rect(menu, w, h);
        draw_context_menu(&mut op, menu, panel);
        panel
    } else if input.ui.omnibox_open {
        let panel = match anchor {
            Anchor::Horizontal(bar) => {
                let height = omnibox::panel_height(input.ui);
                let pw = bar.width.max(560.0).min(w - 40.0);
                r(bar.x + (bar.width - pw) / 2.0, TAB_BAR_H + 4.0, pw, height)
            }
            Anchor::Vertical => {
                let bw = 640.0_f32.min(w - 80.0).max(200.0);
                r((w - bw) / 2.0, h * 0.18, bw, omnibox::panel_height(input.ui))
            }
        };
        omnibox::draw_omnibox(&mut op, input, panel);
        panel
    } else if input.ui.menu_open {
        let panel = menu_rect(matches!(anchor, Anchor::Vertical), w, h);
        draw_menu(&mut op, input, panel);
        panel
    } else {
        return None;
    };
    let x0 = (panel.x - pad).max(0.0);
    let y0 = (panel.y - pad).max(0.0);
    let x1 = (panel.x + panel.width + pad).min(w);
    let y1 = (panel.y + panel.height + pad).min(h);
    Some((r(x0, y0, x1 - x0, y1 - y0), panel, op))
}

const FIND_BAR_H: f32 = 38.0;
const PASSWORD_BAR_H: f32 = 42.0;

/// Bandeau de recherche dans la page, docké sous la chrome (`panel` = `FIND_BAR_H` de haut).
fn draw_find_bar(p: &mut Painter, input: &RenderInput<'_>, panel: Rect) {
    let pal = p.pal;
    p.quad(panel, pal.toolbar_bg, 0.0);
    p.separator_h(panel.x, panel.y + panel.height - 1.0, panel.width);
    p.hit(panel, UiAction::NoOp);
    p.magnifier(panel.x + 14.0, panel.y + (panel.height - 15.0) / 2.0, pal.text_muted);
    let q = &input.ui.find_query;
    let counter = input.ui.find_results.filter(|_| !q.is_empty()).map(|(cur, total)| {
        let label = format!("{cur} / {total}");
        let width = (approx_text_width(&label, 12.0) + 12.0).max(62.0);
        let color = if total == 0 { pal.accent_bright } else { pal.text_secondary };
        (label, width, color)
    });
    let counter_width = counter.as_ref().map_or(0.0, |(_, width, _)| *width);
    let field_width = (panel.width - 38.0 - counter_width - 3.0 * 28.0 - 12.0).clamp(60.0, 420.0);
    let field = r(panel.x + 38.0, panel.y + 5.0, field_width, 28.0);
    p.push_quad(
        Quad::rounded(field.x, field.y, field.width, field.height, pal.surface_alt, 8.0).with_border(pal.accent_bright, 1.5),
    );
    p.hit(field, UiAction::OpenFindInPage);
    let (text, color) = if q.is_empty() {
        ("Rechercher dans la page…".to_string(), pal.text_muted)
    } else {
        (q.clone(), pal.text_primary)
    };
    let shown = truncate(&text, (field.width / 7.5) as usize);
    p.label(r(field.x + 8.0, field.y, field.width - 16.0, field.height), &shown, 13.0, color);
    // Curseur de saisie : au début du champ vide, sinon à la fin du texte.
    let cx = if q.is_empty() { field.x + 6.0 } else { (field.x + 10.0 + approx_text_width(&shown, 13.0)).min(field.x + field.width - 6.0) };
    p.quad(r(cx, field.y + (field.height - 16.0) / 2.0, 2.0, 16.0), pal.accent_bright, 1.0);
    if let Some((label, width, color)) = counter {
        let rect = r(field.x + field.width + 4.0, field.y, width, field.height);
        p.text_ex(rect, &label, 12.0, color, FontWeight::Regular, TextAlign::Right);
    }
    let bx = field.x + field.width + counter_width + 6.0;
    let by = panel.y + 5.0;
    p.icon_button(r(bx, by, 28.0, 28.0), "▲", pal.text_secondary, UiAction::FindPrev);
    p.icon_button(r(bx + 28.0, by, 28.0, 28.0), "▼", pal.text_secondary, UiAction::FindNext);
    p.icon_button(r(bx + 56.0, by, 28.0, 28.0), "✕", pal.text_secondary, UiAction::CloseFindInPage);
}

/// Bannière « Enregistrer le mot de passe ? » dockée sous la chrome.
fn draw_pending_password(p: &mut Painter, pending: &crate::state::PendingPassword, panel: Rect) {
    let pal = p.pal;
    p.quad(panel, pal.surface, 0.0);
    p.separator_h(panel.x, panel.y + panel.height - 1.0, panel.width);
    p.hit(panel, UiAction::NoOp);
    let bh = 28.0;
    let by = panel.y + (panel.height - bh) / 2.0;
    let ok = r(panel.x + panel.width - 12.0 - 100.0, by, 100.0, bh);
    let later = r(ok.x - 8.0 - 84.0, by, 84.0, bh);
    let msg = format!("Enregistrer le mot de passe pour {} · {} ?", pending.username, short_host(&pending.origin));
    let tw = (later.x - panel.x - 28.0).max(0.0);
    p.text_ex(
        r(panel.x + 16.0, panel.y, tw, panel.height),
        &truncate(&msg, (tw / 7.0) as usize),
        13.0,
        pal.text_primary,
        FontWeight::Medium,
        imagine_gpu::TextAlign::Left,
    );
    p.bordered(later, pal.surface_alt, 8.0, pal.border);
    p.centered(later, "Plus tard", 12.5, pal.text_secondary, FontWeight::Medium);
    p.hit(later, UiAction::DismissPendingPassword);
    p.quad(ok, Color::from_hex(0xC84B11), 8.0);
    p.centered(ok, "Enregistrer", 12.5, Color::from_hex(0xFFFFFF), FontWeight::SemiBold);
    p.hit(ok, UiAction::SavePendingPassword);
}

fn draw_toast(p: &mut Painter, msg: &str, w: f32, h: f32) {
    let pal = p.pal;
    let tw = (approx_text_width(msg, 12.5) + 40.0).clamp(120.0, (w - 40.0).max(120.0));
    let rc = r((w - tw) / 2.0, h - 64.0, tw, 32.0);
    let mut t = Painter::new(Color::TRANSPARENT, pal, None);
    t.push_quad(
        Quad::rounded(rc.x, rc.y, rc.width, rc.height, pal.overlay_bg, 14.0)
            .with_border(pal.border_strong, 1.0)
            .with_shadow(pal.shadow, 18.0, 6.0),
    );
    t.centered(rc, &truncate(msg, ((tw - 24.0) / 7.0) as usize), 12.5, pal.text_primary, FontWeight::Medium);
    p.append_as_overlay(t);
}

const MENU_W: f32 = 248.0;
const MENU_ITEM_H: f32 = 30.0;
const MENU_ITEMS: usize = 11;

const CTX_W: f32 = 244.0;
const CTX_PAD_Y: f32 = 6.0;
const CTX_ITEM_H: f32 = 30.0;
const CTX_SEP_H: f32 = 7.0;
const CTX_MARGIN: f32 = 8.0;

/// Taille du menu contextuel (largeur fixe, hauteur selon les lignes et séparateurs).
fn context_menu_size(menu: &ContextMenuState) -> (f32, f32) {
    let seps = menu.items.iter().enumerate().filter(|(i, it)| *i > 0 && it.separator_before).count();
    (CTX_W, 2.0 * CTX_PAD_Y + menu.items.len() as f32 * CTX_ITEM_H + seps as f32 * CTX_SEP_H)
}

/// Rectangle du menu contextuel, replacé pour ne jamais sortir de la fenêtre `w × h`.
pub(crate) fn context_menu_rect(menu: &ContextMenuState, w: f32, h: f32) -> Rect {
    let (mw, mh) = context_menu_size(menu);
    let max_x = (w - mw - CTX_MARGIN).max(CTX_MARGIN);
    let max_y = (h - mh - CTX_MARGIN).max(CTX_MARGIN);
    r(menu.x.clamp(CTX_MARGIN, max_x), menu.y.clamp(CTX_MARGIN, max_y), mw, mh)
}

fn draw_context_menu(p: &mut Painter, menu: &ContextMenuState, panel: Rect) {
    let pal = p.pal;
    p.push_quad(
        Quad::rounded(panel.x, panel.y, panel.width, panel.height, pal.overlay_bg, 12.0)
            .with_border(pal.border_strong, 1.0)
            .with_shadow(pal.shadow, 24.0, 8.0),
    );
    p.hit(panel, UiAction::NoOp);
    let mut y = panel.y + CTX_PAD_Y;
    for (i, item) in menu.items.iter().enumerate() {
        if i > 0 && item.separator_before {
            p.separator_h(panel.x + 12.0, y + (CTX_SEP_H / 2.0).floor(), panel.width - 24.0);
            y += CTX_SEP_H;
        }
        let row = r(panel.x + 6.0, y, panel.width - 12.0, CTX_ITEM_H);
        let enabled = !item.disabled;
        if enabled && p.is_hovered(&item.action) {
            p.quad(row, pal.overlay_selected, 7.0);
        }
        let color = if enabled { pal.text_primary } else { pal.text_muted };
        let sc_w = item.shortcut.as_ref().map_or(0.0, |s| approx_text_width(s, 12.0) + 8.0);
        let label_w = (row.width - 20.0 - sc_w).max(0.0);
        p.label(r(row.x + 10.0, row.y, label_w, row.height), &truncate(&item.label, (label_w / 7.0) as usize), 13.0, color);
        if let Some(sc) = &item.shortcut {
            p.text_ex(r(row.x + row.width - 10.0 - sc_w, row.y, sc_w, row.height), sc, 12.0, pal.text_muted, FontWeight::Regular, imagine_gpu::TextAlign::Right);
        }
        if enabled {
            p.hit(row, item.action.clone());
        }
        y += CTX_ITEM_H;
    }
}

fn menu_rect(vertical: bool, w: f32, h: f32) -> Rect {
    let mh = MENU_ITEMS as f32 * MENU_ITEM_H + 12.0;
    if vertical {
        r(12.0, h - 44.0 - mh - 4.0, MENU_W, mh)
    } else {
        r(w - MENU_W - 12.0, TAB_BAR_H + TOOLBAR_H - 6.0, MENU_W, mh)
    }
}

fn draw_menu(p: &mut Painter, input: &RenderInput<'_>, panel: Rect) {
    let pal = p.pal;
    p.push_quad(
        Quad::rounded(panel.x, panel.y, panel.width, panel.height, pal.overlay_bg, 12.0)
            .with_border(pal.border_strong, 1.0)
            .with_shadow(pal.shadow, 28.0, 10.0),
    );
    p.hit(panel, UiAction::NoOp);
    let layout_label = match input.browser.settings.layout {
        LayoutMode::Horizontal => "Onglets verticaux",
        LayoutMode::Vertical => "Onglets horizontaux",
    };
    let items: [(&str, UiAction); MENU_ITEMS] = [
        (layout_label, UiAction::ToggleLayout),
        ("Thème", UiAction::CycleTheme),
        ("Mode Lecture", UiAction::ToggleReaderMode),
        ("Rechercher dans la page", UiAction::OpenFindInPage),
        ("Historique", UiAction::OpenInternalPage(InternalPage::History)),
        ("Favoris", UiAction::OpenInternalPage(InternalPage::Bookmarks)),
        ("Mots de passe", UiAction::OpenInternalPage(InternalPage::Passwords)),
        ("Importer (Chrome / Safari / Arc)", UiAction::OpenInternalPage(InternalPage::Import)),
        ("Téléchargements", UiAction::OpenInternalPage(InternalPage::Downloads)),
        ("Moniteur Mémoire", UiAction::OpenInternalPage(InternalPage::Memory)),
        ("Réglages", UiAction::OpenInternalPage(InternalPage::Settings)),
    ];
    for (i, (label, action)) in items.into_iter().enumerate() {
        let row = r(panel.x + 6.0, panel.y + 6.0 + i as f32 * MENU_ITEM_H, panel.width - 12.0, MENU_ITEM_H);
        if p.is_hovered(&action) {
            p.quad(row, pal.overlay_selected, 8.0);
        }
        p.label(r(row.x + 12.0, row.y, row.width - 24.0, row.height), label, 13.0, pal.text_primary);
        p.hit(row, action);
    }
}

// ───────────────────────────── Onglets ─────────────────────────────

fn tab_icon(p: &mut Painter, tab: &TabMeta, rc: Rect) {
    if tab.engine == EngineKind::Native {
        p.logo(rc, 4.0, 8.0);
    } else {
        let m = if tab.monogram.is_empty() { "?" } else { tab.monogram.as_str() };
        p.monogram(rc, m, 9.5);
    }
    if tab.is_loading {
        let ring = r(rc.x - 2.5, rc.y - 2.5, rc.width + 5.0, rc.height + 5.0);
        let c = p.pal.accent_bright;
        p.push_quad(Quad::rounded(ring.x, ring.y, ring.width, ring.height, Color::TRANSPARENT, ring.width / 2.0).with_border(c, 1.5));
    }
    // Pastille discrète : épinglé / hiberné.
    let dot = if tab.protection.pinned {
        Some(p.pal.accent_bright)
    } else if tab.lifecycle == Lifecycle::Hibernated {
        Some(p.pal.text_muted)
    } else {
        None
    };
    if let Some(c) = dot {
        let bg = p.pal.chrome_bg;
        p.quad(r(rc.x + rc.width - 6.0, rc.y + rc.height - 6.0, 8.0, 8.0), bg, 4.0);
        p.quad(r(rc.x + rc.width - 5.0, rc.y + rc.height - 5.0, 6.0, 6.0), c, 3.0);
    }
}

fn tab_title(tab: &TabMeta) -> String {
    if !tab.title.is_empty() {
        return tab.title.clone();
    }
    let internal = tab.url.is_empty() || InternalPage::from_url(&tab.url).is_some();
    if internal {
        return if tab.is_loading { "Chargement…".to_string() } else { "Nouvel onglet".to_string() };
    }
    let host = short_host(&tab.url);
    if host.is_empty() {
        "Chargement…".to_string()
    } else {
        host
    }
}

fn draw_window_controls(p: &mut Painter, right: f32, top: f32, bw: f32, bh: f32) {
    let c = p.pal.text_secondary;
    let x0 = right - 3.0 * bw;
    p.icon_button(r(x0, top, bw, bh), "—", c, UiAction::WindowMinimize);
    p.icon_button(r(x0 + bw, top, bw, bh), "□", c, UiAction::WindowMaximize);
    p.icon_button(r(x0 + 2.0 * bw, top, bw, bh), "×", c, UiAction::WindowClose);
}

fn draw_tab_bar(p: &mut Painter, input: &RenderInput<'_>, w: f32) {
    let pal = p.pal;
    p.quad(r(0.0, 0.0, w, TAB_BAR_H), pal.chrome_bg, 0.0);
    p.hit(r(0.0, 0.0, w, TAB_BAR_H), UiAction::StartWindowDrag);
    let (left, right) = match input.platform {
        PlatformChrome::MacOs => (MAC_TRAFFIC_LIGHTS_W, 8.0),
        PlatformChrome::Windows => (8.0, 3.0 * WIN_BTN_H),
    };
    if input.platform == PlatformChrome::Windows {
        draw_window_controls(p, w, 0.0, WIN_BTN_H, WIN_BTN_H);
    }
    let tabs = &input.browser.tabs;
    let n = tabs.len().max(1) as f32;
    let avail = (w - left - right - 40.0).max(60.0);
    let tab_w = (avail / n).clamp(60.0, 220.0);
    let mut x = left;
    for tab in tabs {
        let active = input.browser.active_tab == Some(tab.id);
        let rc = r(x, 5.0, tab_w - 6.0, 28.0);
        if active {
            p.push_quad(Quad::rounded(rc.x, rc.y, rc.width, rc.height, pal.surface, 8.0).with_border(pal.border, 1.0));
        } else if p.is_hovered(&UiAction::ActivateTab(tab.id)) {
            p.quad(rc, pal.surface_hover, 8.0);
        }
        p.hit(rc, UiAction::ActivateTab(tab.id));
        tab_icon(p, tab, r(rc.x + 10.0, rc.y + 6.0, 16.0, 16.0));
        let title_w = (rc.width - 10.0 - 16.0 - 8.0 - 26.0).max(0.0);
        let color = if active { pal.text_primary } else { pal.text_secondary };
        p.label(
            r(rc.x + 34.0, rc.y, title_w, rc.height),
            &truncate(&tab_title(tab), (title_w / 7.0) as usize),
            12.5,
            color,
        );
        p.icon_button(r(rc.x + rc.width - 24.0, rc.y + 4.0, 20.0, 20.0), "×", pal.text_muted, UiAction::CloseTab(tab.id));
        x += tab_w;
    }
    p.icon_button(r(x + 2.0, 5.0, 28.0, 28.0), "+", pal.text_secondary, UiAction::NewTab);
}

// ───────────────────────────── Barre d'outils ─────────────────────────────

fn nav_buttons(p: &mut Painter, input: &RenderInput<'_>, x: f32, y: f32, size: f32, step: f32) {
    let pal = p.pal;
    let tab = input.browser.active_tab_meta();
    let back = tab.is_some_and(|t| t.can_go_back);
    let fwd = tab.is_some_and(|t| t.can_go_forward);
    let loading = tab.is_some_and(|t| t.is_loading);
    let dim = |on: bool| if on { pal.text_secondary } else { pal.text_muted.with_alpha(0.45) };
    let mk = |p: &mut Painter, i: f32, g: &str, c, a: UiAction, enabled: bool| {
        let rc = r(x + i * step, y, size, size);
        if enabled {
            p.icon_button(rc, g, c, a);
        } else {
            p.centered(rc, g, 15.0, c, FontWeight::Regular);
        }
    };
    mk(p, 0.0, "<", dim(back), UiAction::GoBack, back);
    mk(p, 1.0, ">", dim(fwd), UiAction::GoForward, fwd);
    if loading {
        mk(p, 2.0, "✕", pal.text_secondary, UiAction::StopLoading, true);
    } else {
        mk(p, 2.0, "↻", pal.text_secondary, UiAction::Reload, true);
    }
}

fn ram_badge(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let pal = p.pal;
    let action = UiAction::OpenInternalPage(InternalPage::Memory);
    let fill = if p.is_hovered(&action) { pal.surface_hover } else { pal.badge_bg };
    p.bordered(rc, fill, rc.height / 2.0, pal.border);
    p.centered(rc, &format_bytes(input.memory.total_bytes), 11.0, pal.text_secondary, FontWeight::Medium);
    p.hit(rc, action);
}

fn draw_toolbar(p: &mut Painter, input: &RenderInput<'_>, w: f32) -> Rect {
    let pal = p.pal;
    p.quad(r(0.0, TAB_BAR_H, w, TOOLBAR_H), pal.toolbar_bg, 0.0);
    p.separator_h(0.0, TAB_BAR_H + TOOLBAR_H - 1.0, w);
    let y = TAB_BAR_H + 8.0;
    nav_buttons(p, input, 12.0, y, 28.0, 32.0);

    let tab = input.browser.active_tab_meta();
    let reader = shows_reader(tab);
    let zoomed = tab.is_some_and(|t| (t.zoom_factor - 1.0).abs() > 0.01);
    let bar = address_bar_rect_ex(w, reader, zoomed);
    p.bordered(bar, pal.surface_alt, bar.height / 2.0, pal.border);
    p.hit(bar, UiAction::OpenOmnibox);
    let is_web = tab.is_some_and(|t| t.url.starts_with("http://") || t.url.starts_with("https://"));
    if !(input.ui.omnibox_open && input.inline_overlay) {
        p.magnifier(bar.x + 14.0, bar.y + (bar.height - 15.0) / 2.0, pal.text_muted);
        let (text, color) = match tab {
            Some(t) if t.url != InternalPage::NewTab.url() && !t.url.is_empty() => (t.url.clone(), pal.text_primary),
            _ => ("Rechercher sur Google ou saisir une URL".to_string(), pal.text_muted),
        };
        let tw = bar.width - 44.0 - if is_web { 34.0 } else { 0.0 };
        p.label(r(bar.x + 38.0, bar.y, tw, bar.height), &truncate(&text, (tw / 7.5) as usize), 13.0, color);
    }

    if is_web && !(input.ui.omnibox_open && input.inline_overlay) {
        let star = r(bar.x + bar.width - 32.0, bar.y + 3.0, 26.0, 24.0);
        let (glyph, c) = if input.data.active_bookmarked { ("★", pal.accent_bright) } else { ("☆", pal.text_muted) };
        p.icon_button(star, glyph, c, UiAction::ToggleBookmark);
        if input.data.matching_passwords.is_empty() && input.browser.settings.sync_os_keychain {
            let key = r(star.x - 4.0 - 34.0, bar.y + 4.0, 34.0, 22.0);
            let action = UiAction::LookupOsKeychain;
            if p.is_hovered(&action) {
                p.quad(key, pal.surface_hover, 11.0);
            }
            p.push_quad(Quad::rounded(key.x, key.y, key.width, key.height, Color::TRANSPARENT, 11.0).with_border(pal.border_strong, 1.0));
            p.centered(key, "Clé", 11.0, pal.text_muted, FontWeight::Medium);
            p.hit(key, action);
        }
        if let Some(m) = input.data.matching_passwords.first() {
            let fill = r(star.x - 4.0 - 62.0, bar.y + 4.0, 62.0, 22.0);
            let action = UiAction::AutofillPassword(m.id);
            if p.is_hovered(&action) {
                p.quad(fill, pal.surface_hover, 11.0);
            }
            p.push_quad(Quad::rounded(fill.x, fill.y, fill.width, fill.height, Color::TRANSPARENT, 11.0).with_border(pal.accent_bright, 1.0));
            p.centered(fill, "Remplir", 11.5, pal.accent_bright, FontWeight::Medium);
            p.hit(fill, action);
        }
    }

    // Contrôles ancrés au bord droit.
    let dots = r(w - 12.0 - DOTS_W, y, DOTS_W, 28.0);
    p.icon_button(dots, "•••", pal.text_secondary, UiAction::ToggleMenu);
    let ram = r(dots.x - 8.0 - RAM_W, TAB_BAR_H + (TOOLBAR_H - 24.0) / 2.0, RAM_W, 24.0);
    ram_badge(p, input, ram);
    let mut left_edge = ram.x;
    if let Some(t) = tab.filter(|t| (t.zoom_factor - 1.0).abs() > 0.01) {
        let rc = r(left_edge - 8.0 - ZOOM_W, TAB_BAR_H + (TOOLBAR_H - 24.0) / 2.0, ZOOM_W, 24.0);
        let action = UiAction::ResetZoom;
        let fill = if p.is_hovered(&action) { pal.surface_hover } else { pal.badge_bg };
        p.bordered(rc, fill, 12.0, pal.border);
        p.centered(rc, &format!("{}%", (t.zoom_factor * 100.0).round()), 11.0, pal.text_secondary, FontWeight::Medium);
        p.hit(rc, action);
        left_edge = rc.x;
    }
    if reader {
        let rc = r(left_edge - 8.0 - READER_W, TAB_BAR_H + (TOOLBAR_H - 26.0) / 2.0, READER_W, 26.0);
        p.bordered(rc, pal.surface_alt, 8.0, pal.border);
        let active = tab.is_some_and(|t| t.engine == EngineKind::Reader);
        let c = if active { pal.accent_bright } else { pal.text_secondary };
        p.centered(rc, "Lecture", 12.0, c, FontWeight::Medium);
        p.hit(rc, UiAction::ToggleReaderMode);
    }

    // Barre de progression façon Safari.
    if tab.is_some_and(|t| t.is_loading) && input.ui.load_progress > 0.0 {
        let pw = w * input.ui.load_progress.clamp(0.05, 1.0);
        p.quad(r(0.0, TAB_BAR_H + TOOLBAR_H - PROGRESS_H, pw, PROGRESS_H), pal.accent_bright, 0.0);
    }
    bar
}

// ───────────────────────────── Sidebar ─────────────────────────────

fn draw_sidebar(p: &mut Painter, input: &RenderInput<'_>, h: f32) {
    let pal = p.pal;
    p.quad(r(0.0, 0.0, SIDEBAR_W, h), pal.chrome_bg, 0.0);
    p.hit(r(0.0, 0.0, SIDEBAR_W, TAB_BAR_H), UiAction::StartWindowDrag);
    match input.platform {
        PlatformChrome::MacOs => nav_buttons(p, input, MAC_TRAFFIC_LIGHTS_W, 5.0, 28.0, 30.0),
        PlatformChrome::Windows => {
            nav_buttons(p, input, 8.0, 5.0, 28.0, 30.0);
            draw_window_controls(p, SIDEBAR_W, 0.0, WIN_BTN_V, TAB_BAR_H);
        }
    }

    // Champ de recherche pilule.
    let field = r(12.0, TAB_BAR_H + 8.0, SIDEBAR_W - 24.0, 32.0);
    p.bordered(field, pal.surface_alt, 16.0, pal.border);
    p.magnifier(field.x + 14.0, field.y + 9.0, pal.text_muted);
    p.label(r(field.x + 38.0, field.y, field.width - 44.0, field.height), "Rechercher sur Google", 13.0, pal.text_muted);
    p.hit(field, UiAction::OpenOmnibox);

    // Raccourcis épinglés : grille de 4 tuiles.
    let gap = 8.0;
    let tile = (SIDEBAR_W - 24.0 - 3.0 * gap) / 4.0;
    for (i, s) in input.browser.shortcuts.iter().take(4).enumerate() {
        let rc = r(12.0 + i as f32 * (tile + gap), 90.0, tile, tile);
        let fill = if p.is_hovered(&UiAction::OpenUrl(s.url.clone())) { pal.surface_hover } else { pal.surface };
        p.bordered(rc, fill, 11.0, pal.border);
        p.centered(rc, &s.monogram, 16.0, pal.text_primary, FontWeight::SemiBold);
        p.hit(rc, UiAction::OpenUrl(s.url.clone()));
    }
    let sep_y = 90.0 + tile + 12.0;
    p.separator_h(12.0, sep_y, SIDEBAR_W - 24.0);

    // Liste d'onglets.
    let bottom = h - 44.0;
    let mut y = sep_y + 10.0;
    for tab in &input.browser.tabs {
        if y + 34.0 > bottom - 40.0 {
            break;
        }
        let active = input.browser.active_tab == Some(tab.id);
        let rc = r(10.0, y, SIDEBAR_W - 20.0, 34.0);
        if active {
            p.push_quad(Quad::rounded(rc.x, rc.y, rc.width, rc.height, pal.surface, 8.0).with_border(pal.border, 1.0));
        } else if p.is_hovered(&UiAction::ActivateTab(tab.id)) {
            p.quad(rc, pal.surface_hover, 8.0);
        }
        p.hit(rc, UiAction::ActivateTab(tab.id));
        tab_icon(p, tab, r(rc.x + 10.0, rc.y + 9.0, 16.0, 16.0));
        let title_w = rc.width - 36.0 - 30.0;
        let color = if active { pal.text_primary } else { pal.text_secondary };
        p.label(r(rc.x + 36.0, rc.y, title_w, rc.height), &truncate(&tab_title(tab), (title_w / 7.0) as usize), 12.5, color);
        p.icon_button(r(rc.x + rc.width - 28.0, rc.y + 7.0, 20.0, 20.0), "×", pal.text_muted, UiAction::CloseTab(tab.id));
        y += 38.0;
    }
    let new_row = r(10.0, y, SIDEBAR_W - 20.0, 34.0);
    if p.is_hovered(&UiAction::NewTab) {
        p.quad(new_row, pal.surface_hover, 8.0);
    }
    p.label(r(new_row.x + 12.0, new_row.y, new_row.width - 12.0, new_row.height), "+  Nouvel onglet", 12.5, pal.text_secondary);
    p.hit(new_row, UiAction::NewTab);

    // Barre inférieure.
    p.separator_h(0.0, bottom, SIDEBAR_W);
    let by = bottom + 6.0;
    p.icon_button(r(10.0, by, 34.0, 32.0), "•••", pal.text_secondary, UiAction::ToggleMenu);
    ram_badge(p, input, r((SIDEBAR_W - 80.0) / 2.0, by + 5.0, 80.0, 22.0));
    let tg = r(SIDEBAR_W - 10.0 - 34.0, by, 34.0, 32.0);
    if p.is_hovered(&UiAction::ToggleLayout) {
        p.quad(tg, pal.surface_hover, 7.0);
    }
    // Icône `[|]`.
    p.push_quad(Quad::rounded(tg.x + 7.0, tg.y + 8.0, 20.0, 16.0, imagine_gpu::Color::TRANSPARENT, 4.0).with_border(pal.text_secondary, 1.5));
    p.quad(r(tg.x + 13.0, tg.y + 8.0, 1.5, 16.0), pal.text_secondary, 0.0);
    p.hit(tg, UiAction::ToggleLayout);
}

// ───────────────────────────── Contenu ─────────────────────────────

fn draw_content(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, vertical: bool) {
    let pal = p.pal;
    let tab = input.browser.active_tab_meta();
    let native_drawn = tab.is_some_and(|t| t.engine != EngineKind::WebView);
    let web_loading = tab.is_some_and(|t| t.engine == EngineKind::WebView && t.is_loading);
    if vertical {
        // Cadre arrondi autour de la zone de contenu (la WebView s'y superpose).
        let fill = if native_drawn || web_loading { pal.content_bg } else { pal.toolbar_bg };
        p.bordered(rc, fill, 10.0, pal.border);
    } else if native_drawn || web_loading {
        p.quad(rc, pal.content_bg, 0.0);
    }
    if let Some(t) = tab {
        if web_loading {
            let host = short_host(&t.url);
            let msg = if host.is_empty() { "Chargement…".to_string() } else { format!("Chargement de {host}…") };
            p.centered(rc, &msg, 14.0, pal.text_muted, FontWeight::Medium);
        }
        pages::draw_page(p, input, t, rc);
        if vertical && t.is_loading && input.ui.load_progress > 0.0 {
            let pw = (rc.width - 16.0) * input.ui.load_progress.clamp(0.05, 1.0);
            p.quad(r(rc.x + 8.0, rc.y, pw, 2.5), pal.accent_bright, 1.25);
        }
    }
}
