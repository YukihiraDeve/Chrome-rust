//! Menus du chrome et popover de favoris, en coordonnées fenêtre.

use std::borrow::Cow;
use std::collections::HashSet;

use imagine_core::{
    extract_monogram, AvailableUpdate, Bookmark, BookmarkFolder, BookmarksBarMode, BrowserState,
    InternalPage, LayoutMode, UpdateStatus, BOOKMARKS_BAR_FOLDER_ID, OTHER_BOOKMARKS_FOLDER_ID,
};
use imagine_engine::Rect;
use imagine_gpu::{Color, FontWeight, ImageId, Quad, TextAlign, TextSpan};

use crate::components::{self, ButtonSize, ButtonVariant, ControlState};
use crate::draw::{approx_text_width, r, safe_text_width, short_host, truncate, Painter};
use crate::layout::{BookmarkDropdownPanel, MainMenuScrollPanel, RenderInput};
use crate::pages::{
    append_page_view, draw_field_text, page_intersection, page_painter, FieldFocus,
};
use crate::state::{
    BookmarkPopoverState, MainMenuFocus, MainSubmenu, PlatformChrome, SettingsSection, UiAction,
    UiState,
};
use crate::tokens::{ControlH, Radius, TypeScale};

const MAIN_W: f32 = 288.0;
const SUBMENU_W: f32 = 354.0;
const SUBMENU_GAP: f32 = 6.0;
const ROW_H: f32 = 34.0;
const TOGGLE_H: f32 = 36.0;
const ZOOM_H: f32 = 38.0;
const PAD: f32 = 6.0;
const SEP_H: f32 = 9.0;
const MARGIN: f32 = 8.0;
const MIN_MENU_SCALE: f32 = 0.64;
const MIN_READABLE_ITEM_W: f32 = 18.0;
const SCROLLBAR_W: f32 = 3.0;
const FOLDER_ROW_H: f32 = 38.0;
const FOLDER_ROW_GAP: f32 = 4.0;
const FOLDER_PAD_Y: f32 = 10.0;
const FOLDER_PAD_X: f32 = 12.0;

/// Touches de navigation clavier traitées par le menu principal ⋯.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuNavKey {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    BackTab,
    Activate,
    Escape,
}

/// Résultat d'une touche transmise au menu principal ⋯.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuKeyOutcome {
    /// Non géré (menu inactif ou touche sans effet).
    Ignored,
    /// État du menu mis à jour (focus, sous-menu ou défilement).
    Updated,
    /// Ferme le menu principal (Échap à la racine).
    CloseMenu,
    /// Exécute l'action sélectionnée.
    Trigger(UiAction),
}

/// Contexte minimal pour piloter le menu principal au clavier sans fenêtre.
#[derive(Debug, Clone, Copy)]
pub struct MainMenuContext<'a> {
    pub browser: &'a BrowserState,
    pub bookmark_folders: &'a [BookmarkFolder],
    pub platform: PlatformChrome,
    pub width: f32,
    pub height: f32,
    pub overlay_opaque: bool,
    pub main_panel: Option<Rect>,
}

impl<'a> MainMenuContext<'a> {
    pub fn from_input(input: &'a RenderInput<'a>) -> Self {
        Self {
            browser: input.browser,
            bookmark_folders: input.data.bookmark_folders,
            platform: input.platform,
            width: input.width,
            height: input.height,
            overlay_opaque: input.overlay_opaque,
            main_panel: None,
        }
    }
}

/// Vrai si le menu principal est l'overlay actif et doit recevoir la navigation clavier
/// (aucune zone d'édition, modale ou overlay prioritaire ouvert).
pub fn main_menu_keyboard_active(ui: &UiState) -> bool {
    ui.menu_open
        && ui.onboarding.is_none()
        && !ui.content_fullscreen
        && !ui.omnibox_open
        && ui.context_menu.is_none()
        && ui.pending_confirmation.is_none()
        && !ui.split_popover_open
        && ui.split_pane_menu.is_none()
        && ui.bookmark_popover.is_none()
        && !ui.password_picker_open
        && ui.open_bookmark_folder.is_none()
        && !ui.find_open
        && !ui.add_shortcut_open
        && !ui.add_password_open
        && !ui.add_bookmark_modal_open
        && !ui.new_folder_modal_open
        && !ui.history_search_focused
        && !ui.settings_search_focused
        && !ui.bookmarks_search_focused
}

enum Icon {
    Glyph(&'static str),
    Mascot,
    Folder,
    Bookmark(String),
}

enum Row<'a> {
    Item {
        icon: Icon,
        label: Cow<'a, str>,
        end: &'static str,
        action: UiAction,
    },
    Heading(Cow<'a, str>),
    Separator,
    Zoom(f64),
    Toggle {
        label: Cow<'a, str>,
        shortcut: &'static str,
        value: bool,
        action: UiAction,
    },
}

impl Row<'_> {
    fn height(&self) -> f32 {
        match self {
            Self::Item { .. } => ROW_H,
            Self::Heading(_) => 22.0,
            Self::Separator => SEP_H,
            Self::Zoom(_) => ZOOM_H,
            Self::Toggle { .. } => TOGGLE_H,
        }
    }
}

fn item<'a>(
    icon: &'static str,
    label: impl Into<Cow<'a, str>>,
    end: &'static str,
    action: UiAction,
) -> Row<'a> {
    Row::Item {
        icon: Icon::Glyph(icon),
        label: label.into(),
        end,
        action,
    }
}

fn install_update_item(update: &AvailableUpdate) -> Row<'static> {
    item(
        "↑",
        format!("Mettre à jour vers v{}", update.version),
        "",
        UiAction::InstallUpdate,
    )
}

fn folder_item<'a>(name: &'a str, end: &'static str, action: UiAction) -> Row<'a> {
    Row::Item {
        icon: Icon::Folder,
        label: name.into(),
        end,
        action,
    }
}

pub(crate) fn bookmark_action(bookmark: &Bookmark) -> UiAction {
    UiAction::OpenBookmark {
        id: bookmark.id,
        url: bookmark.url.clone(),
    }
}

pub(crate) fn bookmark_label(bookmark: &Bookmark) -> &str {
    if bookmark.title.is_empty() {
        &bookmark.url
    } else {
        &bookmark.title
    }
}

pub(crate) fn folder_icon(p: &mut Painter, rc: Rect, color: Color) {
    let x = rc.x + (rc.width - 12.0) / 2.0;
    let y = rc.y + (rc.height - 9.0) / 2.0;
    p.quad(r(x + 1.0, y, 4.0, 1.0), color, 0.5);
    p.quad(r(x, y + 1.0, 1.0, 2.0), color, 0.5);
    p.push_quad(
        Quad::rounded(x, y + 2.0, 12.0, 8.0, Color::TRANSPARENT, 1.5).with_border(color, 1.0),
    );
}

pub(crate) fn bookmarks_in(
    folder_id: i64,
    data: &[Bookmark],
) -> impl DoubleEndedIterator<Item = &Bookmark> {
    data.iter().filter(move |bookmark| {
        bookmark.folder_id == folder_id
            || (folder_id == BOOKMARKS_BAR_FOLDER_ID && bookmark.folder_id <= 0)
    })
}

pub(crate) fn folder_name<'a>(input: &RenderInput<'a>, folder_id: i64) -> &'a str {
    match folder_id {
        BOOKMARKS_BAR_FOLDER_ID => "Barre de favoris",
        OTHER_BOOKMARKS_FOLDER_ID => "Autres favoris",
        id => input
            .data
            .bookmark_folders
            .iter()
            .find(|f| f.id == id)
            .map_or("Barre de favoris", |f| f.name.as_str()),
    }
}

fn rows_height(rows: &[Row<'_>]) -> f32 {
    2.0 * PAD + rows.iter().map(Row::height).sum::<f32>()
}

fn surface(p: &mut Painter, panel: Rect, background_action: UiAction) {
    let pal = p.pal;
    p.push_quad(
        Quad::rounded(
            panel.x,
            panel.y,
            panel.width,
            panel.height,
            pal.overlay_bg,
            12.0,
        )
        .with_border(pal.border_strong, 1.0)
        .with_shadow(pal.shadow, 28.0, 10.0),
    );
    p.hit(panel, background_action);
}

#[derive(Debug, Clone, Copy)]
struct MenuLayout {
    panel: Rect,
    view: Rect,
    pad_y: f32,
    inset: f32,
    row_w: f32,
    scale: f32,
    inner_height: f32,
    scroll_limit: f32,
}

impl MenuLayout {
    fn compute(panel: Rect, rows: &[Row<'_>]) -> Self {
        let natural = rows_height(rows);
        if natural <= 0.0 || panel.width <= 0.0 || panel.height <= 0.0 {
            return Self {
                panel,
                view: Rect::default(),
                pad_y: 0.0,
                inset: 0.0,
                row_w: 0.0,
                scale: 0.0,
                inner_height: 0.0,
                scroll_limit: 0.0,
            };
        }
        let raw_scale = (panel.height / natural).min(1.0);
        let scale = raw_scale.max(MIN_MENU_SCALE);
        let pad_y = (PAD * scale).min(panel.height * 0.25);
        let view_pad = pad_y.floor();
        let view = r(
            panel.x,
            panel.y + view_pad,
            panel.width,
            (panel.height - 2.0 * view_pad).max(0.0),
        );
        let inner_height = rows.iter().map(Row::height).sum::<f32>() * scale;
        let content_view_h = (panel.height - 2.0 * pad_y).max(0.0);
        let scroll_limit = if inner_height > content_view_h + 0.5 {
            inner_height - content_view_h
        } else {
            0.0
        };
        let inset = PAD.min(panel.width / 8.0);
        let scrollbar_space = if scroll_limit > 0.0 && panel.width >= 60.0 {
            SCROLLBAR_W + 2.0
        } else {
            0.0
        };
        let row_w = (panel.width - 2.0 * inset - scrollbar_space).max(0.0);
        Self {
            panel,
            view,
            pad_y,
            inset,
            row_w,
            scale,
            inner_height,
            scroll_limit,
        }
    }

    fn row_span(&self, rows: &[Row<'_>], row_idx: usize) -> Option<(f32, f32)> {
        let row = rows.get(row_idx)?;
        let top = rows[..row_idx].iter().map(Row::height).sum::<f32>() * self.scale;
        Some((top, row.height() * self.scale))
    }

    fn row_rect(&self, top: f32, height: f32, scroll: f32) -> Rect {
        r(
            self.panel.x + self.inset,
            self.panel.y + self.pad_y + top - scroll,
            self.row_w,
            height,
        )
    }

    fn positioned_rows<'rows, 'data>(
        &self,
        rows: &'rows [Row<'data>],
        scroll: f32,
    ) -> impl Iterator<Item = (usize, Rect, &'rows Row<'data>)> {
        let mut y = self.panel.y + self.pad_y - scroll;
        let x = self.panel.x + self.inset;
        let width = self.row_w;
        let scale = self.scale;
        rows.iter().enumerate().map(move |(i, row)| {
            let height = row.height() * scale;
            let rc = r(x, y, width, height);
            y += height;
            (i, rc, row)
        })
    }

    fn ensure_row_visible(&self, rows: &[Row<'_>], row_idx: usize, scroll: f32) -> f32 {
        let Some((top, height)) = self.row_span(rows, row_idx) else {
            return scroll.clamp(0.0, self.scroll_limit);
        };
        let visible_h = (self.panel.height - 2.0 * self.pad_y).max(0.0);
        let mut s = scroll.clamp(0.0, self.scroll_limit);
        if top < s {
            s = top;
        } else if top + height > s + visible_h {
            s = (top + height - visible_h).max(0.0);
        }
        s.clamp(0.0, self.scroll_limit)
    }

    fn page_step(&self) -> usize {
        let row_h = (ROW_H * self.scale).max(1.0);
        ((self.view.height / row_h).floor() as usize)
            .saturating_sub(1)
            .max(1)
    }
}

#[derive(Clone, Copy)]
enum RowFocus {
    None,
    Row(usize),
    Zoom(usize, u8),
}

const ZOOM_SLOTS: [(f32, UiAction, bool); 4] = [
    (30.0, UiAction::ZoomOut, true),
    (56.0, UiAction::ResetZoom, false),
    (30.0, UiAction::ZoomIn, true),
    (36.0, UiAction::ToggleWindowFullscreen, false),
];

fn zoom_slot_action(slot: u8) -> UiAction {
    ZOOM_SLOTS[usize::from(slot.min(3))].1.clone()
}

fn text_visible_in(text: &TextSpan, view: Rect) -> bool {
    text.x >= view.x
        && text.y >= view.y
        && text.y + text.max_height <= view.y + view.height
        && (view.x + view.width - text.x) > 0.0
}

/// Retraits gauche et droit du libellé d'une commande : resserrés dans un sous-menu étroit.
fn item_padding(row_w: f32) -> (f32, f32) {
    if row_w >= 200.0 {
        (34.0, 8.0)
    } else if row_w >= 96.0 {
        (29.0, 5.0)
    } else {
        (6.0, 8.0)
    }
}

/// Libellé court d'un réglage, quand la ligne est trop étroite et trop basse pour le nom complet.
fn short_toggle_label(label: &str) -> &str {
    match label {
        "Masquer automatiquement les onglets" => "Masquer les onglets",
        _ => label,
    }
}

fn row_is_readable(layout: &MenuLayout, row: &Row<'_>, zoom_slot: Option<u8>) -> bool {
    let row_h = row.height() * layout.scale;
    if row_h <= 0.0 || layout.row_w <= 0.0 || layout.view.height <= 0.0 {
        return false;
    }
    match row {
        Row::Item { action, .. } => {
            let font_size = if action == &UiAction::InstallUpdate && layout.row_w < 160.0 {
                12.0_f32
            } else {
                13.0
            };
            let font = font_size.min(row_h - 3.0);
            let line_h = (font * 1.3).round();
            if font < 8.0 || layout.row_w < MIN_READABLE_ITEM_W || layout.view.height < line_h {
                return false;
            }
            let show_icon = layout.row_w >= 96.0;
            let (padding, end_pad) = item_padding(layout.row_w);
            let label_w = layout.row_w - padding - end_pad;
            show_icon || label_w >= font
        }
        Row::Toggle { .. } => {
            let font = TypeScale::CAPTION.size.min(row_h - 4.0);
            let line_h = (font * 1.3).round();
            row_h >= 14.0 && layout.row_w >= 40.0 && font >= 8.0 && layout.view.height >= line_h
        }
        Row::Zoom(_) => {
            let controls_w = 152.0_f32.min(layout.row_w);
            let height = 30.0_f32.min(row_h);
            let check = |slot: usize| {
                let width = controls_w * ZOOM_SLOTS[slot].0 / 152.0;
                let font = 13.0_f32.min((height - 2.0).min(width * 0.8));
                let line_h = (font * 1.3).round();
                font >= 8.0 && width >= 8.0 && height >= 10.0 && layout.view.height >= line_h
            };
            match zoom_slot {
                Some(slot) => check(usize::from(slot.min(3))),
                None => (0..4).any(check),
            }
        }
        Row::Heading(_) | Row::Separator => false,
    }
}

fn focusable_row_indices(rows: &[Row<'_>]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter_map(|(i, row)| {
            matches!(row, Row::Item { .. } | Row::Toggle { .. } | Row::Zoom(_)).then_some(i)
        })
        .collect()
}

fn focus_ring(p: &mut Painter, rect: Rect, radius: f32) {
    let pal = p.pal;
    p.push_quad(
        Quad::rounded(
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            pal.accent_soft,
            radius,
        )
        .with_border(pal.accent, 1.5),
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_rows(
    p: &mut Painter,
    input: &RenderInput<'_>,
    layout: MenuLayout,
    rows: &[Row<'_>],
    scroll: f32,
    active_submenu_row: Option<usize>,
    focus: RowFocus,
    background_action: UiAction,
) -> Option<Rect> {
    surface(p, layout.panel, background_action);
    if layout.view.width <= 0.0 || layout.view.height <= 0.0 {
        return None;
    }
    let mut active_anchor = None;
    for (row_idx, rc, row) in layout.positioned_rows(rows, scroll) {
        let visible = page_intersection(rc, layout.view);
        if visible.height == 0.0 {
            continue;
        }
        let mut row_p = page_painter(p, input);
        match row {
            Row::Item {
                icon,
                label,
                end,
                action,
            } => {
                let selected = active_submenu_row == Some(row_idx);
                let focused = matches!(focus, RowFocus::Row(i) if i == row_idx);
                draw_item(&mut row_p, rc, icon, label, end, action, selected, focused);
                if !row_p
                    .list
                    .texts
                    .iter()
                    .any(|text| text_visible_in(text, layout.view))
                {
                    continue;
                }
                append_page_view(p, row_p, layout.view);
                if selected {
                    active_anchor = Some(visible);
                    let right_edge = rc.x + rc.width;
                    let right_strip = (layout.panel.x + layout.panel.width - right_edge).max(0.0);
                    if layout.inset > 0.0 {
                        p.hit(
                            r(layout.panel.x, visible.y, layout.inset, visible.height),
                            UiAction::KeepSubmenuOpen,
                        );
                    }
                    if right_strip > 0.0 {
                        p.hit(
                            r(right_edge, visible.y, right_strip, visible.height),
                            UiAction::KeepSubmenuOpen,
                        );
                    }
                }
            }
            Row::Heading(label) if rc.height >= 14.0 => {
                let (left, right) = if rc.width >= 200.0 {
                    (10.0, 10.0)
                } else {
                    (6.0, 4.0)
                };
                let width = (rc.width - left - right).max(0.0);
                row_p.text_ex(
                    r(rc.x + left, rc.y, width, rc.height),
                    label,
                    TypeScale::CAPTION.size,
                    p.pal.text_secondary,
                    FontWeight::SemiBold,
                    TextAlign::Left,
                );
                append_page_view(p, row_p, layout.view);
            }
            Row::Separator if rc.height >= 1.0 => {
                row_p.separator_h(rc.x, rc.y + (rc.height / 2.0).floor(), rc.width);
                append_page_view(p, row_p, layout.view);
            }
            Row::Zoom(zoom) => {
                let focused_slot = match focus {
                    RowFocus::Zoom(i, slot) if i == row_idx => Some(slot),
                    _ => None,
                };
                draw_zoom(&mut row_p, rc, *zoom, focused_slot);
                let visible_texts: Vec<Rect> = row_p
                    .list
                    .texts
                    .iter()
                    .filter(|t| text_visible_in(t, layout.view))
                    .map(|t| r(t.x, t.y, t.max_width, t.max_height))
                    .collect();
                row_p.hits.retain(|hit| {
                    visible_texts.iter().any(|tb| {
                        let inter = page_intersection(hit.rect, *tb);
                        inter.width > 0.0 && inter.height > 0.0
                    })
                });
                if !visible_texts.is_empty() {
                    append_page_view(p, row_p, layout.view);
                }
            }
            Row::Toggle {
                label,
                shortcut,
                value,
                action,
            } => {
                let focused = matches!(focus, RowFocus::Row(i) if i == row_idx);
                draw_toggle(
                    &mut row_p, input.ui, rc, label, shortcut, *value, action, focused,
                );
                if row_p
                    .list
                    .texts
                    .iter()
                    .any(|text| text_visible_in(text, layout.view))
                {
                    append_page_view(p, row_p, layout.view);
                }
            }
            _ => {}
        }
    }
    if layout.scroll_limit > 0.0 && layout.view.height >= 24.0 && layout.panel.width >= 40.0 {
        let visible_h = layout.view.height;
        let total_h = layout.inner_height.max(visible_h);
        let thumb_h = ((visible_h / total_h) * visible_h).clamp(16.0_f32.min(visible_h), visible_h);
        let ratio = (scroll / layout.scroll_limit).clamp(0.0, 1.0);
        let thumb_y = layout.view.y + ratio * (visible_h - thumb_h);
        p.quad(
            r(
                layout.panel.x + layout.panel.width - SCROLLBAR_W - 2.0,
                thumb_y,
                SCROLLBAR_W,
                thumb_h,
            ),
            p.pal.text_muted.with_alpha(0.45),
            SCROLLBAR_W * 0.5,
        );
    }
    active_anchor
}

#[allow(clippy::too_many_arguments)]
fn draw_item(
    p: &mut Painter,
    row: Rect,
    icon: &Icon,
    label: &str,
    end: &str,
    action: &UiAction,
    selected: bool,
    focused: bool,
) {
    let pal = p.pal;
    let font_size = if action == &UiAction::InstallUpdate && row.width < 160.0 {
        12.0_f32
    } else {
        13.0
    };
    let font = font_size.min(row.height - 3.0);
    if font < 8.0 || row.width < MIN_READABLE_ITEM_W {
        return;
    }
    let end_font = font.min(TypeScale::CAPTION.size);
    let show_icon = row.width >= 96.0;
    let (padding, end_pad) = item_padding(row.width);
    // L'estimation prudente majore la largeur réelle d'environ 20 % : on en garde une partie.
    let fits = |font: f32, width: f32| safe_text_width(label, font) * 0.88 <= width;
    let end_room = (safe_text_width(end, end_font) + 4.0).min(row.width * 0.4);
    // À l'étroit, le nom de la commande compte plus que le rappel de son raccourci.
    let full_w = row.width - padding - end_pad;
    let (end, end_w) = if end == "›" || fits(font, full_w - end_room) || full_w < font {
        (end, end_room)
    } else {
        ("", 0.0)
    };
    let label_w = full_w - end_w;
    // Un libellé trop long d'un rien est réduit plutôt que coupé.
    let font = [font, font.min(TypeScale::CAPTION.size)]
        .into_iter()
        .find(|size| fits(*size, label_w))
        .unwrap_or(font);
    if label_w < font && !show_icon {
        return;
    }
    if focused {
        focus_ring(p, row, 7.0);
    } else if selected || p.is_hovered(action) {
        p.quad(
            row,
            if selected {
                pal.accent_soft
            } else {
                pal.overlay_selected
            },
            7.0,
        );
    }
    p.hit(row, action.clone());
    if show_icon {
        let icon_rect = r(row.x + 7.0, row.y, 20.0, row.height);
        match icon {
            Icon::Glyph(glyph) => p.centered(
                icon_rect,
                glyph,
                font + 1.0,
                if *glyph == "✓" {
                    pal.accent_text
                } else {
                    pal.text_secondary
                },
                FontWeight::Medium,
            ),
            Icon::Folder => folder_icon(p, icon_rect, pal.text_secondary),
            Icon::Mascot if row.height >= 16.0 => p.image(
                r(
                    icon_rect.x + 2.0,
                    row.y + (row.height - 16.0) / 2.0,
                    16.0,
                    16.0,
                ),
                ImageId::Mascot,
            ),
            Icon::Mascot => {}
            Icon::Bookmark(monogram) => p.monogram(
                r(
                    icon_rect.x + 2.0,
                    row.y + (row.height - 16.0) / 2.0,
                    16.0,
                    16.0,
                ),
                monogram,
                9.0,
            ),
        }
    }
    if label_w >= font {
        p.label(
            r(row.x + padding, row.y, label_w, row.height),
            &if fits(font, label_w) {
                label.to_string()
            } else {
                truncate(label, (label_w / (font * 0.53)) as usize)
            },
            font,
            // Même code couleur que les menus contextuels.
            if action.is_deletion() {
                pal.danger
            } else {
                pal.text_primary
            },
        );
    }
    if !end.is_empty() && end_w >= 5.0 {
        p.text_ex(
            r(
                row.x + row.width - end_w - end_pad,
                row.y,
                end_w,
                row.height,
            ),
            end,
            end_font,
            pal.text_secondary,
            FontWeight::Regular,
            TextAlign::Right,
        );
    }
}

fn draw_zoom(p: &mut Painter, row: Rect, zoom: f64, focused_slot: Option<u8>) {
    let pal = p.pal;
    let controls_w = 152.0_f32.min(row.width);
    if row.width >= 218.0 && row.height >= 12.0 {
        p.centered(
            r(row.x + 7.0, row.y, 20.0, row.height),
            "⊕",
            14.0,
            pal.text_secondary,
            FontWeight::Medium,
        );
        p.label(
            r(
                row.x + 34.0,
                row.y,
                row.width - controls_w - 34.0,
                row.height,
            ),
            "Zoom",
            13.0,
            pal.text_primary,
        );
    }
    let mut x = row.x + row.width - controls_w;
    let height = 30.0_f32.min(row.height);
    let y = row.y + (row.height - height) / 2.0;
    let labels = [
        Cow::Borrowed("−"),
        Cow::Owned(format!("{} %", (zoom * 100.0).round())),
        Cow::Borrowed("+"),
        Cow::Borrowed("⛶"),
    ];
    for (slot, ((fraction, action, outlined), label)) in
        ZOOM_SLOTS.iter().zip(labels.iter()).enumerate()
    {
        let width = controls_w * *fraction / 152.0;
        let rc = r(x, y, width, height);
        let font = 13.0_f32.min((height - 2.0).min(width * 0.8));
        if font >= 8.0 && width >= 8.0 && height >= 10.0 {
            let focused = focused_slot == Some(slot as u8);
            if focused {
                focus_ring(p, rc, 7.0);
            } else {
                let fill = if p.is_hovered(action) {
                    pal.overlay_selected
                } else {
                    pal.overlay_bg
                };
                if *outlined {
                    p.bordered(rc, fill, 7.0, pal.border_strong);
                } else if p.is_hovered(action) {
                    p.quad(rc, fill, 7.0);
                }
            }
            p.centered(rc, label, font, pal.text_primary, FontWeight::Medium);
            p.hit(rc, action.clone());
        }
        x += width;
    }
}

fn shortcut(platform: PlatformChrome, mac: &'static str, windows: &'static str) -> &'static str {
    match platform {
        PlatformChrome::MacOs => mac,
        PlatformChrome::Windows => windows,
    }
}

pub(crate) fn bookmarks_bar_shortcut(platform: PlatformChrome) -> &'static str {
    shortcut(platform, "⇧⌘B", "Ctrl+Maj+B")
}

pub(crate) fn compact_tabs_shortcut(platform: PlatformChrome) -> &'static str {
    shortcut(platform, "⇧⌘E", "Ctrl+Maj+E")
}

#[allow(clippy::too_many_arguments)]
fn draw_toggle(
    p: &mut Painter,
    ui: &UiState,
    row: Rect,
    label: &str,
    shortcut_label: &str,
    value: bool,
    action: &UiAction,
    focused: bool,
) {
    let pal = p.pal;
    if row.height < 14.0 || row.width < 40.0 {
        return;
    }
    let has_shortcut = !shortcut_label.is_empty();
    let long_shortcut = shortcut_label.chars().count() >= 7;
    let sc_font = TypeScale::CAPTION.size.min(row.height - 3.0);
    let sc_w = if has_shortcut && row.width >= 180.0 {
        safe_text_width(shortcut_label, sc_font).min(row.width * 0.25)
    } else {
        0.0
    };
    let switch_w = if row.width >= 96.0 {
        ControlH::SWITCH_W
    } else {
        0.0
    };
    let switch_h = ControlH::SWITCH_H;
    let right_margin = if long_shortcut { 4.0 } else { 6.0 };
    let gap = if long_shortcut { 3.0 } else { 5.0 };
    let right_x = row.x + row.width - right_margin;
    let switch_right = right_x - if sc_w > 0.0 { sc_w + gap } else { 0.0 };
    let label_x = row.x + if long_shortcut { 5.0 } else { 8.0 };
    let label_w = (switch_right - switch_w - gap - label_x).max(0.0);
    let base_font = if long_shortcut {
        TypeScale::CAPTION.size
    } else {
        12.5
    };
    let font = base_font.min(row.height - 4.0);
    let show_label = label_w >= font && font >= 8.0;
    let show_switch = switch_w > 0.0 && row.height >= switch_h;
    if !show_label && !show_switch {
        return;
    }
    if focused {
        focus_ring(p, row, Radius::SM);
    } else if p.is_pressed(action) {
        p.quad(row, pal.state_pressed, Radius::SM);
    } else if p.is_hovered(action) {
        p.quad(row, pal.overlay_selected, Radius::SM);
    }
    p.hit(row, action.clone());
    if sc_w > 0.0 {
        p.text_ex(
            r(right_x - sc_w, row.y, sc_w, row.height),
            shortcut_label,
            sc_font,
            pal.text_secondary,
            FontWeight::Regular,
            TextAlign::Right,
        );
    }
    if show_switch {
        let switch_t = ui.motion.toggle_value(action.anim_tag(), value);
        let state = ControlState::from_ui(ui, action, false, false);
        components::toggle_switch(
            p,
            r(
                switch_right - switch_w,
                row.y + (row.height - switch_h) * 0.5,
                switch_w,
                switch_h,
            ),
            switch_t,
            state,
            None,
        );
    }
    if show_label {
        let text_w = approx_text_width(label, font);
        let mut lines_w = label_w;
        let mut line_h = (font * 1.25).min(row.height * 0.5);
        let mut wrapped_font = font;
        if !has_shortcut && text_w > label_w {
            let wrapped_w = label
                .match_indices(' ')
                .map(|(i, _)| {
                    approx_text_width(&label[..i], font)
                        .max(approx_text_width(&label[i + 1..], font))
                })
                .fold(text_w, f32::min);
            line_h = line_h.min((row.height - 4.0) * 0.5);
            wrapped_font = font.min(line_h).min(font * label_w / wrapped_w);
            // Largeur de la plus longue moitié : le texte occupe toujours deux lignes, donc reste
            // centré sur l'interrupteur même si la police est plus étroite que l'estimation.
            lines_w = (wrapped_w * wrapped_font / font).min(label_w);
        }
        let two_lines = (!has_shortcut || label_w < 130.0)
            && text_w > label_w
            && wrapped_font >= TypeScale::CAPTION.size
            && row.height >= 2.0 * line_h + 4.0;
        if two_lines {
            let text_h = 2.0 * line_h;
            let span = TextSpan::new(
                label_x,
                (row.y + (row.height - text_h) * 0.5).round(),
                lines_w,
                text_h,
                label,
                wrapped_font,
                pal.text_primary,
            )
            .with_line_height(line_h)
            .multiline();
            p.list.push_text(span);
        } else {
            let label = if text_w > label_w && !has_shortcut {
                short_toggle_label(label)
            } else {
                label
            };
            let text_w = approx_text_width(label, font);
            let (font, char_factor) = if !has_shortcut && text_w > label_w {
                (
                    font.min(
                        (font * label_w / text_w)
                            .floor()
                            .max(TypeScale::CAPTION.size),
                    ),
                    0.56,
                )
            } else {
                (font, if long_shortcut { 0.43 } else { 0.48 })
            };
            p.label(
                r(label_x, row.y, label_w, row.height),
                &truncate(label, (label_w / (font * char_factor)) as usize),
                font,
                pal.text_primary,
            );
        }
    }
}

fn main_rows(input: &RenderInput<'_>) -> Vec<Row<'static>> {
    main_rows_for(input.browser, input.ui, input.platform)
}

fn main_rows_for(
    browser: &BrowserState,
    ui: &UiState,
    platform: PlatformChrome,
) -> Vec<Row<'static>> {
    use MainSubmenu::{Bookmarks, Help, History, MoreTools, Passwords};
    use UiAction::HoverMainSubmenu as hover;
    let keys = |mac, windows| shortcut(platform, mac, windows);
    let zoom = browser.active_tab_meta().map_or(1.0, |tab| tab.zoom_factor);
    let update = match &ui.update_status {
        UpdateStatus::Available(update) => Some(install_update_item(update)),
        UpdateStatus::Downloading {
            version,
            progress_pct,
        } => {
            let mut label = format!("Téléchargement v{version}…");
            if let Some(pct) = progress_pct {
                label.push_str(&format!(" {pct} %"));
            }
            Some(Row::Heading(label.into()))
        }
        UpdateStatus::Installing { version } => {
            Some(Row::Heading(format!("Installation de v{version}…").into()))
        }
        _ => None,
    };
    let mut rows = Vec::new();
    if let Some(row) = update {
        rows.extend([row, Row::Separator]);
    }
    rows.extend([
        item("+", "Nouvel onglet", keys("⌘T", "Ctrl+T"), UiAction::NewTab),
        item(
            "□",
            "Nouvelle fenêtre",
            keys("⌘N", "Ctrl+N"),
            UiAction::NewWindow,
        ),
        item(
            "◈",
            "Nouvelle fenêtre privée",
            keys("⇧⌘N", "Ctrl+Maj+N"),
            UiAction::NewPrivateWindow,
        ),
        Row::Separator,
        item("⚐", "Favoris", "›", hover(Bookmarks)),
        item("◷", "Historique", "›", hover(History)),
        item(
            "↓",
            "Téléchargements",
            keys("⌥⌘L", "Ctrl+J"),
            UiAction::OpenInternalPage(InternalPage::Downloads),
        ),
        item(
            "▦",
            "Extensions",
            "",
            UiAction::OpenInternalPage(InternalPage::Extensions),
        ),
        item("⚿", "Mots de passe et saisie auto", "›", hover(Passwords)),
        Row::Separator,
        Row::Zoom(zoom),
        Row::Separator,
        item("▤", "Imprimer…", keys("⌘P", "Ctrl+P"), UiAction::PrintPage),
        item(
            "⌕",
            "Rechercher dans la page…",
            keys("⌘F", "Ctrl+F"),
            UiAction::OpenFindInPage,
        ),
        item("⚒", "Plus d’outils", "›", hover(MoreTools)),
        Row::Separator,
    ]);
    if browser.settings.layout == LayoutMode::Horizontal {
        rows.push(Row::Toggle {
            label: "Masquer automatiquement les onglets".into(),
            shortcut: "",
            value: browser.settings.classic_tabs_autohide,
            action: UiAction::ToggleClassicTabsAutohide,
        });
    } else if browser.settings.layout == LayoutMode::Compact && !ui.compact_force_classic {
        rows.push(Row::Toggle {
            label: "Toujours afficher les onglets".into(),
            shortcut: compact_tabs_shortcut(platform),
            value: browser.settings.compact_tabs_pinned,
            action: UiAction::ToggleCompactTabsPinned,
        });
    }
    rows.extend([
        item("◉", "Personnaliser Imagine", "", UiAction::OpenCustomize),
        item(
            "⚙",
            "Paramètres",
            keys("⌘,", ""),
            UiAction::OpenInternalPage(InternalPage::Settings),
        ),
        item("ⓘ", "Aide", "›", hover(Help)),
        Row::Separator,
        item(
            "⇥",
            keys("Quitter Imagine", "Quitter"),
            keys("⌘Q", ""),
            UiAction::QuitApp,
        ),
    ]);
    rows
}

fn submenu_rows<'a>(input: &RenderInput<'a>, submenu: MainSubmenu) -> Vec<Row<'a>> {
    submenu_rows_for(
        input.browser,
        input.ui,
        input.data.bookmark_folders,
        input.platform,
        submenu,
    )
}

fn submenu_rows_for<'a>(
    browser: &'a BrowserState,
    ui: &UiState,
    bookmark_folders: &'a [BookmarkFolder],
    platform: PlatformChrome,
    submenu: MainSubmenu,
) -> Vec<Row<'a>> {
    let keys = |mac, windows| shortcut(platform, mac, windows);
    match submenu {
        MainSubmenu::Bookmarks => {
            let mode = browser.settings.bookmarks_bar_mode;
            let mark = match mode {
                BookmarksBarMode::Always => "✓",
                BookmarksBarMode::NewTabOnly => "•",
                BookmarksBarMode::Never => "",
            };
            let mut rows = vec![
                item(
                    "☆",
                    "Ajouter cet onglet aux favoris",
                    keys("⌘D", "Ctrl+D"),
                    UiAction::OpenBookmarkPopover,
                ),
                item(
                    "☆",
                    "Ajouter tous les onglets…",
                    keys("⇧⌘D", "Ctrl+Maj+D"),
                    UiAction::BookmarkAllTabs,
                ),
                Row::Separator,
                item(
                    mark,
                    format!("Barre de favoris : {}", mode.label()),
                    bookmarks_bar_shortcut(platform),
                    UiAction::ToggleBookmarksBar,
                ),
                item(
                    "⚐",
                    "Gestionnaire de favoris",
                    keys("⌥⌘B", "Ctrl+Maj+O"),
                    UiAction::OpenInternalPage(InternalPage::Bookmarks),
                ),
                Row::Separator,
            ];
            rows.extend(
                bookmark_folders
                    .iter()
                    .filter(|f| f.parent_id == Some(BOOKMARKS_BAR_FOLDER_ID))
                    .map(|f| folder_item(&f.name, "", UiAction::OpenBookmarkFolderInManager(f.id))),
            );
            rows.push(folder_item(
                "Autres favoris",
                "",
                UiAction::OpenBookmarkFolderInManager(OTHER_BOOKMARKS_FOLDER_ID),
            ));
            rows
        }
        MainSubmenu::History => {
            let mut rows = vec![
                item(
                    "◷",
                    "Historique complet",
                    keys("⌘Y", "Ctrl+H"),
                    UiAction::OpenInternalPage(InternalPage::History),
                ),
                Row::Separator,
                Row::Heading(if browser.closed_tabs.is_empty() {
                    "Aucun onglet fermé".into()
                } else {
                    "Onglets récemment fermés".into()
                }),
            ];
            let recent = browser.closed_tabs.iter().enumerate().rev().take(5);
            for (position, (index, (url, title))) in recent.enumerate() {
                let label = if title.is_empty() { url } else { title };
                let end = if position == 0 {
                    keys("⇧⌘T", "Ctrl+Maj+T")
                } else {
                    ""
                };
                rows.push(item(
                    "◎",
                    label.as_str(),
                    end,
                    UiAction::ReopenClosedTabAt(index),
                ));
            }
            rows.push(Row::Separator);
            rows.push(item(
                "×",
                "Effacer les données…",
                keys("⇧⌘⌫", "Ctrl+Maj+Suppr"),
                UiAction::ClearBrowsingData,
            ));
            rows
        }
        MainSubmenu::Passwords => {
            let open = UiAction::OpenInternalPage(InternalPage::Passwords);
            vec![
                item("⚿", "Mots de passe", "", open.clone()),
                item("▤", "Moyens de paiement", "", open.clone()),
                item("⌂", "Adresses", "", open),
            ]
        }
        MainSubmenu::MoreTools => vec![
            item(
                "▣",
                "Enregistrer la page sous…",
                keys("⌘S", "Ctrl+S"),
                UiAction::SavePage,
            ),
            item(
                "+",
                "Créer un raccourci…",
                "",
                UiAction::CreateShortcutFromActive,
            ),
            item("◫", "Mode Lecture", "", UiAction::ToggleReaderMode),
            item(
                "▧",
                "Capture d’écran",
                keys("⇧⌘S", ""),
                UiAction::TakeScreenshot,
            ),
            Row::Separator,
            item(
                "‹›",
                "Outils de développement",
                "F12",
                UiAction::OpenDevTools,
            ),
            item(
                "",
                "Afficher le code source",
                keys("⌥⌘U", "Ctrl+U"),
                UiAction::ViewPageSource,
            ),
            item(
                "▥",
                "Moniteur Mémoire",
                "",
                UiAction::OpenInternalPage(InternalPage::Memory),
            ),
        ],
        MainSubmenu::Help => vec![
            item("ⓘ", "Centre d’aide", "", UiAction::OpenHelpCenter),
            item(
                "⚑",
                "Signaler un problème…",
                keys("⌥⇧I", "Alt+Maj+I"),
                UiAction::ReportIssue,
            ),
            item("☆", "Nouveautés d’Imagine", "", UiAction::OpenWhatsNew),
            match &ui.update_status {
                UpdateStatus::Available(update) => install_update_item(update),
                _ => item(
                    "↑",
                    "Rechercher une mise à jour",
                    "",
                    UiAction::CheckForUpdates,
                ),
            },
            Row::Item {
                icon: Icon::Mascot,
                label: "À propos d’Imagine".into(),
                end: "",
                action: UiAction::OpenSettingsSection(SettingsSection::About),
            },
        ],
    }
}

fn margin(extent: f32) -> f32 {
    MARGIN.min(extent * 0.05)
}

fn panel_at(x: f32, y: f32, width: f32, height: f32, w: f32, h: f32) -> Rect {
    let mx = margin(w);
    let my = margin(h);
    let width = width.min(w - 2.0 * mx);
    let height = height.min(h - 2.0 * my);
    r(
        x.clamp(mx, (w - mx - width).max(mx)),
        y.clamp(my, (h - my - height).max(my)),
        width,
        height,
    )
}

fn union(a: Rect, b: Rect) -> Rect {
    let x = a.x.min(b.x);
    let y = a.y.min(b.y);
    r(
        x,
        y,
        (a.x + a.width).max(b.x + b.width) - x,
        (a.y + a.height).max(b.y + b.height) - y,
    )
}

fn side_panel(
    height: f32,
    group: Rect,
    row: Rect,
    right: bool,
    w: f32,
    h: f32,
    gap: f32,
) -> Option<Rect> {
    let edge = if right {
        group.x + group.width + gap
    } else {
        group.x - gap
    };
    let available = if right {
        w - margin(w) - edge
    } else {
        edge - margin(w)
    };
    let width = SUBMENU_W.min(available);
    if width < 24.0 {
        return None;
    }
    let x = if right { edge } else { edge - width };
    Some(panel_at(x, row.y - PAD, width, height, w, h))
}

fn submenu_bridge(p: &mut Painter, group: Rect, row: Rect, side: Rect) {
    let (left, right) = if side.x >= group.x + group.width {
        (group.x + group.width, side.x)
    } else {
        (side.x + side.width, group.x)
    };
    let top = row.y.min(side.y);
    let bottom = (row.y + row.height).max(side.y + side.height);
    p.hit(
        r(left, top, right - left, bottom - top),
        UiAction::KeepSubmenuOpen,
    );
}

fn main_panel_rect(rows: &[Row<'_>], dots: Rect, vertical: bool, viewport: Rect) -> Rect {
    let (w, h) = (viewport.width, viewport.height);
    let preferred_y = dots.y + dots.height + 4.0;
    let height = if vertical {
        dots.y - 6.0 - margin(h)
    } else {
        h - margin(h) - preferred_y
    };
    let height = rows_height(rows).min(if height >= 16.0 { height } else { h });
    let y = if vertical {
        dots.y - 6.0 - height
    } else {
        preferred_y
    };
    let width = MAIN_W.min((w - 2.0 * margin(w)) * if w < 400.0 { 0.68 } else { 1.0 });
    let x = if vertical {
        dots.x
    } else {
        dots.x + dots.width - width
    };
    panel_at(x, y, width, height, w, h)
}

fn find_submenu_row_index(rows: &[Row<'_>], submenu: MainSubmenu) -> Option<usize> {
    let target = UiAction::HoverMainSubmenu(submenu);
    rows.iter().position(|row| {
        matches!(
            row,
            Row::Item { action, .. } if *action == target
        )
    })
}

fn find_hovered_focus_index(
    rows: &[Row<'_>],
    focusable: &[usize],
    hovered: Option<&UiAction>,
) -> Option<(usize, u8)> {
    let action = hovered?;
    for (focus_idx, &row_idx) in focusable.iter().enumerate() {
        match &rows[row_idx] {
            Row::Item { action: a, .. } | Row::Toggle { action: a, .. } if a == action => {
                return Some((focus_idx, 0));
            }
            Row::Zoom(_) => {
                if let Some(slot) = ZOOM_SLOTS.iter().position(|(_, a, _)| a == action) {
                    return Some((focus_idx, slot as u8));
                }
            }
            _ => {}
        }
    }
    None
}

/// Choix au clavier dans un menu contextuel, comme dans le menu ⋯ : les flèches, Tab, Début et
/// Fin parcourent les commandes actives, Entrée ou Espace lance celle qui est en surbrillance,
/// Échap referme sans rien lancer.
pub fn handle_context_menu_key(ui: &mut UiState, key: MenuNavKey) -> MenuKeyOutcome {
    let Some(menu) = &ui.context_menu else {
        return MenuKeyOutcome::Ignored;
    };
    if key == MenuNavKey::Escape {
        return MenuKeyOutcome::CloseMenu;
    }
    let actions: Vec<&UiAction> = menu
        .items
        .iter()
        .filter(|item| !item.disabled)
        .map(|item| &item.action)
        .collect();
    let hovered = ui.hovered_action.as_ref();
    let current = hovered.and_then(|h| actions.iter().position(|&action| action == h));
    let count = actions.len();
    if count == 0 {
        return MenuKeyOutcome::Ignored;
    }
    let next = match key {
        MenuNavKey::Down | MenuNavKey::Tab => current.map_or(0, |i| (i + 1) % count),
        MenuNavKey::Up | MenuNavKey::BackTab => {
            current.map_or(count - 1, |i| (i + count - 1) % count)
        }
        MenuNavKey::Home | MenuNavKey::PageUp => 0,
        MenuNavKey::End | MenuNavKey::PageDown => count - 1,
        MenuNavKey::Activate => {
            return current.map_or(MenuKeyOutcome::Ignored, |i| {
                MenuKeyOutcome::Trigger(actions[i].clone())
            })
        }
        _ => return MenuKeyOutcome::Ignored,
    };
    let next = actions[next].clone();
    ui.hovered_action = Some(next);
    MenuKeyOutcome::Updated
}

/// Pilote le menu principal ⋯ et ses sous-menus au clavier (flèches, Tab, Home/End,
/// PageUp/PageDown, Entrée/Espace, Échap), avec défilement synchronisé et protection
/// contre l'activation d'éléments invisibles.
pub fn handle_main_menu_key(
    ctx: &MainMenuContext<'_>,
    ui: &mut UiState,
    key: MenuNavKey,
) -> MenuKeyOutcome {
    if !main_menu_keyboard_active(ui) {
        return MenuKeyOutcome::Ignored;
    }
    let viewport = r(0.0, 0.0, ctx.width.max(1.0), ctx.height.max(1.0));
    let (vertical, dots) = crate::layout::main_menu_anchor_rect(
        ctx.browser,
        ui,
        ctx.platform,
        viewport.width,
        viewport.height,
    );
    let rows = main_rows_for(ctx.browser, ui, ctx.platform);
    let panel = ctx
        .main_panel
        .unwrap_or_else(|| main_panel_rect(&rows, dots, vertical, viewport));
    let main_layout = MenuLayout::compute(panel, &rows);
    let main_focusable: Vec<usize> = focusable_row_indices(&rows)
        .into_iter()
        .filter(|&row_idx| row_is_readable(&main_layout, &rows[row_idx], None))
        .collect();

    if key == MenuNavKey::Escape {
        if let Some(sub) = ui.active_submenu.take() {
            ui.main_submenu_scroll_y = 0.0;
            ui.hovered_action = None;
            if let Some(parent_row) = find_submenu_row_index(&rows, sub) {
                if let Some(focus_idx) = main_focusable.iter().position(|&r| r == parent_row) {
                    ui.main_menu_focus = Some(MainMenuFocus::Main {
                        index: focus_idx,
                        zoom_slot: 0,
                    });
                    ui.main_menu_scroll_y =
                        main_layout.ensure_row_visible(&rows, parent_row, ui.main_menu_scroll_y);
                } else {
                    ui.main_menu_focus = None;
                }
            } else {
                ui.main_menu_focus = None;
            }
            return MenuKeyOutcome::Updated;
        }
        return MenuKeyOutcome::CloseMenu;
    }

    if main_focusable.is_empty() {
        return MenuKeyOutcome::Ignored;
    }

    let gap = if ctx.overlay_opaque { 0.0 } else { SUBMENU_GAP };
    let open_submenu_if_visible = |sub: MainSubmenu, ui: &mut UiState| -> bool {
        let Some(parent_row) = find_submenu_row_index(&rows, sub) else {
            return false;
        };
        let parent_scroll =
            main_layout.ensure_row_visible(&rows, parent_row, ui.main_menu_scroll_y);
        let Some((top, height)) = main_layout.row_span(&rows, parent_row) else {
            return false;
        };
        let anchor = page_intersection(
            main_layout.row_rect(top, height, parent_scroll),
            main_layout.view,
        );
        if anchor.height <= 0.0 {
            return false;
        }
        let sub_rows = submenu_rows_for(ctx.browser, ui, ctx.bookmark_folders, ctx.platform, sub);
        let Some(side) = side_panel(
            rows_height(&sub_rows),
            panel,
            anchor,
            vertical,
            viewport.width,
            viewport.height,
            gap,
        ) else {
            return false;
        };
        let sub_layout = MenuLayout::compute(side, &sub_rows);
        let first_readable = focusable_row_indices(&sub_rows)
            .into_iter()
            .find(|&row_idx| row_is_readable(&sub_layout, &sub_rows[row_idx], None));
        let Some(first_row) = first_readable else {
            return false;
        };
        ui.main_menu_scroll_y = parent_scroll;
        ui.active_submenu = Some(sub);
        ui.main_submenu_scroll_y = sub_layout.ensure_row_visible(&sub_rows, first_row, 0.0);
        ui.main_menu_focus = Some(MainMenuFocus::Submenu {
            submenu: sub,
            index: 0,
        });
        ui.hovered_action = None;
        true
    };

    // Navigation dans un sous-menu actif.
    if let Some(MainMenuFocus::Submenu { submenu, index }) = ui.main_menu_focus {
        if ui.active_submenu == Some(submenu) {
            let parent_row = find_submenu_row_index(&rows, submenu);
            let sub_rows =
                submenu_rows_for(ctx.browser, ui, ctx.bookmark_folders, ctx.platform, submenu);
            let side_opt = parent_row.and_then(|pr| {
                let ps = main_layout.ensure_row_visible(&rows, pr, ui.main_menu_scroll_y);
                let (top, height) = main_layout.row_span(&rows, pr)?;
                let anchor =
                    page_intersection(main_layout.row_rect(top, height, ps), main_layout.view);
                (anchor.height > 0.0).then_some(())?;
                side_panel(
                    rows_height(&sub_rows),
                    panel,
                    anchor,
                    vertical,
                    viewport.width,
                    viewport.height,
                    gap,
                )
            });
            if let Some(side) = side_opt {
                let sub_layout = MenuLayout::compute(side, &sub_rows);
                let sub_focusable: Vec<usize> = focusable_row_indices(&sub_rows)
                    .into_iter()
                    .filter(|&row_idx| row_is_readable(&sub_layout, &sub_rows[row_idx], None))
                    .collect();
                if !sub_focusable.is_empty() {
                    let count = sub_focusable.len();
                    let cur = index.min(count - 1);
                    let set_sub = |next: usize, ui: &mut UiState| {
                        ui.main_menu_focus = Some(MainMenuFocus::Submenu {
                            submenu,
                            index: next,
                        });
                        ui.main_submenu_scroll_y = sub_layout.ensure_row_visible(
                            &sub_rows,
                            sub_focusable[next],
                            ui.main_submenu_scroll_y,
                        );
                        ui.hovered_action = None;
                        MenuKeyOutcome::Updated
                    };
                    return match key {
                        MenuNavKey::Down | MenuNavKey::Tab => set_sub((cur + 1) % count, ui),
                        MenuNavKey::Up | MenuNavKey::BackTab => {
                            set_sub((cur + count - 1) % count, ui)
                        }
                        MenuNavKey::Home => set_sub(0, ui),
                        MenuNavKey::End => set_sub(count - 1, ui),
                        MenuNavKey::PageDown => {
                            set_sub((cur + sub_layout.page_step()).min(count - 1), ui)
                        }
                        MenuNavKey::PageUp => {
                            set_sub(cur.saturating_sub(sub_layout.page_step()), ui)
                        }
                        MenuNavKey::Left => {
                            ui.active_submenu = None;
                            ui.main_submenu_scroll_y = 0.0;
                            ui.hovered_action = None;
                            if let Some(pr) = parent_row {
                                if let Some(p_idx) = main_focusable.iter().position(|&r| r == pr) {
                                    ui.main_menu_focus = Some(MainMenuFocus::Main {
                                        index: p_idx,
                                        zoom_slot: 0,
                                    });
                                    ui.main_menu_scroll_y = main_layout.ensure_row_visible(
                                        &rows,
                                        pr,
                                        ui.main_menu_scroll_y,
                                    );
                                }
                            }
                            MenuKeyOutcome::Updated
                        }
                        MenuNavKey::Right => MenuKeyOutcome::Updated,
                        MenuNavKey::Activate => {
                            let row_idx = sub_focusable[cur];
                            ui.main_submenu_scroll_y = sub_layout.ensure_row_visible(
                                &sub_rows,
                                row_idx,
                                ui.main_submenu_scroll_y,
                            );
                            match &sub_rows[row_idx] {
                                Row::Item { action, .. } | Row::Toggle { action, .. } => {
                                    MenuKeyOutcome::Trigger(action.clone())
                                }
                                _ => MenuKeyOutcome::Ignored,
                            }
                        }
                        MenuNavKey::Escape => unreachable!(),
                    };
                }
            }
        }
        // Sous-menu devenu indisponible : retour propre à l'entrée parente.
        ui.active_submenu = None;
        ui.main_submenu_scroll_y = 0.0;
        let fallback = find_submenu_row_index(&rows, submenu)
            .and_then(|pr| main_focusable.iter().position(|&r| r == pr))
            .unwrap_or(0);
        ui.main_menu_focus = Some(MainMenuFocus::Main {
            index: fallback,
            zoom_slot: 0,
        });
    }

    let main_count = main_focusable.len();
    let set_main = |next: usize, zoom_slot: u8, ui: &mut UiState| {
        ui.active_submenu = None;
        ui.main_submenu_scroll_y = 0.0;
        ui.hovered_action = None;
        ui.main_menu_focus = Some(MainMenuFocus::Main {
            index: next,
            zoom_slot: zoom_slot.min(3),
        });
        ui.main_menu_scroll_y =
            main_layout.ensure_row_visible(&rows, main_focusable[next], ui.main_menu_scroll_y);
        MenuKeyOutcome::Updated
    };

    // Aucun focus clavier encore établi : reprise fluide depuis le survol souris ou début/fin.
    let Some(MainMenuFocus::Main { index, zoom_slot }) = ui.main_menu_focus else {
        if let Some(sub) = ui.active_submenu {
            let hovering_parent = ui.hovered_action == Some(UiAction::HoverMainSubmenu(sub));
            if !hovering_parent {
                let sub_rows =
                    submenu_rows_for(ctx.browser, ui, ctx.bookmark_folders, ctx.platform, sub);
                let sub_focusable = focusable_row_indices(&sub_rows);
                let sub_hovered =
                    find_hovered_focus_index(&sub_rows, &sub_focusable, ui.hovered_action.as_ref())
                        .map(|(idx, _)| idx);
                match key {
                    MenuNavKey::Right | MenuNavKey::Home => {
                        if open_submenu_if_visible(sub, ui) {
                            return MenuKeyOutcome::Updated;
                        }
                    }
                    MenuNavKey::Down | MenuNavKey::Tab => {
                        if open_submenu_if_visible(sub, ui) {
                            if let Some(hovered_idx) = sub_hovered {
                                ui.main_menu_focus = Some(MainMenuFocus::Submenu {
                                    submenu: sub,
                                    index: hovered_idx,
                                });
                                return handle_main_menu_key(ctx, ui, MenuNavKey::Down);
                            }
                            return MenuKeyOutcome::Updated;
                        }
                    }
                    MenuNavKey::Up | MenuNavKey::BackTab => {
                        if open_submenu_if_visible(sub, ui) {
                            if let Some(hovered_idx) = sub_hovered {
                                ui.main_menu_focus = Some(MainMenuFocus::Submenu {
                                    submenu: sub,
                                    index: hovered_idx,
                                });
                                return handle_main_menu_key(ctx, ui, MenuNavKey::Up);
                            }
                            return handle_main_menu_key(ctx, ui, MenuNavKey::End);
                        }
                    }
                    MenuNavKey::End => {
                        if open_submenu_if_visible(sub, ui) {
                            return handle_main_menu_key(ctx, ui, MenuNavKey::End);
                        }
                    }
                    MenuNavKey::Left => {
                        ui.active_submenu = None;
                        ui.main_submenu_scroll_y = 0.0;
                        if let Some(pr) = find_submenu_row_index(&rows, sub) {
                            if let Some(p_idx) = main_focusable.iter().position(|&r| r == pr) {
                                return set_main(p_idx, 0, ui);
                            }
                        }
                        return MenuKeyOutcome::Updated;
                    }
                    _ => {}
                }
            } else if matches!(key, MenuNavKey::Right | MenuNavKey::Activate) {
                if open_submenu_if_visible(sub, ui) {
                    return MenuKeyOutcome::Updated;
                }
                return MenuKeyOutcome::Ignored;
            } else if key == MenuNavKey::Left {
                ui.active_submenu = None;
                ui.main_submenu_scroll_y = 0.0;
                if let Some(pr) = find_submenu_row_index(&rows, sub) {
                    if let Some(p_idx) = main_focusable.iter().position(|&r| r == pr) {
                        return set_main(p_idx, 0, ui);
                    }
                }
                return MenuKeyOutcome::Updated;
            }
        }
        let hovered = find_hovered_focus_index(&rows, &main_focusable, ui.hovered_action.as_ref());
        return match key {
            MenuNavKey::Down | MenuNavKey::Tab => {
                let next = hovered.map_or(0, |(idx, _)| (idx + 1) % main_count);
                set_main(next, 0, ui)
            }
            MenuNavKey::Up | MenuNavKey::BackTab => {
                let prev = hovered.map_or(main_count - 1, |(idx, _)| {
                    (idx + main_count - 1) % main_count
                });
                let slot = if matches!(rows[main_focusable[prev]], Row::Zoom(_))
                    && key == MenuNavKey::BackTab
                {
                    3
                } else {
                    0
                };
                set_main(prev, slot, ui)
            }
            MenuNavKey::Home | MenuNavKey::PageUp => set_main(0, 0, ui),
            MenuNavKey::End => set_main(main_count - 1, 0, ui),
            MenuNavKey::PageDown => {
                let next = main_layout.page_step().min(main_count - 1);
                set_main(next, 0, ui)
            }
            MenuNavKey::Right => {
                if let Some((idx, slot)) = hovered {
                    match &rows[main_focusable[idx]] {
                        Row::Item {
                            action: UiAction::HoverMainSubmenu(sub),
                            ..
                        } => {
                            open_submenu_if_visible(*sub, ui);
                            return MenuKeyOutcome::Updated;
                        }
                        Row::Zoom(_) => return set_main(idx, (slot + 1).min(3), ui),
                        _ => {}
                    }
                }
                MenuKeyOutcome::Ignored
            }
            MenuNavKey::Left => {
                if let Some((idx, slot)) = hovered {
                    if matches!(rows[main_focusable[idx]], Row::Zoom(_)) {
                        return set_main(idx, slot.saturating_sub(1), ui);
                    }
                }
                MenuKeyOutcome::Ignored
            }
            MenuNavKey::Activate | MenuNavKey::Escape => MenuKeyOutcome::Ignored,
        };
    };

    let cur = index.min(main_count - 1);
    let cur_row_idx = main_focusable[cur];
    let cur_row = &rows[cur_row_idx];
    let cur_slot = zoom_slot.min(3);

    match key {
        MenuNavKey::Down => set_main((cur + 1) % main_count, 0, ui),
        MenuNavKey::Up => set_main((cur + main_count - 1) % main_count, 0, ui),
        MenuNavKey::Home => set_main(0, 0, ui),
        MenuNavKey::End => set_main(main_count - 1, 0, ui),
        MenuNavKey::PageDown => {
            set_main((cur + main_layout.page_step()).min(main_count - 1), 0, ui)
        }
        MenuNavKey::PageUp => set_main(cur.saturating_sub(main_layout.page_step()), 0, ui),
        MenuNavKey::Tab => {
            if matches!(cur_row, Row::Zoom(_)) && cur_slot < 3 {
                set_main(cur, cur_slot + 1, ui)
            } else {
                set_main((cur + 1) % main_count, 0, ui)
            }
        }
        MenuNavKey::BackTab => {
            if matches!(cur_row, Row::Zoom(_)) && cur_slot > 0 {
                set_main(cur, cur_slot - 1, ui)
            } else {
                let prev = (cur + main_count - 1) % main_count;
                let slot = if matches!(rows[main_focusable[prev]], Row::Zoom(_)) {
                    3
                } else {
                    0
                };
                set_main(prev, slot, ui)
            }
        }
        MenuNavKey::Right => match cur_row {
            Row::Item {
                action: UiAction::HoverMainSubmenu(sub),
                ..
            } => {
                open_submenu_if_visible(*sub, ui);
                MenuKeyOutcome::Updated
            }
            Row::Zoom(_) => set_main(cur, (cur_slot + 1).min(3), ui),
            _ => MenuKeyOutcome::Updated,
        },
        MenuNavKey::Left => {
            if matches!(cur_row, Row::Zoom(_)) {
                set_main(cur, cur_slot.saturating_sub(1), ui)
            } else if ui.active_submenu.is_some() {
                ui.active_submenu = None;
                ui.main_submenu_scroll_y = 0.0;
                MenuKeyOutcome::Updated
            } else {
                MenuKeyOutcome::Updated
            }
        }
        MenuNavKey::Activate => {
            ui.main_menu_scroll_y =
                main_layout.ensure_row_visible(&rows, cur_row_idx, ui.main_menu_scroll_y);
            match cur_row {
                Row::Item {
                    action: UiAction::HoverMainSubmenu(sub),
                    ..
                } => {
                    open_submenu_if_visible(*sub, ui);
                    MenuKeyOutcome::Updated
                }
                Row::Item { action, .. } | Row::Toggle { action, .. } => {
                    if row_is_readable(&main_layout, cur_row, None) {
                        MenuKeyOutcome::Trigger(action.clone())
                    } else {
                        MenuKeyOutcome::Ignored
                    }
                }
                Row::Zoom(_) => {
                    if row_is_readable(&main_layout, cur_row, Some(cur_slot)) {
                        MenuKeyOutcome::Trigger(zoom_slot_action(cur_slot))
                    } else {
                        MenuKeyOutcome::Ignored
                    }
                }
                Row::Heading(_) | Row::Separator => MenuKeyOutcome::Ignored,
            }
        }
        MenuNavKey::Escape => unreachable!(),
    }
}

pub(crate) fn draw_menu(
    p: &mut Painter,
    input: &RenderInput<'_>,
    dots: Rect,
    vertical: bool,
    viewport: Rect,
    panels: &mut Vec<(Rect, f32)>,
    scroll_panels: &mut Vec<MainMenuScrollPanel>,
) -> (Rect, Rect) {
    let (w, h) = (viewport.width, viewport.height);
    let rows = main_rows(input);
    let panel = main_panel_rect(&rows, dots, vertical, viewport);
    let main_layout = MenuLayout::compute(panel, &rows);
    let submenu = match input.ui.hovered_action {
        Some(UiAction::HoverMainSubmenu(submenu)) => Some(submenu),
        _ => input.ui.active_submenu,
    };
    let active_submenu_row = submenu.and_then(|sub| find_submenu_row_index(&rows, sub));

    let main_focusable: Vec<usize> = focusable_row_indices(&rows)
        .into_iter()
        .filter(|&row_idx| row_is_readable(&main_layout, &rows[row_idx], None))
        .collect();
    let main_focus = match input.ui.main_menu_focus {
        Some(MainMenuFocus::Main { index, zoom_slot }) if !main_focusable.is_empty() => {
            let row_idx = main_focusable[index.min(main_focusable.len() - 1)];
            if matches!(rows[row_idx], Row::Zoom(_)) {
                RowFocus::Zoom(row_idx, zoom_slot.min(3))
            } else {
                RowFocus::Row(row_idx)
            }
        }
        _ => RowFocus::None,
    };

    let mut main_scroll = input
        .ui
        .main_menu_scroll_y
        .clamp(0.0, main_layout.scroll_limit);
    match main_focus {
        RowFocus::Row(row_idx) | RowFocus::Zoom(row_idx, _) => {
            main_scroll = main_layout.ensure_row_visible(&rows, row_idx, main_scroll);
        }
        RowFocus::None => {
            if let Some(row_idx) = active_submenu_row {
                main_scroll = main_layout.ensure_row_visible(&rows, row_idx, main_scroll);
            }
        }
    }

    panels.push((panel, 12.0));
    scroll_panels.push(MainMenuScrollPanel {
        submenu: None,
        rect: panel,
        scroll_limit: main_layout.scroll_limit,
    });
    let active_anchor = draw_rows(
        p,
        input,
        main_layout,
        &rows,
        main_scroll,
        active_submenu_row,
        main_focus,
        UiAction::NoOp,
    );

    let gap = if input.overlay_opaque {
        0.0
    } else {
        SUBMENU_GAP
    };
    let mut drawn = panel;
    let mut bounds = panel;
    if !input.overlay_opaque {
        let row_h = ROW_H * main_layout.scale;
        let top_anchor = r(panel.x, main_layout.view.y, panel.width, row_h);
        let bottom_anchor = r(
            panel.x,
            (main_layout.view.y + main_layout.view.height - row_h).max(main_layout.view.y),
            panel.width,
            row_h,
        );
        for (row_idx, row) in rows.iter().enumerate() {
            let Row::Item {
                action: UiAction::HoverMainSubmenu(sub),
                ..
            } = row
            else {
                continue;
            };
            let sub_rows = submenu_rows(input, *sub);
            let sub_h = rows_height(&sub_rows);
            if main_layout.scroll_limit > 0.0 {
                for anchor in [top_anchor, bottom_anchor] {
                    if let Some(side) = side_panel(sub_h, panel, anchor, vertical, w, h, gap) {
                        bounds = union(bounds, side);
                    }
                }
            } else if let Some((top, height)) = main_layout.row_span(&rows, row_idx) {
                let anchor = main_layout.row_rect(top, height, 0.0);
                if let Some(side) = side_panel(sub_h, panel, anchor, vertical, w, h, gap) {
                    bounds = union(bounds, side);
                }
            }
        }
    }
    if let (Some(sub), Some(anchor)) = (submenu, active_anchor) {
        let sub_rows = submenu_rows(input, sub);
        if let Some(side) = side_panel(rows_height(&sub_rows), panel, anchor, vertical, w, h, gap) {
            let sub_layout = MenuLayout::compute(side, &sub_rows);
            let sub_focusable: Vec<usize> = focusable_row_indices(&sub_rows)
                .into_iter()
                .filter(|&row_idx| row_is_readable(&sub_layout, &sub_rows[row_idx], None))
                .collect();
            let sub_focus = match input.ui.main_menu_focus {
                Some(MainMenuFocus::Submenu {
                    submenu: fsub,
                    index,
                }) if fsub == sub && !sub_focusable.is_empty() => {
                    RowFocus::Row(sub_focusable[index.min(sub_focusable.len() - 1)])
                }
                _ => RowFocus::None,
            };
            let mut sub_scroll = input
                .ui
                .main_submenu_scroll_y
                .clamp(0.0, sub_layout.scroll_limit);
            if let RowFocus::Row(row_idx) = sub_focus {
                sub_scroll = sub_layout.ensure_row_visible(&sub_rows, row_idx, sub_scroll);
            }
            if !input.overlay_opaque {
                submenu_bridge(p, panel, anchor, side);
            }
            draw_rows(
                p,
                input,
                sub_layout,
                &sub_rows,
                sub_scroll,
                None,
                sub_focus,
                UiAction::KeepSubmenuOpen,
            );
            panels.push((side, 12.0));
            scroll_panels.push(MainMenuScrollPanel {
                submenu: Some(sub),
                rect: side,
                scroll_limit: sub_layout.scroll_limit,
            });
            drawn = union(panel, side);
            bounds = union(bounds, side);
        }
    }
    (drawn, bounds)
}

fn folder_rows<'a>(input: &RenderInput<'a>, folder_id: i64) -> Vec<Row<'a>> {
    let mut rows = Vec::new();
    rows.extend(
        input
            .data
            .bookmark_folders
            .iter()
            .filter(|folder| folder.parent_id == Some(folder_id) && folder.id != folder_id)
            .map(|folder| {
                folder_item(
                    &folder.name,
                    "›",
                    UiAction::HoverBookmarkSubfolder(folder.id),
                )
            }),
    );
    let mut count = 0;
    for bookmark in bookmarks_in(folder_id, input.data.bookmarks) {
        count += 1;
        rows.push(Row::Item {
            icon: Icon::Bookmark(extract_monogram(&bookmark.url, &bookmark.title)),
            label: bookmark_label(bookmark).into(),
            end: "",
            action: bookmark_action(bookmark),
        });
    }
    if count > 0 {
        rows.push(Row::Separator);
        rows.push(item(
            "",
            match count {
                1 => "Ouvrir le favori".into(),
                n => format!("Ouvrir les {n} favoris"),
            },
            "",
            UiAction::OpenFolderInTabs(folder_id),
        ));
        rows.push(item(
            "",
            "Ouvrir dans une nouvelle fenêtre",
            "",
            UiAction::OpenFolderInNewWindow(folder_id),
        ));
    } else if rows.is_empty() {
        rows.push(Row::Heading("Dossier vide".into()));
    }
    rows
}

/// Chemin d'un sous-dossier vers la racine ouverte. Les données importées peuvent être incomplètes.
fn subfolder_path(input: &RenderInput<'_>, root: i64, mut id: i64) -> Vec<i64> {
    let mut path = Vec::new();
    while id != root && !path.contains(&id) {
        path.push(id);
        let Some(parent) = input
            .data
            .bookmark_folders
            .iter()
            .find(|f| f.id == id)
            .and_then(|f| f.parent_id)
        else {
            break;
        };
        id = parent;
    }
    if id != root {
        path.clear();
    }
    path
}

fn folder_row_height(row: &Row<'_>) -> f32 {
    if matches!(row, Row::Separator) {
        SEP_H
    } else {
        FOLDER_ROW_H
    }
}

fn folder_rows_height(rows: &[Row<'_>]) -> f32 {
    2.0 * FOLDER_PAD_Y
        + rows.iter().map(folder_row_height).sum::<f32>()
        + rows.len().saturating_sub(1) as f32 * FOLDER_ROW_GAP
}

fn draw_folder_rows(
    p: &mut Painter,
    input: &RenderInput<'_>,
    panel: &BookmarkDropdownPanel,
    rows: &[Row<'_>],
    active: Option<i64>,
    scroll_y: f32,
) -> Option<Rect> {
    let rect = panel.rect;
    surface(p, rect, UiAction::KeepSubmenuOpen);
    let inset_y = FOLDER_PAD_Y.min(rect.height / 4.0);
    let inset_x = FOLDER_PAD_X.min(rect.width / 8.0);
    let view = r(
        rect.x + inset_x,
        rect.y + inset_y,
        rect.width - 2.0 * inset_x,
        rect.height - 2.0 * inset_y,
    );
    let mut list = page_painter(p, input);
    let pal = p.pal;
    let mut y = view.y - scroll_y.clamp(0.0, panel.scroll_limit);
    let mut anchor = None;
    for row in rows {
        let height = folder_row_height(row);
        let rc = r(view.x, y, view.width, height);
        y += height + FOLDER_ROW_GAP;
        let visible = page_intersection(rc, view);
        if visible.height == 0.0 {
            continue;
        }
        match row {
            Row::Item {
                icon,
                label,
                end,
                action,
            } => {
                let selected =
                    active.is_some_and(|id| *action == UiAction::HoverBookmarkSubfolder(id));
                if selected {
                    anchor = Some(visible);
                }
                let remove = match action {
                    UiAction::OpenBookmark { id, .. } => Some(UiAction::DeleteBookmark(*id)),
                    _ => None,
                };
                let hovered =
                    p.is_hovered(action) || remove.as_ref().is_some_and(|a| p.is_hovered(a));
                if selected || hovered {
                    list.quad(
                        rc,
                        if selected {
                            pal.accent_soft
                        } else {
                            pal.overlay_selected
                        },
                        7.0,
                    );
                }
                list.hit(rc, action.clone());
                let icon_rect = r(rc.x + 6.0, rc.y + (height - 20.0) / 2.0, 20.0, 20.0);
                let label_x = match icon {
                    Icon::Bookmark(mono) if rc.width >= 70.0 => {
                        list.monogram(icon_rect, mono, TypeScale::CAPTION.size);
                        icon_rect.x + 30.0
                    }
                    Icon::Folder if rc.width >= 70.0 => {
                        folder_icon(&mut list, icon_rect, pal.text_secondary);
                        icon_rect.x + 30.0
                    }
                    _ => rc.x + 6.0,
                };
                let right = rc.x + rc.width;
                let end_w = if (remove.is_some() && rc.width >= 70.0) || !end.is_empty() {
                    28.0
                } else {
                    8.0
                };
                let label_w = right - end_w - label_x;
                list.label(
                    r(label_x, rc.y, label_w, height),
                    &truncate(label, (label_w / 7.0).max(0.0) as usize),
                    13.0,
                    pal.text_primary,
                );
                if let Some(action) = remove.filter(|_| hovered && rc.width >= 70.0) {
                    let button = r(right - 25.0, rc.y + (height - 22.0) / 2.0, 22.0, 22.0);
                    list.icon_button(button, "×", pal.text_secondary, action);
                } else if !end.is_empty() {
                    list.centered(
                        r(right - 24.0, rc.y, 20.0, height),
                        end,
                        13.0,
                        pal.text_secondary,
                        FontWeight::Medium,
                    );
                }
            }
            Row::Heading(label) => list.label(rc, label, 12.0, pal.text_secondary),
            Row::Separator => list.separator_h(rc.x, rc.y + height / 2.0, rc.width),
            Row::Zoom(_) | Row::Toggle { .. } => {}
        }
    }
    append_page_view(p, list, view);
    anchor
}

pub(crate) fn draw_bookmark_folder_dropdown(
    p: &mut Painter,
    input: &RenderInput<'_>,
    folder_id: i64,
    (x, y): (f32, f32),
    viewport: Rect,
    panels: &mut Vec<BookmarkDropdownPanel>,
) -> (Rect, Rect) {
    let (w, h) = (viewport.width, viewport.height);
    let rows = folder_rows(input, folder_id);
    let width = MAIN_W.min((w - 2.0 * margin(w)) * if w < 400.0 { 0.68 } else { 1.0 });
    let available = h - y - margin(h);
    let height = folder_rows_height(&rows).min(if available >= 58.0 { available } else { h });
    let panel = panel_at(x, y, width, height, w, h);
    let subfolder = match input.ui.hovered_action {
        Some(UiAction::HoverBookmarkSubfolder(id)) => Some(id),
        _ => input.ui.open_bookmark_subfolder,
    };
    let path = subfolder.map_or_else(Vec::new, |id| subfolder_path(input, folder_id, id));
    let mut children = path.into_iter().rev().peekable();
    let root = dropdown_panel(folder_id, panel, &rows);
    let mut anchor = draw_folder_rows(
        p,
        input,
        &root,
        &rows,
        children.peek().copied(),
        input.ui.bookmark_dropdown_scroll_y,
    );
    panels.push(root);
    let mut group = panel;
    let right = w - panel.x - panel.width >= panel.x;
    let gap = if input.overlay_opaque {
        0.0
    } else {
        SUBMENU_GAP
    };
    while let Some((id, row)) = children.next().zip(anchor) {
        let rows = folder_rows(input, id);
        let height = folder_rows_height(&rows);
        let Some(side) = folder_side_panel(height, group, row, right, viewport, gap) else {
            break;
        };
        if !input.overlay_opaque {
            submenu_bridge(p, group, row, side);
        }
        let scroll = input
            .ui
            .bookmark_subfolder_scroll_y
            .get(&id)
            .copied()
            .unwrap_or_default();
        let child = dropdown_panel(id, side, &rows);
        anchor = draw_folder_rows(p, input, &child, &rows, children.peek().copied(), scroll);
        panels.push(child);
        group = union(group, side);
    }
    let bounds = if input.overlay_opaque {
        group
    } else {
        bookmark_dropdown_bounds(input, folder_id, panel, right, viewport)
    };
    (group, bounds)
}

fn folder_side_panel(
    height: f32,
    group: Rect,
    row: Rect,
    right: bool,
    viewport: Rect,
    gap: f32,
) -> Option<Rect> {
    let (w, h) = (viewport.width, viewport.height);
    side_panel(height, group, row, right, w, h, gap)
        .or_else(|| side_panel(height, group, row, !right, w, h, gap))
}

fn bookmark_dropdown_bounds(
    input: &RenderInput<'_>,
    root: i64,
    panel: Rect,
    right: bool,
    viewport: Rect,
) -> Rect {
    // Chaque niveau utilise la même colonne, quel que soit le dossier survolé.
    // Réserver la hauteur disponible permet aussi aux dossiers défilants de changer d'ancre.
    let mut bounds = panel;
    let mut parents = HashSet::from([root]);
    while let Some(side) =
        folder_side_panel(viewport.height, bounds, panel, right, viewport, SUBMENU_GAP)
    {
        let children: HashSet<_> = input
            .data
            .bookmark_folders
            .iter()
            .filter(|folder| {
                folder.id != root
                    && folder
                        .parent_id
                        .is_some_and(|id| id != folder.id && parents.contains(&id))
            })
            .map(|folder| folder.id)
            .collect();
        if children.is_empty() {
            break;
        }
        bounds = union(bounds, side);
        parents = children;
    }
    bounds
}

fn dropdown_panel(folder_id: i64, rect: Rect, rows: &[Row<'_>]) -> BookmarkDropdownPanel {
    let scroll_limit = (folder_rows_height(rows) - rect.height).max(0.0);
    BookmarkDropdownPanel {
        folder_id,
        rect,
        scroll_limit,
    }
}

pub(crate) fn draw_bookmark_popover(
    p: &mut Painter,
    input: &RenderInput<'_>,
    state: &BookmarkPopoverState,
    star: Rect,
    viewport: Rect,
) -> Rect {
    const WIDTH: f32 = 344.0;
    const BASE_H: f32 = 254.0;
    const PICKER_ROW_H: f32 = 28.0;
    let mut folders = Vec::new();
    if state.folder_menu_open {
        folders.extend([BOOKMARKS_BAR_FOLDER_ID, OTHER_BOOKMARKS_FOLDER_ID]);
        folders.extend(
            input
                .data
                .bookmark_folders
                .iter()
                .filter(|f| !folders_root(f.id))
                .map(|f| f.id),
        );
    }
    let (w, h) = (viewport.width, viewport.height);
    let y = star.y + star.height + 6.0;
    let natural = BASE_H + folders.len() as f32 * PICKER_ROW_H;
    let available = h - margin(h) - y;
    let height = natural.min(if available >= 24.0 { available } else { h });
    let width = WIDTH.min(w - 2.0 * margin(w));
    let panel = panel_at(star.x + star.width - width + 10.0, y, width, height, w, h);
    let pal = p.pal;
    surface(p, panel, UiAction::NoOp);

    let scale = panel.height / natural;
    let pad = 18.0_f32.min(width * 0.1);
    let body = |y, height| {
        r(
            panel.x + pad,
            panel.y + y * scale,
            panel.width - 2.0 * pad,
            height * scale,
        )
    };
    let title = body(18.0, 26.0);
    let tick = 24.0_f32.min(title.height).min(title.width);
    let check = r(title.x, title.y + (title.height - tick) / 2.0, tick, tick);
    p.quad(check, pal.accent_soft, tick / 2.0);
    if tick >= 10.0 {
        p.centered(check, "✓", 13.0, pal.accent_text, FontWeight::SemiBold);
    }
    let heading = if state.is_new {
        "Favori ajouté"
    } else {
        "Modifier le favori"
    };
    let label = r(
        check.x + check.width + 8.0,
        title.y,
        title.width - check.width - 8.0,
        title.height,
    );
    if label.width >= 12.0 && label.height >= 8.0 {
        p.text_ex(
            label,
            heading,
            15.0_f32.min(title.height),
            pal.text_primary,
            FontWeight::Bold,
            TextAlign::Left,
        );
    }

    form_label(p, body(54.0, 20.0), "Nom");
    let name = body(77.0, 36.0);
    let field_focused = input
        .ui
        .focused_action
        .as_ref()
        .is_none_or(|a| *a == UiAction::FocusBookmarkPopoverTitle);
    p.push_quad(
        Quad::rounded(
            name.x,
            name.y,
            name.width,
            name.height,
            pal.surface,
            Radius::SM,
        )
        .with_border(pal.border_control, if field_focused { 2.0 } else { 1.0 }),
    );
    if field_focused {
        components::focus_ring(p, name, Radius::SM, input.ui.keyboard_focus_visible);
    }
    let text = r(name.x + 12.0, name.y, name.width - 24.0, name.height);
    if text.height >= 18.0 {
        let focus = FieldFocus::new(field_focused, input.ui);
        draw_field_text(p, text, &state.title, "Nom du favori", 13.0, focus);
    } else {
        field_label(p, text, &state.title);
    }
    p.hit(name, UiAction::FocusBookmarkPopoverTitle);

    form_label(p, body(124.0, 20.0), "Dossier");
    let selector = body(147.0, 36.0);
    let selector_fill = if p.is_pressed(&UiAction::TogglePopoverFolderMenu) {
        pal.state_pressed
    } else if p.is_hovered(&UiAction::TogglePopoverFolderMenu) {
        pal.state_hover
    } else {
        pal.surface
    };
    p.bordered(selector, selector_fill, Radius::SM, pal.border_control);
    field_label(
        p,
        r(
            selector.x + 12.0,
            selector.y,
            selector.width - 38.0,
            selector.height,
        ),
        folder_name(input, state.folder_id),
    );
    if selector.width > 40.0 && selector.height >= 14.0 {
        p.centered(
            r(
                selector.x + selector.width - 28.0,
                selector.y,
                20.0,
                selector.height,
            ),
            if state.folder_menu_open { "▴" } else { "▾" },
            12.0,
            pal.text_secondary,
            FontWeight::Medium,
        );
    }
    p.hit(selector, UiAction::TogglePopoverFolderMenu);
    for (i, id) in folders.into_iter().enumerate() {
        let row = body(185.0 + i as f32 * PICKER_ROW_H, PICKER_ROW_H);
        draw_item(
            p,
            row,
            &Icon::Folder,
            folder_name(input, id),
            if id == state.folder_id { "✓" } else { "" },
            &UiAction::SetPopoverBookmarkFolder(id),
            id == state.folder_id,
            false,
        );
    }

    let footer = body(natural - 53.0, 34.0);
    let mut x = footer.x;
    for (label, action, fraction) in [
        ("Supprimer", UiAction::RemovePopoverBookmark, 0.33),
        (
            "Plus d’options…",
            UiAction::OpenInternalPage(InternalPage::Bookmarks),
            0.40,
        ),
        ("Terminé", UiAction::CloseBookmarkPopover, 0.27),
    ] {
        let gap = 6.0_f32.min(footer.width * 0.03);
        let bw = (footer.width * fraction - gap).max(0.0);
        let button = r(
            x,
            footer.y + (footer.height - ControlH::COMPACT) * 0.5,
            bw,
            ControlH::COMPACT,
        );
        let variant = match action {
            UiAction::RemovePopoverBookmark => ButtonVariant::Danger,
            UiAction::CloseBookmarkPopover => ButtonVariant::Primary,
            _ => ButtonVariant::Secondary,
        };
        let state = ControlState::from_ui(input.ui, &action, false, false);
        let font = TypeScale::CAPTION.size.min(button.height);
        if font >= 8.0 && button.width > font {
            let pad = 8.0_f32.min(button.width * 0.25);
            let inner_w = (button.width - 2.0 * pad).max(4.0);
            let label = crate::pages::fit_label(label, inner_w, font);
            components::button(
                p,
                button,
                &label,
                variant,
                ButtonSize::Compact,
                state,
                Some(action),
            );
        } else {
            p.hit(button, action);
        }
        x += footer.width * fraction;
    }
    panel
}

pub(crate) fn draw_password_picker(
    p: &mut Painter,
    input: &RenderInput<'_>,
    bar: Rect,
    viewport: Rect,
) -> (Rect, f32) {
    const ACCOUNT_H: f32 = 44.0;
    let accounts = input.data.matching_passwords;
    let accounts_h = accounts.len() as f32 * ACCOUNT_H;
    let actions = [
        Row::Separator,
        item(
            "⚿",
            format!("Chercher dans {}", input.data.os_vault_name),
            "",
            UiAction::LookupOsKeychain,
        ),
        item(
            "⚙",
            "Gérer les mots de passe",
            "",
            UiAction::OpenInternalPage(InternalPage::Passwords),
        ),
    ];
    let actions_h = rows_height(&actions) - 2.0 * PAD;
    let y = bar.y + bar.height + 5.0;
    let available =
        (viewport.height - margin(viewport.height) - y).max(actions_h + 2.0 * PAD + 20.0);
    let panel = panel_at(
        bar.x + bar.width - 360.0,
        y,
        360.0,
        (accounts_h + actions_h + 2.0 * PAD).min(available),
        viewport.width,
        viewport.height,
    );
    surface(p, panel, UiAction::NoOp);
    let pal = p.pal;
    let content_h = (panel.height - 2.0 * PAD).max(0.0);
    let actions_h = actions_h.min(content_h * 0.75);
    let view = r(
        panel.x + PAD,
        panel.y + PAD,
        (panel.width - 2.0 * PAD).max(0.0),
        content_h - actions_h,
    );
    let limit = (accounts_h - view.height).max(0.0);
    let scroll = input.ui.password_picker_scroll_y.clamp(0.0, limit);
    let mut list = page_painter(p, input);
    let first = (scroll / ACCOUNT_H).floor() as usize;
    for (i, account) in accounts.iter().enumerate().skip(first) {
        let row = r(
            view.x,
            view.y + i as f32 * ACCOUNT_H - scroll,
            view.width,
            ACCOUNT_H,
        );
        if row.y >= view.y + view.height {
            break;
        }
        let action = UiAction::AutofillPassword(account.id);
        if p.is_hovered(&action) {
            list.quad(row, pal.overlay_selected, 7.0);
        }
        list.hit(row, action);
        let host = short_host(&account.origin);
        let domain = if host.is_empty() {
            &account.origin
        } else {
            &host
        };
        let text_w = (row.width - 20.0).max(0.0);
        list.label(
            r(row.x + 10.0, row.y + 3.0, text_w, 20.0),
            &truncate(&account.username, (text_w / 7.0) as usize),
            13.0,
            pal.text_primary,
        );
        list.label(
            r(row.x + 10.0, row.y + 22.0, text_w, 18.0),
            &truncate(domain, (text_w / 6.2) as usize),
            TypeScale::CAPTION.size,
            pal.text_secondary,
        );
    }
    append_page_view(p, list, view);

    let mut y = view.y + view.height;
    let scale = actions_h / (SEP_H + 2.0 * ROW_H);
    for action in &actions {
        let row = r(view.x, y, view.width, action.height() * scale);
        y += row.height;
        match action {
            Row::Separator => p.separator_h(row.x, row.y + row.height / 2.0, row.width),
            Row::Item {
                icon,
                label,
                end,
                action,
            } => draw_item(p, row, icon, label, end, action, false, false),
            _ => {}
        }
    }
    (panel, limit)
}

fn folders_root(id: i64) -> bool {
    matches!(id, BOOKMARKS_BAR_FOLDER_ID | OTHER_BOOKMARKS_FOLDER_ID)
}

fn form_label(p: &mut Painter, row: Rect, text: &str) {
    if row.height >= 8.0 && row.width >= 8.0 {
        p.label(
            row,
            text,
            TypeScale::CAPTION.size.min(row.height),
            p.pal.text_secondary,
        );
    }
}

fn field_label(p: &mut Painter, row: Rect, text: &str) {
    let size = 13.0_f32.min(row.height);
    if size >= 8.0 && row.width >= size {
        p.label(
            row,
            &truncate(text, (row.width / (size * 0.53)) as usize),
            size,
            p.pal.text_primary,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::contains;
    use crate::layout::{build_frame, FrameOutput, PageData, RenderInput};
    use crate::theme::ThemePalette;
    use imagine_core::{MemoryPressure, ResolvedTheme};
    use imagine_platform::MemorySnapshot;

    fn test_memory() -> MemorySnapshot {
        MemorySnapshot {
            app_bytes: 16 << 20,
            web_subprocesses_bytes: 0,
            total_bytes: 16 << 20,
            subprocess_count: 0,
            pressure: MemoryPressure::Normal,
            metric_name: "test",
        }
    }

    fn browser_for(layout: LayoutMode) -> BrowserState {
        let mut b = BrowserState::new_with_defaults(0);
        b.settings.layout = layout;
        b.settings.classic_tabs_autohide = false;
        b
    }

    fn make_folder(id: i64, name: &str, parent: i64) -> BookmarkFolder {
        BookmarkFolder {
            id,
            name: name.into(),
            parent_id: Some(parent),
            created_at_ms: 0,
        }
    }

    fn render_menu(
        browser: &BrowserState,
        ui: &UiState,
        folders: &[BookmarkFolder],
        width: f32,
        height: f32,
        overlay_opaque: bool,
        inline_overlay: bool,
    ) -> FrameOutput {
        build_frame(&RenderInput {
            browser,
            ui,
            theme: ResolvedTheme::Light,
            chrome_translucent_effective: false,
            platform: PlatformChrome::MacOs,
            memory: test_memory(),
            reader_doc: None,
            pane_reader_docs: &[],
            pane_reader_scrolls: &[],
            width,
            height,
            resize_inset: 0.0,
            inline_overlay,
            overlay_opaque,
            floating_separate_layer: false,
            native_glass_active: false,
            data: PageData {
                bookmark_folders: folders,
                ..PageData::default()
            },
        })
    }

    fn menu_ctx<'a>(
        browser: &'a BrowserState,
        folders: &'a [BookmarkFolder],
        width: f32,
        height: f32,
        overlay_opaque: bool,
        frame: Option<&FrameOutput>,
    ) -> MainMenuContext<'a> {
        MainMenuContext {
            browser,
            bookmark_folders: folders,
            platform: PlatformChrome::MacOs,
            width,
            height,
            overlay_opaque,
            main_panel: frame.and_then(|f| f.main_menu_rect),
        }
    }

    fn focus_ring_quads(frame: &FrameOutput, inline_overlay: bool) -> Vec<Quad> {
        let pal = ThemePalette::for_theme(ResolvedTheme::Light);
        let quads = if inline_overlay {
            &frame.main_list.overlay_quads
        } else {
            &frame.overlay_list.as_ref().unwrap().quads
        };
        quads
            .iter()
            .filter(|q| {
                q.fill == pal.accent_soft
                    && q.border_color == pal.accent
                    && (q.border_width - 1.5).abs() < 0.01
            })
            .copied()
            .collect()
    }

    fn overlay_hit_for(frame: &FrameOutput, action: &UiAction) -> Option<Rect> {
        frame
            .overlay_hit_boxes
            .iter()
            .find(|h| &h.action == action)
            .map(|h| h.rect)
    }

    #[test]
    fn menu_keyboard_navigates_activates_and_skips_separators_and_headings() {
        let b = browser_for(LayoutMode::Horizontal);
        let mut ui = UiState {
            menu_open: true,
            update_status: UpdateStatus::Downloading {
                version: "2.0.0".into(),
                progress_pct: Some(50),
            },
            ..UiState::default()
        };
        let ctx = menu_ctx(&b, &[], 1280.0, 800.0, false, None);

        // Tant qu'aucun élément n'a le focus clavier, Entrée n'exécute rien.
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Ignored
        );

        // ↓ saute l'en-tête « Téléchargement » et cible directement « Nouvel onglet ».
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down),
            MenuKeyOutcome::Updated
        );
        assert_eq!(
            ui.main_menu_focus,
            Some(MainMenuFocus::Main {
                index: 0,
                zoom_slot: 0
            })
        );
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::NewTab)
        );

        // Un seul anneau de focus visible correspond à l'entrée sélectionnée.
        let f = render_menu(&b, &ui, &[], 1280.0, 800.0, false, false);
        let rings = focus_ring_quads(&f, false);
        assert_eq!(rings.len(), 1);
        let new_tab = overlay_hit_for(&f, &UiAction::NewTab).unwrap();
        assert!(
            (rings[0].y - new_tab.y).abs() < 0.5 && (rings[0].height - new_tab.height).abs() < 0.5
        );

        // ↑ depuis l'index 0 boucle sur la dernière commande (« Quitter »).
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Up),
            MenuKeyOutcome::Updated
        );
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::QuitApp)
        );

        // Home revient au premier élément activable.
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Home),
            MenuKeyOutcome::Updated
        );
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::NewTab)
        );
    }

    #[test]
    fn menu_keyboard_reaches_every_submenu_returns_on_escape_and_distinguishes_password_rows() {
        let mut b = browser_for(LayoutMode::Horizontal);
        b.closed_tabs = vec![("https://example.org".into(), "Exemple".into())];
        let folders = [make_folder(10, "Travail", BOOKMARKS_BAR_FOLDER_ID)];

        for layout in [
            LayoutMode::Horizontal,
            LayoutMode::Compact,
            LayoutMode::Vertical,
        ] {
            b.settings.layout = layout;
            for (overlay_opaque, inline_overlay) in [(false, false), (true, false), (false, true)] {
                let mut ui = UiState {
                    menu_open: true,
                    ..UiState::default()
                };
                let ctx = menu_ctx(&b, &folders, 1280.0, 800.0, overlay_opaque, None);
                // Avance jusqu'à Favoris (index 3 : NewTab, NewWindow, NewPrivateWindow, Favoris).
                for _ in 0..4 {
                    assert_eq!(
                        handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down),
                        MenuKeyOutcome::Updated
                    );
                }
                // Flèche droite ouvre le sous-menu Favoris et place le focus sur sa 1re entrée.
                assert_eq!(
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Right),
                    MenuKeyOutcome::Updated
                );
                assert_eq!(ui.active_submenu, Some(MainSubmenu::Bookmarks));
                assert_eq!(
                    ui.main_menu_focus,
                    Some(MainMenuFocus::Submenu {
                        submenu: MainSubmenu::Bookmarks,
                        index: 0
                    })
                );
                let f = render_menu(
                    &b,
                    &ui,
                    &folders,
                    1280.0,
                    800.0,
                    overlay_opaque,
                    inline_overlay,
                );
                assert_eq!(
                    focus_ring_quads(&f, inline_overlay).len(),
                    1,
                    "{layout:?} opaque={overlay_opaque} inline={inline_overlay}"
                );
                assert_eq!(
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
                    MenuKeyOutcome::Trigger(UiAction::OpenBookmarkPopover)
                );

                // 1er Échap : ferme le sous-menu et rend le focus à « Favoris » dans le menu principal.
                assert_eq!(
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Escape),
                    MenuKeyOutcome::Updated
                );
                assert_eq!(ui.active_submenu, None);
                assert_eq!(
                    ui.main_menu_focus,
                    Some(MainMenuFocus::Main {
                        index: 3,
                        zoom_slot: 0
                    })
                );

                // ↓ sur Historique puis Entrée ouvre le sous-menu Historique ; ↓ saute le titre de section.
                assert_eq!(
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down),
                    MenuKeyOutcome::Updated
                );
                assert_eq!(
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
                    MenuKeyOutcome::Updated
                );
                assert_eq!(ui.active_submenu, Some(MainSubmenu::History));
                assert_eq!(
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down),
                    MenuKeyOutcome::Updated
                );
                assert_eq!(
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
                    MenuKeyOutcome::Trigger(UiAction::ReopenClosedTabAt(0))
                );
                // Flèche gauche referme Historique et revient au parent.
                assert_eq!(
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Left),
                    MenuKeyOutcome::Updated
                );
                assert_eq!(ui.active_submenu, None);

                // 2e Échap au niveau racine : ferme le menu principal.
                assert_eq!(
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Escape),
                    MenuKeyOutcome::CloseMenu
                );
            }
        }

        // Sous-menu Mots de passe : les 3 lignes partagent UiAction mais seul l'index focalisé porte l'anneau.
        let mut ui = UiState {
            menu_open: true,
            active_submenu: Some(MainSubmenu::Passwords),
            main_menu_focus: Some(MainMenuFocus::Submenu {
                submenu: MainSubmenu::Passwords,
                index: 1,
            }),
            ..UiState::default()
        };
        let f = render_menu(&b, &ui, &[], 1280.0, 800.0, false, false);
        assert_eq!(focus_ring_quads(&f, false).len(), 1);
        let ctx = menu_ctx(&b, &[], 1280.0, 800.0, false, Some(&f));
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down),
            MenuKeyOutcome::Updated
        );
        assert_eq!(
            ui.main_menu_focus,
            Some(MainMenuFocus::Submenu {
                submenu: MainSubmenu::Passwords,
                index: 2
            })
        );
    }

    #[test]
    fn menu_keyboard_traverses_all_four_zoom_controls_with_visible_focus() {
        let b = browser_for(LayoutMode::Horizontal);
        let mut ui = UiState {
            menu_open: true,
            ..UiState::default()
        };
        let ctx = menu_ctx(&b, &[], 1280.0, 800.0, false, None);
        // Descend jusqu'à la ligne Zoom (index 8 : 3 + Favoris + Hist + DL + Ext + Pwd + Zoom).
        for _ in 0..9 {
            assert_eq!(
                handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down),
                MenuKeyOutcome::Updated
            );
        }
        let expected = [
            UiAction::ZoomOut,
            UiAction::ResetZoom,
            UiAction::ZoomIn,
            UiAction::ToggleWindowFullscreen,
        ];
        for (slot, action) in expected.iter().enumerate() {
            if slot > 0 {
                assert_eq!(
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Right),
                    MenuKeyOutcome::Updated
                );
            }
            let f = render_menu(&b, &ui, &[], 1280.0, 800.0, false, false);
            let rings = focus_ring_quads(&f, false);
            assert_eq!(rings.len(), 1, "slot {slot}");
            let hit = overlay_hit_for(&f, action).unwrap();
            assert!(
                (rings[0].x - hit.x).abs() < 0.5 && (rings[0].width - hit.width).abs() < 0.5,
                "anneau aligné sur le bouton {action:?}"
            );
            assert_eq!(
                handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
                MenuKeyOutcome::Trigger(action.clone())
            );
        }
        // ← revient sur ZoomIn sans fermer le menu.
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Left),
            MenuKeyOutcome::Updated
        );
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::ZoomIn)
        );
    }

    #[test]
    fn short_window_menu_stays_readable_scrolls_into_view_and_emits_no_invisible_commands() {
        let b = browser_for(LayoutMode::Horizontal);
        let folders: Vec<_> = (10..55)
            .map(|id| make_folder(id, &format!("Dossier {id}"), BOOKMARKS_BAR_FOLDER_ID))
            .collect();
        let mut ui = UiState {
            menu_open: true,
            ..UiState::default()
        };

        // Fenêtre basse (680×240) : le menu défile sans écraser ses lignes.
        let initial = render_menu(&b, &ui, &folders, 680.0, 240.0, false, false);
        assert!(initial.main_menu_panels[0].scroll_limit > 0.0);
        let list = initial.overlay_list.as_ref().unwrap();
        assert!(
            list.texts.iter().all(|t| t.size >= TypeScale::CAPTION.size),
            "tous les libellés visibles restent lisibles"
        );
        // Chaque hitbox interactive (hors fond NoOp / pont KeepSubmenuOpen) possède un texte visible.
        for hit in &initial.overlay_hit_boxes {
            if matches!(hit.action, UiAction::NoOp | UiAction::KeepSubmenuOpen) {
                continue;
            }
            assert!(
                list.texts.iter().any(|t| {
                    let inter = page_intersection(hit.rect, r(t.x, t.y, t.max_width, t.max_height));
                    inter.width > 0.0 && inter.height > 0.0
                }),
                "commande invisible activable détectée : {:?}",
                hit.action
            );
        }
        // Quitter est hors écran au départ : absent des hitboxes.
        assert!(overlay_hit_for(&initial, &UiAction::QuitApp).is_none());

        // Fin au clavier fait défiler jusqu'à « Quitter », le rend visible et focalisé.
        let ctx = menu_ctx(&b, &folders, 680.0, 240.0, false, Some(&initial));
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::End),
            MenuKeyOutcome::Updated
        );
        assert!(ui.main_menu_scroll_y > 0.0);
        let at_bottom = render_menu(&b, &ui, &folders, 680.0, 240.0, false, false);
        let quit_rect = overlay_hit_for(&at_bottom, &UiAction::QuitApp).unwrap();
        let rings = focus_ring_quads(&at_bottom, false);
        assert_eq!(rings.len(), 1);
        assert!(contains(&quit_rect, rings[0].x + 2.0, rings[0].y + 2.0));
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::QuitApp)
        );

        // Sous-menu Favoris très long (45 dossiers) en fenêtre basse : défile et atteint le dernier dossier.
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Home),
            MenuKeyOutcome::Updated
        );
        for _ in 0..3 {
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down);
        }
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Right),
            MenuKeyOutcome::Updated
        );
        assert_eq!(ui.active_submenu, Some(MainSubmenu::Bookmarks));
        let sub_top = render_menu(&b, &ui, &folders, 680.0, 240.0, false, false);
        assert_eq!(sub_top.main_menu_panels.len(), 2);
        assert!(sub_top.main_menu_panels[1].scroll_limit > 0.0);
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::End),
            MenuKeyOutcome::Updated
        );
        assert!(ui.main_submenu_scroll_y > 0.0);
        let sub_bottom = render_menu(&b, &ui, &folders, 680.0, 240.0, false, false);
        assert!(overlay_hit_for(
            &sub_bottom,
            &UiAction::OpenBookmarkFolderInManager(OTHER_BOOKMARKS_FOLDER_ID)
        )
        .is_some());
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::OpenBookmarkFolderInManager(
                OTHER_BOOKMARKS_FOLDER_ID
            ))
        );
    }

    #[test]
    fn degenerate_viewport_exposes_no_invisible_activable_commands_and_escape_still_closes() {
        let b = browser_for(LayoutMode::Horizontal);
        let mut ui = UiState {
            menu_open: true,
            ..UiState::default()
        };
        for (w, h) in [(1.0, 1.0), (120.0, 12.0), (16.0, 200.0)] {
            let f = render_menu(&b, &ui, &[], w, h, false, false);
            assert!(
                f.overlay_hit_boxes
                    .iter()
                    .all(|hit| matches!(hit.action, UiAction::NoOp | UiAction::KeepSubmenuOpen)),
                "aucune commande invisible activable en {w}×{h}"
            );
            let ctx = menu_ctx(&b, &[], w, h, false, Some(&f));
            assert_eq!(
                handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down),
                MenuKeyOutcome::Ignored
            );
            assert_eq!(
                handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
                MenuKeyOutcome::Ignored
            );
            assert_eq!(
                handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Escape),
                MenuKeyOutcome::CloseMenu
            );
        }

        // Fenêtre étroite (150×400) : impossible d'entrer dans un sous-menu qui ne rentre pas à l'écran.
        let mut ui = UiState {
            menu_open: true,
            ..UiState::default()
        };
        let f = render_menu(&b, &ui, &[], 150.0, 400.0, false, false);
        let ctx = menu_ctx(&b, &[], 150.0, 400.0, false, Some(&f));
        for _ in 0..4 {
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down);
        }
        handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Right);
        assert_eq!(ui.active_submenu, None);
    }

    #[test]
    fn menu_keyboard_never_intercepts_when_closed_or_during_editing_and_overlays() {
        let b = browser_for(LayoutMode::Horizontal);
        let ctx = menu_ctx(&b, &[], 1280.0, 800.0, false, None);

        let mut closed = UiState::default();
        assert!(!main_menu_keyboard_active(&closed));
        assert_eq!(
            handle_main_menu_key(&ctx, &mut closed, MenuNavKey::Down),
            MenuKeyOutcome::Ignored
        );

        let mut omnibox = UiState {
            menu_open: true,
            omnibox_open: true,
            ..UiState::default()
        };
        assert!(!main_menu_keyboard_active(&omnibox));
        assert_eq!(
            handle_main_menu_key(&ctx, &mut omnibox, MenuNavKey::Down),
            MenuKeyOutcome::Ignored
        );

        let mut find = UiState {
            menu_open: true,
            find_open: true,
            ..UiState::default()
        };
        assert!(!main_menu_keyboard_active(&find));
        assert_eq!(
            handle_main_menu_key(&ctx, &mut find, MenuNavKey::Activate),
            MenuKeyOutcome::Ignored
        );

        let mut ctx_menu = UiState {
            menu_open: true,
            context_menu: Some(crate::ContextMenuState {
                x: 10.0,
                y: 10.0,
                items: Vec::new(),
            }),
            ..UiState::default()
        };
        assert!(!main_menu_keyboard_active(&ctx_menu));
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ctx_menu, MenuNavKey::Escape),
            MenuKeyOutcome::Ignored
        );
    }

    #[test]
    fn menu_keyboard_covers_layout_toggles_updates_tab_zoom_handoff_and_opaque_short_window() {
        // Tab / Shift+Tab traversent les 4 contrôles Zoom dans les deux sens.
        let b = browser_for(LayoutMode::Horizontal);
        let mut ui = UiState {
            menu_open: true,
            ..UiState::default()
        };
        let ctx = menu_ctx(&b, &[], 1280.0, 800.0, false, None);
        for _ in 0..9 {
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down);
        }
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::ZoomOut)
        );
        handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Tab);
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::ResetZoom)
        );
        handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Tab);
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::ZoomIn)
        );
        handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Tab);
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::ToggleWindowFullscreen)
        );
        // Tab suivant passe à « Imprimer… », Shift+Tab revient sur le 4e contrôle Zoom (⛶).
        handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Tab);
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::PrintPage)
        );
        handle_main_menu_key(&ctx, &mut ui, MenuNavKey::BackTab);
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::ToggleWindowFullscreen)
        );

        // Interrupteur spécifique à chaque mode (Classique / Compact) atteignable au clavier.
        for (layout, expected_toggle) in [
            (LayoutMode::Horizontal, UiAction::ToggleClassicTabsAutohide),
            (LayoutMode::Compact, UiAction::ToggleCompactTabsPinned),
        ] {
            let b = browser_for(layout);
            let mut ui = UiState {
                menu_open: true,
                ..UiState::default()
            };
            let ctx = menu_ctx(&b, &[], 1280.0, 800.0, false, None);
            let mut triggered = Vec::new();
            for _ in 0..20 {
                handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down);
                if let MenuKeyOutcome::Trigger(action) =
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate)
                {
                    triggered.push(action);
                } else if ui.active_submenu.is_some() {
                    // Referme le sous-menu ouvert par Entrée pour continuer le parcours racine.
                    handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Escape);
                }
            }
            assert!(
                triggered.contains(&expected_toggle),
                "{layout:?} doit exposer {expected_toggle:?} au clavier"
            );
        }

        // Mise à jour disponible : première entrée activable au clavier.
        let mut ui = UiState {
            menu_open: true,
            update_status: UpdateStatus::Available(AvailableUpdate {
                version: "2.1.0".into(),
                tag: "v2.1.0".into(),
                release_url: String::new(),
                asset_name: String::new(),
                download_url: String::new(),
                checksum_url: String::new(),
                asset_size: None,
            }),
            ..UiState::default()
        };
        handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down);
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::InstallUpdate)
        );

        // Relais souris -> clavier : survol de « Favoris » puis ↓ descend sur « Historique ».
        let mut ui = UiState {
            menu_open: true,
            ..UiState::default()
        };
        ui.set_hovered_action(Some(UiAction::HoverMainSubmenu(MainSubmenu::Bookmarks)));
        assert_eq!(ui.active_submenu, Some(MainSubmenu::Bookmarks));
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Down),
            MenuKeyOutcome::Updated
        );
        assert_eq!(ui.active_submenu, None);
        assert_eq!(
            handle_main_menu_key(&ctx, &mut ui, MenuNavKey::Right),
            MenuKeyOutcome::Updated
        );
        assert_eq!(ui.active_submenu, Some(MainSubmenu::History));

        // Fenêtre basse en overlay opaque : défilement + sous-menu Aide accessible et visible.
        let mut ui = UiState {
            menu_open: true,
            ..UiState::default()
        };
        let opaque_ctx = menu_ctx(&b, &[], 680.0, 240.0, true, None);
        handle_main_menu_key(&opaque_ctx, &mut ui, MenuNavKey::End); // Quitter
        handle_main_menu_key(&opaque_ctx, &mut ui, MenuNavKey::Up); // Aide
        assert_eq!(
            handle_main_menu_key(&opaque_ctx, &mut ui, MenuNavKey::Right),
            MenuKeyOutcome::Updated
        );
        assert_eq!(ui.active_submenu, Some(MainSubmenu::Help));
        let f = render_menu(&b, &ui, &[], 680.0, 240.0, true, false);
        assert_eq!(f.overlay_panels.len(), 2);
        assert_eq!(focus_ring_quads(&f, false).len(), 1);
        assert_eq!(
            handle_main_menu_key(&opaque_ctx, &mut ui, MenuNavKey::Activate),
            MenuKeyOutcome::Trigger(UiAction::OpenHelpCenter)
        );
    }
}
