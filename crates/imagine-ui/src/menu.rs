//! Menus du chrome et popover de favoris, en coordonnées fenêtre.

use std::borrow::Cow;
use std::collections::HashSet;

use imagine_core::{
    extract_monogram, AvailableUpdate, Bookmark, BookmarksBarMode, InternalPage, LayoutMode,
    UpdateStatus, BOOKMARKS_BAR_FOLDER_ID, OTHER_BOOKMARKS_FOLDER_ID,
};
use imagine_engine::Rect;
use imagine_gpu::{Color, FontWeight, ImageId, Quad, TextAlign, TextSpan};

use crate::customize::draw_switch;
use crate::draw::{approx_text_width, r, short_host, truncate, Painter};
use crate::layout::{BookmarkDropdownPanel, RenderInput};
use crate::pages::{append_page_view, page_intersection, page_painter};
use crate::state::{BookmarkPopoverState, MainSubmenu, PlatformChrome, SettingsSection, UiAction};

const MAIN_W: f32 = 288.0;
const SUBMENU_W: f32 = 354.0;
const SUBMENU_GAP: f32 = 6.0;
const ROW_H: f32 = 34.0;
const TOGGLE_H: f32 = 36.0;
const ZOOM_H: f32 = 38.0;
const PAD: f32 = 6.0;
const SEP_H: f32 = 9.0;
const MARGIN: f32 = 8.0;
const FOLDER_ROW_H: f32 = 38.0;
const FOLDER_ROW_GAP: f32 = 4.0;
const FOLDER_PAD_Y: f32 = 10.0;
const FOLDER_PAD_X: f32 = 12.0;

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

fn positioned_rows<'rows, 'data>(
    panel: Rect,
    rows: &'rows [Row<'data>],
) -> impl Iterator<Item = (Rect, &'rows Row<'data>)> {
    let natural_height = rows_height(rows);
    let scale = panel.height / natural_height;
    let first_height = rows.first().map_or(0.0, Row::height);
    // Dans un menu très bas, garde la ligne de mise à jour lisible.
    let first_min = match rows.first() {
        Some(
            Row::Item {
                action: UiAction::InstallUpdate,
                ..
            }
            | Row::Heading(_),
        ) => first_height.min(panel.height / 4.0),
        _ => 0.0,
    };
    let (first, scale) = if first_min > first_height * scale {
        (
            first_min,
            (panel.height - first_min) / (natural_height - first_height),
        )
    } else {
        (first_height * scale, scale)
    };
    let inset = PAD.min(panel.width / 8.0);
    let mut y = panel.y + PAD * scale;
    rows.iter().enumerate().map(move |(i, row)| {
        let height = if i == 0 { first } else { row.height() * scale };
        let rc = r(panel.x + inset, y, panel.width - 2.0 * inset, height);
        y += rc.height;
        (rc, row)
    })
}

fn draw_rows(
    p: &mut Painter,
    panel: Rect,
    rows: &[Row<'_>],
    active: Option<&UiAction>,
    background_action: UiAction,
) {
    surface(p, panel, background_action);
    let inset = PAD.min(panel.width / 8.0);
    for (rc, row) in positioned_rows(panel, rows) {
        match row {
            Row::Item {
                icon,
                label,
                end,
                action,
            } => {
                let selected = active == Some(action);
                draw_item(p, rc, icon, label, end, action, selected);
                if selected {
                    p.hit(
                        r(panel.x, rc.y, inset, rc.height),
                        UiAction::KeepSubmenuOpen,
                    );
                    p.hit(
                        r(rc.x + rc.width, rc.y, inset, rc.height),
                        UiAction::KeepSubmenuOpen,
                    );
                }
            }
            Row::Heading(label) if rc.height >= 14.0 => {
                p.text_ex(
                    r(rc.x + 10.0, rc.y, rc.width - 20.0, rc.height),
                    label,
                    11.5,
                    p.pal.text_secondary,
                    FontWeight::SemiBold,
                    TextAlign::Left,
                );
            }
            Row::Separator if rc.height >= 1.0 => {
                p.separator_h(rc.x, rc.y + (rc.height / 2.0).floor(), rc.width);
            }
            Row::Zoom(zoom) => draw_zoom(p, rc, *zoom),
            Row::Toggle {
                label,
                shortcut,
                value,
                action,
            } => {
                draw_toggle(p, rc, label, shortcut, *value, action);
            }
            _ => {}
        }
    }
}

fn draw_item(
    p: &mut Painter,
    row: Rect,
    icon: &Icon,
    label: &str,
    end: &str,
    action: &UiAction,
    selected: bool,
) {
    let pal = p.pal;
    if selected || p.is_hovered(action) {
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
    let font_size = if action == &UiAction::InstallUpdate && row.width < 160.0 {
        12.0_f32
    } else {
        13.0
    };
    let font = font_size.min(row.height - 3.0);
    if font < 8.0 || row.width < 18.0 {
        return;
    }
    let end_font = font.min(11.5);
    let end_w = (approx_text_width(end, end_font) + 4.0).min(row.width * 0.4);
    let show_icon = row.width >= 96.0;
    let padding = if show_icon { 34.0 } else { 6.0 };
    if show_icon {
        let icon_rect = r(row.x + 7.0, row.y, 20.0, row.height);
        match icon {
            Icon::Glyph(glyph) => p.centered(
                icon_rect,
                glyph,
                font + 1.0,
                if *glyph == "✓" {
                    pal.accent_bright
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
    let label_w = row.width - padding - end_w - 8.0;
    if label_w >= font {
        p.label(
            r(row.x + padding, row.y, label_w, row.height),
            &truncate(label, (label_w / (font * 0.53)) as usize),
            font,
            pal.text_primary,
        );
    }
    if !end.is_empty() && end_w >= 5.0 {
        p.text_ex(
            r(row.x + row.width - end_w - 8.0, row.y, end_w, row.height),
            end,
            end_font,
            pal.text_secondary,
            FontWeight::Regular,
            TextAlign::Right,
        );
    }
}

fn draw_zoom(p: &mut Painter, row: Rect, zoom: f64) {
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
    for (label, fraction, action, outlined) in [
        ("−".into(), 30.0, UiAction::ZoomOut, true),
        (
            format!("{} %", (zoom * 100.0).round()),
            56.0,
            UiAction::ResetZoom,
            false,
        ),
        ("+".into(), 30.0, UiAction::ZoomIn, true),
        ("⛶".into(), 36.0, UiAction::ToggleWindowFullscreen, false),
    ] {
        let width = controls_w * fraction / 152.0;
        let rc = r(x, y, width, height);
        let fill = if p.is_hovered(&action) {
            pal.overlay_selected
        } else {
            pal.overlay_bg
        };
        if outlined {
            p.bordered(rc, fill, 7.0, pal.border_strong);
        } else if p.is_hovered(&action) {
            p.quad(rc, fill, 7.0);
        }
        let font = 13.0_f32.min((height - 2.0).min(width * 0.8));
        if font >= 8.0 {
            p.centered(rc, &label, font, pal.text_primary, FontWeight::Medium);
        }
        p.hit(rc, action);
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

fn draw_toggle(
    p: &mut Painter,
    row: Rect,
    label: &str,
    shortcut_label: &str,
    value: bool,
    action: &UiAction,
) {
    let pal = p.pal;
    if p.is_hovered(action) {
        p.quad(row, pal.overlay_selected, 7.0);
    }
    p.hit(row, action.clone());
    if row.height < 14.0 || row.width < 40.0 {
        return;
    }
    let has_shortcut = !shortcut_label.is_empty();
    let long_shortcut = shortcut_label.chars().count() >= 7;
    let sc_font = (if long_shortcut { 10.5_f32 } else { 11.5_f32 }).min(row.height - 3.0);
    let sc_pad = if long_shortcut { 4.0 } else { 8.0 };
    let sc_w = if has_shortcut && row.width >= 180.0 {
        (approx_text_width(shortcut_label, sc_font) + sc_pad).min(row.width * 0.25)
    } else {
        0.0
    };
    let switch_w = if row.width >= 90.0 { 34.0 } else { 0.0 };
    let switch_h = 20.0;
    let right_margin = if long_shortcut { 6.0 } else { 8.0 };
    let gap = if long_shortcut { 6.0 } else { 8.0 };
    let right_x = row.x + row.width - right_margin;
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
    let switch_right = right_x - if sc_w > 0.0 { sc_w + gap } else { 0.0 };
    if switch_w > 0.0 && row.height >= switch_h {
        draw_switch(
            p,
            r(
                switch_right - switch_w,
                row.y + (row.height - switch_h) * 0.5,
                switch_w,
                switch_h,
            ),
            value,
            true,
        );
    }
    let label_x = row.x + if long_shortcut { 8.0 } else { 10.0 };
    let label_w = (switch_right - switch_w - gap - label_x).max(0.0);
    let base_font = if long_shortcut { 11.5_f32 } else { 12.5_f32 };
    let font = base_font.min(row.height - 4.0);
    if label_w >= font && font >= 8.0 {
        let text_w = approx_text_width(label, font);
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
        }
        let two_lines = (!has_shortcut || label_w < 130.0)
            && text_w > label_w
            && wrapped_font >= 8.0
            && row.height >= 2.0 * line_h + 4.0;
        if two_lines {
            let text_h = 2.0 * line_h;
            let span = TextSpan::new(
                label_x,
                (row.y + (row.height - text_h) * 0.5).round(),
                label_w,
                text_h,
                label,
                wrapped_font,
                pal.text_primary,
            )
            .with_line_height(line_h)
            .multiline();
            p.list.push_text(span);
        } else {
            let (font, char_factor) = if !has_shortcut && text_w > label_w {
                (font.min((font * label_w / text_w).floor().max(8.0)), 0.56)
            } else {
                (font, if long_shortcut { 0.45 } else { 0.48 })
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
    use MainSubmenu::{Bookmarks, Help, History, MoreTools, Passwords};
    use UiAction::HoverMainSubmenu as hover;
    let keys = |mac, windows| shortcut(input.platform, mac, windows);
    let zoom = input
        .browser
        .active_tab_meta()
        .map_or(1.0, |tab| tab.zoom_factor);
    let update = match &input.ui.update_status {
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
    if input.browser.settings.layout == LayoutMode::Horizontal {
        rows.push(Row::Toggle {
            label: "Masquer automatiquement les onglets".into(),
            shortcut: "",
            value: input.browser.settings.classic_tabs_autohide,
            action: UiAction::ToggleClassicTabsAutohide,
        });
    } else if crate::layout::uses_compact_layout(input) {
        rows.push(Row::Toggle {
            label: "Toujours afficher les onglets".into(),
            shortcut: compact_tabs_shortcut(input.platform),
            value: input.browser.settings.compact_tabs_pinned,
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
    let keys = |mac, windows| shortcut(input.platform, mac, windows);
    match submenu {
        MainSubmenu::Bookmarks => {
            let mode = input.browser.settings.bookmarks_bar_mode;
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
                    bookmarks_bar_shortcut(input.platform),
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
                input
                    .data
                    .bookmark_folders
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
                Row::Heading("Onglets récemment fermés".into()),
            ];
            let recent = input.browser.closed_tabs.iter().enumerate().rev().take(5);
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
                UiAction::OpenSettingsSection(SettingsSection::Privacy),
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
            item("◫", "Mode lecture", "", UiAction::ToggleReaderMode),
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
            match &input.ui.update_status {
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

pub(crate) fn draw_menu(
    p: &mut Painter,
    input: &RenderInput<'_>,
    dots: Rect,
    vertical: bool,
    viewport: Rect,
    panels: &mut Vec<(Rect, f32)>,
) -> (Rect, Rect) {
    let (w, h) = (viewport.width, viewport.height);
    let rows = main_rows(input);
    let preferred_y = dots.y + dots.height + 4.0;
    let height = if vertical {
        dots.y - 6.0 - margin(h)
    } else {
        h - margin(h) - preferred_y
    };
    let height = rows_height(&rows).min(if height >= 16.0 { height } else { h });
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
    let panel = panel_at(x, y, width, height, w, h);
    let submenu = match input.ui.hovered_action {
        Some(UiAction::HoverMainSubmenu(submenu)) => Some(submenu),
        _ => input.ui.active_submenu,
    };
    let active = submenu.map(UiAction::HoverMainSubmenu);
    panels.push((panel, 12.0));
    draw_rows(p, panel, &rows, active.as_ref(), UiAction::NoOp);
    let gap = if input.overlay_opaque {
        0.0
    } else {
        SUBMENU_GAP
    };
    let mut drawn = panel;
    let mut bounds = panel;
    for (row, item) in positioned_rows(panel, &rows) {
        let Row::Item {
            action: UiAction::HoverMainSubmenu(submenu),
            ..
        } = item
        else {
            continue;
        };
        let selected = active == Some(UiAction::HoverMainSubmenu(*submenu));
        if input.overlay_opaque && !selected {
            continue;
        }
        let rows = submenu_rows(input, *submenu);
        if let Some(side) = side_panel(rows_height(&rows), panel, row, vertical, w, h, gap) {
            bounds = union(bounds, side);
            if selected {
                if !input.overlay_opaque {
                    submenu_bridge(p, panel, row, side);
                }
                draw_rows(p, side, &rows, None, UiAction::KeepSubmenuOpen);
                panels.push((side, 12.0));
                drawn = union(panel, side);
            }
        }
    }
    (drawn, bounds)
}

fn folder_rows<'a>(input: &RenderInput<'a>, folder_id: i64, is_root: bool) -> Vec<Row<'a>> {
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
    if is_root || count > 0 {
        if !rows.is_empty() {
            rows.push(Row::Separator);
        }
        rows.push(item(
            "",
            format!("Ouvrir les {count} favoris"),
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
                        list.monogram(icon_rect, mono, 10.0);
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
    let rows = folder_rows(input, folder_id, true);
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
        let rows = folder_rows(input, id, false);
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
        p.centered(check, "✓", 13.0, pal.accent_bright, FontWeight::SemiBold);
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
    p.push_quad(
        Quad::rounded(name.x, name.y, name.width, name.height, pal.surface, 7.0)
            .with_border(pal.accent_bright, 1.5),
    );
    field_label(
        p,
        r(name.x + 12.0, name.y, name.width - 24.0, name.height),
        &state.title,
    );

    form_label(p, body(124.0, 20.0), "Dossier");
    let selector = body(147.0, 36.0);
    p.bordered(selector, pal.surface, 7.0, pal.border_strong);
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
        );
    }

    let footer = body(natural - 53.0, 34.0);
    let mut x = footer.x;
    for (label, action, fraction) in [
        ("Supprimer", UiAction::RemovePopoverBookmark, 0.31),
        (
            "Plus d’options…",
            UiAction::OpenInternalPage(InternalPage::Bookmarks),
            0.42,
        ),
        ("Terminé", UiAction::CloseBookmarkPopover, 0.27),
    ] {
        let gap = 7.0_f32.min(footer.width * 0.04);
        let button = r(x, footer.y, footer.width * fraction - gap, footer.height);
        let (fill, color, border) = match action {
            UiAction::RemovePopoverBookmark => (pal.overlay_bg, pal.danger, pal.overlay_bg),
            UiAction::CloseBookmarkPopover => (pal.accent, pal.on_accent, pal.accent),
            _ => (pal.surface, pal.text_primary, pal.border_strong),
        };
        let fill = if p.is_hovered(&action) && action != UiAction::CloseBookmarkPopover {
            pal.overlay_selected
        } else {
            fill
        };
        p.bordered(button, fill, 7.0, border);
        let font = 12.0_f32.min(button.height);
        if font >= 8.0 && button.width > font {
            p.centered(
                button,
                &truncate(label, (button.width / (font * 0.54)) as usize),
                font,
                color,
                FontWeight::SemiBold,
            );
        }
        p.hit(button, action);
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
            "Gérer les mots de passe…",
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
            &truncate(domain, (text_w / 6.0) as usize),
            11.5,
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
            } => draw_item(p, row, icon, label, end, action, false),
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
        p.label(row, text, 11.5_f32.min(row.height), p.pal.text_secondary);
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
