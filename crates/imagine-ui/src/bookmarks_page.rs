//! Arborescence, table et formulaires de la page imagine://bookmarks.

use std::collections::{HashMap, HashSet};

use imagine_core::{
    extract_monogram, Bookmark, BookmarkFolder, InternalPage, BOOKMARKS_BAR_FOLDER_ID,
    OTHER_BOOKMARKS_FOLDER_ID,
};
use imagine_engine::Rect;
use imagine_gpu::{Color, FontWeight, Quad, TextAlign};

use crate::draw::{contains, r, Painter};
use crate::layout::{
    animated_bookmark_rect, bookmark_slot, draw_bookmark_slot, FrameOutput, RenderInput,
};
use crate::menu::{bookmark_action, bookmark_label, folder_icon, folder_name};
use crate::pages::{
    accent_button, append_page_view, bookmark_outline, fit_label, inset_x, page_intersection,
    page_painter, search_field, search_key, small_button, split_page, text_field,
    PAGE_NAV_BREAKPOINT,
};
use crate::state::{BookmarkDragSurface, PlatformChrome, UiAction};

const BAR: i64 = BOOKMARKS_BAR_FOLDER_ID;
const OTHER: i64 = OTHER_BOOKMARKS_FOLDER_ID;
const ROOTS: [i64; 2] = [BAR, OTHER];
pub const BOOKMARK_MANAGER_ROW_H: f32 = 43.0;
const ROW_H: f32 = BOOKMARK_MANAGER_ROW_H;
const TABLE_HEADER_H: f32 = 34.0;
const MENU_ROW_H: f32 = 32.0;

#[derive(Clone, Copy, Default)]
struct Counts {
    bookmarks: usize,
    folders: usize,
}

impl Counts {
    fn total(self) -> usize {
        self.bookmarks + self.folders
    }

    fn label(self) -> String {
        format!(
            "{} favori{} · {} dossier{}",
            self.bookmarks,
            plural(self.bookmarks),
            self.folders,
            plural(self.folders),
        )
    }
}

fn plural(count: usize) -> &'static str {
    if count > 1 {
        "s"
    } else {
        ""
    }
}

struct FolderTree<'a> {
    folders: HashMap<i64, &'a BookmarkFolder>,
    children: HashMap<i64, Vec<i64>>,
    parents: HashMap<i64, i64>,
    counts: HashMap<i64, Counts>,
    order: Vec<(i64, usize)>,
}

impl<'a> FolderTree<'a> {
    fn new(folders: &'a [BookmarkFolder], bookmarks: &[Bookmark]) -> Self {
        let folders_by_id: HashMap<_, _> = folders.iter().map(|f| (f.id, f)).collect();
        let mut children: HashMap<_, Vec<_>> = HashMap::new();
        let mut parents = HashMap::new();
        for folder in folders.iter().filter(|f| !ROOTS.contains(&f.id)) {
            let parent = folder
                .parent_id
                .filter(|id| {
                    *id != folder.id && (ROOTS.contains(id) || folders_by_id.contains_key(id))
                })
                .unwrap_or(BAR);
            children.entry(parent).or_default().push(folder.id);
            parents.insert(folder.id, parent);
        }
        let mut pending = vec![(OTHER, 0), (BAR, 0)];
        let mut visited = HashSet::new();
        let mut order = Vec::new();
        while let Some((id, depth)) = pending.pop() {
            if visited.insert(id) {
                order.push((id, depth));
                if let Some(ids) = children.get(&id) {
                    pending.extend(ids.iter().rev().map(|&child| (child, depth + 1)));
                }
            }
        }
        // Les dossiers de base existent même quand aucune ligne n'a été chargée.
        let mut counts: HashMap<i64, Counts> = HashMap::new();
        for bookmark in bookmarks {
            counts
                .entry(bookmark_folder(bookmark))
                .or_default()
                .bookmarks += 1;
        }
        for &(id, _) in order.iter().rev() {
            if let Some(&parent) = parents.get(&id) {
                let child = counts.get(&id).copied().unwrap_or_default();
                let total = counts.entry(parent).or_default();
                total.bookmarks += child.bookmarks;
                total.folders += child.folders + 1;
            }
        }
        Self {
            folders: folders_by_id,
            children,
            parents,
            counts,
            order,
        }
    }

    fn name(&self, input: &RenderInput<'a>, id: i64) -> &'a str {
        if ROOTS.contains(&id) {
            return folder_name(input, id);
        }
        self.folders
            .get(&id)
            .map_or("Barre de favoris", |f| f.name.as_str())
    }

    fn children(&self, id: i64) -> &[i64] {
        self.children.get(&id).map_or(&[], Vec::as_slice)
    }

    fn counts(&self, id: i64) -> Counts {
        self.counts.get(&id).copied().unwrap_or_default()
    }

    fn path(&self, id: i64) -> Vec<i64> {
        let mut seen = HashSet::from([id]);
        let mut path = vec![id];
        let mut current = id;
        while let Some(&parent) = self.parents.get(&current) {
            if !seen.insert(parent) {
                break;
            }
            path.push(parent);
            current = parent;
        }
        path.reverse();
        path
    }
}

fn bookmark_folder(bookmark: &Bookmark) -> i64 {
    if bookmark.folder_id > 0 {
        bookmark.folder_id
    } else {
        BAR
    }
}

struct BookmarkView<'a> {
    active: i64,
    name: &'a str,
    path: Vec<i64>,
    tree: FolderTree<'a>,
    folders: Vec<i64>,
    bookmarks: Vec<&'a Bookmark>,
    selected: HashSet<i64>,
    searching: bool,
}

impl<'a> BookmarkView<'a> {
    fn new(input: &RenderInput<'a>) -> Self {
        let ui = input.ui;
        let active = if ui.bookmarks_selected_folder > 0 {
            ui.bookmarks_selected_folder
        } else {
            BAR
        };
        let tree = FolderTree::new(input.data.bookmark_folders, input.data.bookmarks);
        let query = search_key(&ui.bookmarks_search);
        let terms: Vec<_> = query.split_whitespace().collect();
        let searching = !terms.is_empty();
        let matches = |text: &str| {
            let key = search_key(text);
            terms.iter().all(|term| key.contains(term))
        };
        let folders = if searching {
            tree.order
                .iter()
                .map(|&(id, _)| id)
                .filter(|id| !ROOTS.contains(id) && matches(tree.name(input, *id)))
                .collect()
        } else {
            tree.children(active).to_vec()
        };
        let bookmarks = if searching {
            input
                .data
                .bookmarks
                .iter()
                .filter(|b| matches(&format!("{} {}", b.title, b.url)))
                .collect()
        } else {
            crate::menu::bookmarks_in(active, input.data.bookmarks).collect()
        };
        let path = tree.path(active);
        Self {
            active,
            name: tree.name(input, active),
            path,
            tree,
            folders,
            bookmarks,
            selected: ui.bookmarks_selected_ids.iter().copied().collect(),
            searching,
        }
    }

    fn row_count(&self) -> usize {
        self.folders.len() + self.bookmarks.len()
    }
}

pub(crate) fn draw(p: &mut Painter, input: &RenderInput<'_>, rc: Rect, out: &mut FrameOutput) {
    if rc.width <= 0.0 || rc.height <= 0.0 {
        return;
    }
    let compact = rc.width < PAGE_NAV_BREAKPOINT;
    let model = BookmarkView::new(input);
    let nav_height = 72.0_f32.min(rc.height * 0.30);
    let (nav, view) = split_page(rc, nav_height);
    let mut sidebar = page_painter(p, input);
    draw_navigation(&mut sidebar, input, nav, compact, &model);
    out.manager_folder_rects
        .extend(sidebar.hits.iter().filter_map(|hit| {
            if let UiAction::SelectBookmarkFolder(id) = hit.action {
                let rect = page_intersection(hit.rect, nav);
                (rect.width > 0.0 && rect.height > 0.0).then_some((id, rect))
            } else {
                None
            }
        }));
    append_page_view(p, sidebar, nav);

    let mut main = page_painter(p, input);
    draw_folder(&mut main, input, view, &model, out);
    append_page_view(p, main, view);

    if input.ui.add_bookmark_modal_open || input.ui.new_folder_modal_open {
        draw_modal(p, input, rc);
    }
}

fn draw_navigation(
    p: &mut Painter,
    input: &RenderInput<'_>,
    nav: Rect,
    compact: bool,
    model: &BookmarkView<'_>,
) {
    let pal = p.pal;
    let inner = inset_x(nav, 11.0);
    if compact {
        let title_h = if nav.height >= 57.0 { 28.0 } else { 0.0 };
        let title = r(inner.x + 7.0, inner.y, inner.width - 7.0, title_h);
        if title_h > 0.0 {
            p.text_ex(
                title,
                "Favoris",
                17.0,
                pal.text_primary,
                FontWeight::Bold,
                TextAlign::Left,
            );
        }
        let width = inner.width / 2.0;
        for (i, id) in ROOTS.into_iter().enumerate() {
            let row = r(
                inner.x + i as f32 * width,
                inner.y + title_h + 2.0,
                width - 3.0,
                (nav.height - title_h - 6.0).min(34.0),
            );
            let action = UiAction::SelectBookmarkFolder(id);
            if row.width < 136.0 {
                let active = model.active == id;
                if folder_drop_target(input, id, row) {
                    p.bordered(row, pal.accent_soft, 8.0, pal.accent_bright);
                } else if active || p.is_hovered(&action) {
                    p.quad(row, pal.surface_hover, 8.0);
                }
                let title = if id == BAR { "Barre" } else { "Autres" };
                p.centered(row, title, 12.0, pal.text_primary, FontWeight::Medium);
                p.hit(row, action);
            } else {
                nav_row(
                    p,
                    row,
                    model.tree.name(input, id),
                    model.active == id,
                    folder_drop_target(input, id, row),
                    None,
                    action,
                );
            }
        }
        p.separator_h(nav.x, nav.y + nav.height - 1.0, nav.width);
        return;
    }

    p.quad(
        r(nav.x + nav.width - 1.0, nav.y, 1.0, nav.height),
        pal.border,
        0.0,
    );
    p.text_ex(
        r(inner.x + 9.0, nav.y + 9.0, inner.width - 9.0, 40.0),
        "Favoris",
        17.0,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    let footer_h = 78.0_f32.min(nav.height * 0.46);
    let footer_y = nav.y + nav.height - footer_h;
    let start = nav.y + 51.0;
    let available = (footer_y - start - 4.0).max(0.0);
    let mut shown = vec![];
    let mut shown_ids = HashSet::new();
    for &(id, depth) in &model.tree.order {
        if depth == 0
            || model.tree.parents.get(&id).is_some_and(|parent| {
                (*parent == BAR
                    || model.path.contains(parent)
                    || input.ui.expanded_sidebar_folders.contains(parent))
                    && shown_ids.contains(parent)
            })
        {
            shown_ids.insert(id);
            shown.push((id, depth));
        }
    }
    let step = 35.5_f32.min(available / 2.0);
    if step >= 16.0 {
        let slots = (available / step) as usize;
        let other_pos = shown
            .iter()
            .position(|&(id, _)| id == OTHER)
            .map_or(0, |index| index.saturating_sub(1));
        let descendants: Vec<_> = shown
            .into_iter()
            .filter(|(id, _)| !ROOTS.contains(id))
            .collect();
        let selected = descendants
            .iter()
            .position(|&(id, _)| id == model.active)
            .unwrap_or_default();
        let child_slots = slots - ROOTS.len();
        let first = selected.saturating_sub(child_slots.saturating_sub(1));
        let end = (first + child_slots).min(descendants.len());
        let split = other_pos.clamp(first, end);
        let entries = std::iter::once((BAR, 0))
            .chain(descendants[first..split].iter().copied())
            .chain(std::iter::once((OTHER, 0)))
            .chain(descendants[split..end].iter().copied());
        for (i, (id, depth)) in entries.enumerate() {
            let y = start + i as f32 * step;
            let indent = (depth as f32 * 17.0).min(67.0);
            let row = r(inner.x + indent, y, inner.width - indent, step - 2.0);
            let count = (id != BAR).then(|| model.tree.counts(id).total());
            nav_row(
                p,
                row,
                model.tree.name(input, id),
                id == model.active,
                folder_drop_target(input, id, row),
                count,
                UiAction::SelectBookmarkFolder(id),
            );
            if id == BAR {
                p.centered(
                    r(row.x + 3.0, row.y, 16.0, row.height),
                    "▾",
                    12.0,
                    pal.text_secondary,
                    FontWeight::Medium,
                );
            }
        }
    }
    let button_h = ((footer_h - 4.0) / 2.0).clamp(0.0, 34.0);
    for (i, (icon, label, action)) in [
        ("⊞", "Nouveau dossier", UiAction::OpenNewFolderModal),
        (
            "⇅",
            "Importer ou exporter",
            UiAction::OpenInternalPage(InternalPage::Import),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let row = r(
            inner.x,
            footer_y + i as f32 * button_h,
            inner.width,
            button_h,
        );
        if p.is_hovered(&action) {
            p.quad(row, pal.surface_hover, 7.0);
        }
        p.centered(
            r(row.x + 4.0, row.y, 24.0, row.height),
            icon,
            13.0,
            pal.text_secondary,
            FontWeight::Regular,
        );
        p.label(
            r(row.x + 30.0, row.y, row.width - 30.0, row.height),
            label,
            12.5,
            pal.text_secondary,
        );
        p.hit(row, action);
    }
}

fn nav_row(
    p: &mut Painter,
    row: Rect,
    name: &str,
    active: bool,
    targeted: bool,
    count: Option<usize>,
    action: UiAction,
) {
    let pal = p.pal;
    if targeted {
        p.bordered(row, pal.accent_soft, 8.0, pal.accent_bright);
    } else if active || p.is_hovered(&action) {
        p.quad(row, pal.surface_hover, 8.0);
    }
    if row.width >= 32.0 && row.height >= 12.0 {
        folder_icon(
            p,
            r(row.x + 18.0, row.y, 18.0, row.height),
            if active || targeted {
                pal.accent_bright
            } else {
                pal.text_secondary
            },
        );
    }
    let count_w = if count.is_some() { 30.0 } else { 4.0 };
    let label = r(row.x + 40.0, row.y, row.width - 40.0 - count_w, row.height);
    p.text_ex(
        label,
        &fit_label(name, label.width, 12.0),
        12.0,
        pal.text_primary,
        if active {
            FontWeight::SemiBold
        } else {
            FontWeight::Regular
        },
        TextAlign::Left,
    );
    if let Some(count) = count {
        p.text_ex(
            r(row.x + row.width - 34.0, row.y, 24.0, row.height),
            &count.to_string(),
            11.0,
            pal.text_secondary,
            FontWeight::Regular,
            TextAlign::Right,
        );
    }
    p.hit(row, action);
}

fn folder_drop_target(input: &RenderInput<'_>, id: i64, row: Rect) -> bool {
    input.ui.bookmark_drag.as_ref().is_some_and(|drag| {
        drag.target_folder_drop == Some(id) && contains(&row, drag.cursor.0, drag.cursor.1)
    })
}

fn draw_folder(
    p: &mut Painter,
    input: &RenderInput<'_>,
    view: Rect,
    model: &BookmarkView<'_>,
    out: &mut FrameOutput,
) {
    if view.width < 18.0 || view.height < 10.0 {
        return;
    }
    let col = inset_x(view, if view.width < 420.0 { 12.0 } else { 23.0 });
    let tools_inline = col.width >= 665.0;
    let header_h = if tools_inline {
        94.0
    } else if col.width >= 395.0 {
        135.0
    } else {
        177.0
    };
    let selected = model.selected.len();
    let banner_h = if selected == 0 {
        0.0
    } else if col.width >= 515.0 {
        54.0
    } else {
        78.0
    };
    let leading_h = header_h + banner_h;
    let menu_h = if input.ui.move_bookmarks_menu_open {
        if selected == 0 {
            2.0 * MENU_ROW_H + 12.0
        } else {
            (model.tree.order.len() as f32 + 1.0) * MENU_ROW_H + 12.0
        }
    } else {
        0.0
    };
    let list_h = if model.row_count() == 0 {
        192.0
    } else {
        TABLE_HEADER_H + ROW_H * model.row_count() as f32 + 8.0
    };
    let fixed_header = leading_h + 104.0 <= view.height;
    let scroll_h = if fixed_header {
        menu_h + list_h
    } else {
        leading_h + menu_h + list_h
    };
    let scroll_view = if fixed_header {
        r(
            view.x,
            view.y + leading_h,
            view.width,
            view.height - leading_h,
        )
    } else {
        view
    };
    let limit = (scroll_h - scroll_view.height).max(0.0);
    let scroll = input.ui.page_scroll_y.clamp(0.0, limit);
    let top = view.y - if fixed_header { 0.0 } else { scroll };
    draw_header(
        p,
        input,
        r(col.x, top, col.width, header_h),
        model,
        tools_inline,
    );
    if selected > 0 {
        draw_selection(
            p,
            r(col.x, top + header_h, col.width, banner_h - 8.0),
            selected,
        );
    }

    let mut body = page_painter(p, input);
    let body_y = view.y + leading_h - scroll;
    if menu_h > 0.0 {
        draw_menu(
            &mut body,
            input,
            r(col.x, body_y, col.width, menu_h - 8.0),
            model,
            scroll_view,
        );
    }
    let list = r(col.x, body_y + menu_h, col.width, list_h);
    if model.row_count() == 0 {
        let empty_y = list.y
            + if fixed_header {
                (scroll_view.height - menu_h - list_h - leading_h).max(0.0) / 2.0
            } else {
                0.0
            };
        draw_empty(
            &mut body,
            input.platform,
            r(list.x, empty_y, list.width, list.height),
            model,
        );
    } else {
        draw_table(&mut body, input, list, model, scroll_view, out);
    }
    append_page_view(p, body, scroll_view);
}

fn draw_header(
    p: &mut Painter,
    input: &RenderInput<'_>,
    rc: Rect,
    model: &BookmarkView<'_>,
    inline: bool,
) {
    let pal = p.pal;
    let heading = inset_x(rc, 8.0);
    let mut x = heading.x;
    for &id in &model.path[..model.path.len() - 1] {
        let label = format!("{} ›", model.tree.name(input, id));
        let width = (label.chars().count() as f32 * 6.3 + 6.0).min(heading.x + heading.width - x);
        if width < 18.0 {
            break;
        }
        let step = r(x, rc.y + 13.0, width, 19.0);
        p.label(
            step,
            &fit_label(&label, width, 11.5),
            11.5,
            pal.text_secondary,
        );
        p.hit(step, UiAction::SelectBookmarkFolder(id));
        x += width;
    }

    let title_w = if inline {
        heading.width - 475.0
    } else {
        heading.width
    };
    let title = if model.searching {
        "Résultats de recherche"
    } else {
        model.name
    };
    p.text_ex(
        r(heading.x, rc.y + 33.0, title_w, 31.0),
        title,
        22.0,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    let counts = Counts {
        bookmarks: model.bookmarks.len(),
        folders: model.folders.len(),
    };
    let summary = if model.row_count() == 0 && !model.searching {
        "Dossier vide".into()
    } else {
        counts.label()
    };
    p.label(
        r(heading.x, rc.y + 64.0, title_w, 20.0),
        &summary,
        12.0,
        pal.text_secondary,
    );

    let split_tools = !inline && rc.width < 395.0;
    let tools_w = if inline { 465.0 } else { heading.width };
    let tools_x = heading.x + heading.width - tools_w;
    let tools_y = rc.y + if inline { 45.0 } else { 91.0 };
    let more_w = 34.0_f32.min(tools_w / 4.0);
    let add_w = 140.0_f32.min((tools_w - more_w - 8.0).max(0.0));
    let search_w = if split_tools {
        tools_w
    } else {
        tools_w - add_w - more_w - 18.0
    };
    let search = r(tools_x, tools_y, search_w, 34.0);
    let shortcut = match input.platform {
        PlatformChrome::MacOs => "⌘F",
        PlatformChrome::Windows => "Ctrl+F",
    };
    search_field(
        p,
        search,
        &input.ui.bookmarks_search,
        "Rechercher dans les favoris",
        input.ui.bookmarks_search_focused,
        shortcut,
    );
    p.hit(search, UiAction::FocusBookmarksSearch);

    let add_x = heading.x + heading.width - add_w - more_w - 8.0;
    let action_y = if split_tools { tools_y + 41.0 } else { tools_y };
    let add = r(add_x, action_y, add_w, 34.0);
    accent_button(
        p,
        add,
        &fit_label("+ Ajouter un favori", add_w - 10.0, 12.5),
        UiAction::OpenAddBookmarkModal,
    );
    small_button(
        p,
        r(add.x + add.width + 8.0, action_y, more_w, 34.0),
        "⋯",
        UiAction::ToggleMoveBookmarksMenu,
    );
}

fn draw_selection(p: &mut Painter, bar: Rect, count: usize) {
    let pal = p.pal;
    p.quad(bar, pal.accent_soft, 10.0);
    let inner = inset_x(bar, 14.0);
    let stacked = bar.height > 46.0;
    let title_w = if stacked { inner.width - 30.0 } else { 153.0 };
    let title = r(
        inner.x,
        bar.y,
        title_w,
        if stacked { 33.0 } else { bar.height },
    );
    let label = format!(
        "{count} favori{} sélectionné{}",
        plural(count),
        plural(count)
    );
    p.text_ex(
        title,
        &fit_label(&label, title.width, 12.0),
        12.0,
        pal.text_primary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    let dismiss_w = 26.0_f32.min(inner.width);
    let dismiss = r(
        inner.x + inner.width - dismiss_w,
        bar.y + (title.height - 25.0) / 2.0,
        dismiss_w,
        25.0,
    );
    p.icon_button(
        dismiss,
        "×",
        pal.text_secondary,
        UiAction::ClearBookmarkSelection,
    );
    let group_x = if stacked {
        inner.x
    } else {
        title.x + title.width
    };
    let group_y = if stacked {
        bar.y + 33.0
    } else {
        bar.y + (bar.height - 30.0) / 2.0
    };
    let width = if stacked {
        inner.width
    } else {
        dismiss.x - group_x
    };
    let open = format!("Ouvrir les {count}");
    let mut x = group_x;
    for (label, fraction, action, color) in [
        (
            open.as_str(),
            0.32,
            UiAction::OpenSelectedBookmarksInTabs,
            pal.text_primary,
        ),
        (
            "Déplacer vers…",
            0.39,
            UiAction::ToggleMoveBookmarksMenu,
            pal.text_primary,
        ),
        (
            "Supprimer",
            0.29,
            UiAction::DeleteSelectedBookmarks,
            pal.danger,
        ),
    ] {
        let button = r(x, group_y, width.min(310.0) * fraction, 30.0);
        if p.is_hovered(&action) {
            p.quad(button, pal.surface_hover, 6.0);
        }
        p.centered(
            button,
            &fit_label(label, button.width - 4.0, 12.0),
            12.0,
            color,
            FontWeight::SemiBold,
        );
        p.hit(button, action);
        x += button.width;
    }
}

fn draw_menu(
    p: &mut Painter,
    input: &RenderInput<'_>,
    menu: Rect,
    model: &BookmarkView<'_>,
    clip: Rect,
) {
    let pal = p.pal;
    let width = menu.width.min(303.0);
    let moving = !model.selected.is_empty();
    let x = if moving {
        menu.x
    } else {
        menu.x + menu.width - width
    };
    let card = r(x, menu.y, width, menu.height);
    p.bordered(card, pal.overlay_bg, 10.0, pal.border);
    p.hit(card, UiAction::NoOp);
    let inner = inset_x(card, 6.0);
    let first = card.y + 4.0;
    if moving {
        p.text_ex(
            r(inner.x + 10.0, first, inner.width - 20.0, MENU_ROW_H),
            "Déplacer vers…",
            12.5,
            pal.text_primary,
            FontWeight::SemiBold,
            TextAlign::Left,
        );
        for (i, &(id, depth)) in model.tree.order.iter().enumerate() {
            let y = first + MENU_ROW_H * (i + 1) as f32;
            if y + MENU_ROW_H <= clip.y || y >= clip.y + clip.height {
                continue;
            }
            let indent = (depth as f32 * 14.0).min(inner.width / 3.0);
            nav_row(
                p,
                r(inner.x + indent, y, inner.width - indent, MENU_ROW_H),
                model.tree.name(input, id),
                false,
                false,
                None,
                UiAction::MoveSelectedBookmarksToFolder(id),
            );
        }
    } else {
        for (i, (label, action)) in [
            ("Nouveau dossier", UiAction::OpenNewFolderModal),
            (
                "Importer ou exporter",
                UiAction::OpenInternalPage(InternalPage::Import),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            small_button(
                p,
                r(
                    inner.x,
                    first + i as f32 * MENU_ROW_H,
                    inner.width,
                    MENU_ROW_H - 2.0,
                ),
                label,
                action,
            );
        }
    }
}

fn draw_empty(p: &mut Painter, platform: PlatformChrome, rc: Rect, model: &BookmarkView<'_>) {
    let pal = p.pal;
    let center = rc.x + rc.width / 2.0;
    let icon_w = 52.0_f32.min(rc.width);
    let icon = r(center - icon_w / 2.0, rc.y + 4.0, icon_w, 52.0);
    p.quad(icon, pal.surface_alt, 26.0);
    if icon.width >= 14.0 {
        bookmark_outline(p, icon, pal.text_secondary);
    }
    let title = if model.searching {
        "Aucun résultat".into()
    } else {
        format!("Aucun favori dans « {} »", model.name)
    };
    p.centered(
        r(rc.x, rc.y + 67.0, rc.width, 28.0),
        &fit_label(&title, rc.width, 15.0),
        15.0,
        pal.text_primary,
        FontWeight::SemiBold,
    );
    if model.searching {
        return;
    }
    let shortcut = match platform {
        PlatformChrome::MacOs => "⌘D",
        PlatformChrome::Windows => "Ctrl+D",
    };
    let detail = format!("Ajoutez la page ouverte avec {shortcut}.");
    p.centered(
        r(rc.x, rc.y + 94.0, rc.width, 30.0),
        &fit_label(&detail, rc.width, 12.0),
        12.0,
        pal.text_secondary,
        FontWeight::Regular,
    );
    let gap = 8.0_f32.min(rc.width / 12.0);
    let add_w = 126.0_f32.min((rc.width - gap) * 0.46);
    let import_w = 148.0_f32.min(rc.width - gap - add_w);
    let x = center - (add_w + gap + import_w) / 2.0;
    accent_button(
        p,
        r(x, rc.y + 142.0, add_w, 34.0),
        &fit_label("Ajouter un favori", add_w - 7.0, 12.5),
        UiAction::OpenAddBookmarkModal,
    );
    small_button(
        p,
        r(x + add_w + gap, rc.y + 142.0, import_w, 34.0),
        &fit_label("Importer des favoris", import_w - 7.0, 12.0),
        UiAction::OpenInternalPage(InternalPage::Import),
    );
}

struct TableColumns {
    check: Rect,
    name: Rect,
    address: Rect,
    date: Rect,
    more: Rect,
}

impl TableColumns {
    fn new(row: Rect, height: f32) -> Self {
        let inner = inset_x(row, 14.0);
        let check_w = 30.0_f32.min(inner.width / 4.0);
        let more_w = 48.0_f32.min(inner.width / 3.0);
        let date_w = if inner.width >= 480.0 {
            (inner.width * 0.14).max(94.0)
        } else {
            0.0
        };
        let address_w = if inner.width >= 480.0 {
            inner.width * 0.35
        } else {
            0.0
        };
        let name_w = inner.width - check_w - address_w - date_w - more_w;
        let check = r(inner.x, row.y, check_w, height);
        let name = r(check.x + check.width, row.y, name_w, height);
        let address = r(name.x + name.width, row.y, address_w, height);
        let date = r(address.x + address.width, row.y, date_w, height);
        let more = r(date.x + date.width, row.y, more_w, height);
        Self {
            check,
            name,
            address,
            date,
            more,
        }
    }
}

fn checkbox(p: &mut Painter, area: Rect, state: &str, action: UiAction) {
    let pal = p.pal;
    let sz = 14.0_f32.min(area.width);
    let rect = r(area.x + 1.0, area.y + (area.height - sz) / 2.0, sz, sz);
    let fill = if state.is_empty() {
        pal.content_bg
    } else {
        pal.accent_bright
    };
    let border = if state.is_empty() {
        pal.text_muted
    } else {
        fill
    };
    p.bordered(rect, fill, 3.0, border);
    if !state.is_empty() {
        p.centered(rect, state, 12.0, pal.on_accent, FontWeight::Bold);
    }
    p.hit(area, action);
}

fn draw_table(
    p: &mut Painter,
    input: &RenderInput<'_>,
    rc: Rect,
    model: &BookmarkView<'_>,
    clip: Rect,
    out: &mut FrameOutput,
) {
    let pal = p.pal;
    let head = TableColumns::new(rc, TABLE_HEADER_H);
    let any_selected = model
        .bookmarks
        .iter()
        .any(|b| model.selected.contains(&b.id));
    if !model.bookmarks.is_empty() {
        let state = if model
            .bookmarks
            .iter()
            .all(|b| model.selected.contains(&b.id))
        {
            "✓"
        } else if any_selected {
            "−"
        } else {
            ""
        };
        checkbox(p, head.check, state, UiAction::ToggleSelectAllBookmarks);
    }
    for (col, label) in [
        (head.name, "Nom"),
        (head.address, "Adresse"),
        (head.date, "Ajouté le"),
    ] {
        p.label(col, label, 11.5, pal.text_secondary);
    }
    let top = rc.y + TABLE_HEADER_H;
    p.separator_h(rc.x, top, rc.width);
    for (i, &id) in model.folders.iter().enumerate() {
        let row = r(rc.x, top + i as f32 * ROW_H + 1.0, rc.width, ROW_H - 2.0);
        let visible = page_intersection(row, clip);
        if visible.height == 0.0 {
            continue;
        }
        out.manager_folder_rects.push((id, visible));
        let count = model.tree.counts(id).total();
        let detail = format!("{count} élément{}", plural(count));
        let folder = model.tree.folders.get(&id);
        let date = french_date(folder.map_or(0, |f| f.created_at_ms));
        let action = UiAction::SelectBookmarkFolder(id);
        if folder_drop_target(input, id, row) {
            p.bordered(row, pal.accent_soft, 8.0, pal.accent_bright);
        } else if p.is_hovered(&action) {
            p.quad(row, pal.surface_hover, 8.0);
        }
        p.hit(row, action);
        row_text(p, row, model.tree.name(input, id), &detail, &date, None);
    }

    let top = top + model.folders.len() as f32 * ROW_H;
    let clip = page_intersection(clip, r(rc.x, top, rc.width, clip.y + clip.height - top));
    out.manager_bookmark_drop_rect = clip;
    // Les positions au repos servent au calcul de l'index de dépôt, y compris hors écran.
    let positions = &mut out.manager_bookmark_rects;
    positions.extend(model.bookmarks.iter().enumerate().map(|(i, bookmark)| {
        (
            bookmark.id,
            r(rc.x, top + i as f32 * ROW_H + 1.0, rc.width, ROW_H - 2.0),
        )
    }));
    if clip.width == 0.0 || clip.height == 0.0 {
        return;
    }
    let bottom = clip.y + clip.height;
    let visible = if input.ui.bookmark_anim_surface == Some(BookmarkDragSurface::Manager)
        && !input.ui.bookmark_anim_offsets.is_empty()
    {
        // Une ligne animée peut entrer dans le viewport depuis une position hors écran.
        0..positions.len()
    } else {
        positions.partition_point(|(_, row)| row.y + row.height <= clip.y)
            ..positions.partition_point(|(_, row)| row.y < bottom)
    };
    let drag = input
        .ui
        .bookmark_drag
        .as_ref()
        .filter(|drag| drag.surface == BookmarkDragSurface::Manager);
    let mut rows = page_painter(p, input);
    for (bookmark, &(_, rest)) in model.bookmarks[visible.clone()]
        .iter()
        .zip(&positions[visible])
    {
        if drag.is_some_and(|drag| drag.bookmark_id == bookmark.id) {
            continue;
        }
        let row = animated_bookmark_rect(input.ui, BookmarkDragSurface::Manager, bookmark.id, rest);
        if row.y + row.height <= clip.y
            || row.y >= bottom
            || row.x + row.width <= clip.x
            || row.x >= clip.x + clip.width
        {
            continue;
        }
        let selected = model.selected.contains(&bookmark.id);
        let action = bookmark_action(bookmark);
        let check = UiAction::ToggleSelectBookmark(bookmark.id);
        let remove = UiAction::DeleteBookmark(bookmark.id);
        let more = UiAction::OpenBookmarkRowMenu(bookmark.id);
        let hovered = [&action, &check, &remove, &more]
            .into_iter()
            .any(|a| p.is_hovered(a));
        if selected || hovered {
            rows.quad(row, pal.surface_hover, 8.0);
        }
        let cols = TableColumns::new(row, row.height);
        rows.hit(row, action);
        checkbox(
            &mut rows,
            cols.check,
            if selected { "✓" } else { "" },
            check,
        );
        row_text(
            &mut rows,
            row,
            bookmark_label(bookmark),
            short_address(&bookmark.url),
            &french_date(bookmark.created_at_ms),
            Some(&extract_monogram(&bookmark.url, &bookmark.title)),
        );
        let width = cols.more.width / 2.0;
        let remove_rect = r(cols.more.x, row.y, width, row.height);
        let more_rect = r(cols.more.x + width, row.y, width, row.height);
        rows.icon_button(
            remove_rect,
            "×",
            if hovered {
                pal.text_primary
            } else {
                pal.text_muted
            },
            remove,
        );
        rows.icon_button(more_rect, "⋯", pal.text_secondary, more);
    }
    if let Some(slot) = drag.and_then(|drag| bookmark_slot(drag, &out.manager_bookmark_rects)) {
        draw_bookmark_slot(&mut rows, slot);
    }
    append_page_view(p, rows, clip);
}

fn row_text(
    p: &mut Painter,
    rc: Rect,
    name: &str,
    detail: &str,
    date: &str,
    monogram: Option<&str>,
) {
    let pal = p.pal;
    let col = TableColumns::new(rc, rc.height);
    let icon_w = if col.name.width >= 53.0 { 29.0 } else { 0.0 };
    if icon_w > 0.0 {
        if let Some(mono) = monogram {
            let icon = r(col.name.x, rc.y + (rc.height - 22.0) / 2.0, 22.0, 22.0);
            p.quad(icon, pal.surface_alt, 6.0);
            p.centered(icon, mono, 10.5, pal.text_primary, FontWeight::SemiBold);
        } else {
            folder_icon(p, r(col.name.x, rc.y, 22.0, rc.height), pal.text_secondary);
        }
    }
    let stacked = col.address.width == 0.0;
    let name = (
        r(
            col.name.x + icon_w,
            rc.y + if stacked { 1.0 } else { 0.0 },
            col.name.width - icon_w - 6.0,
            if stacked { 21.0 } else { rc.height },
        ),
        name,
    );
    p.text_ex(
        name.0,
        &fit_label(name.1, name.0.width, 13.0),
        13.0,
        pal.text_primary,
        FontWeight::SemiBold,
        TextAlign::Left,
    );
    let (detail_box, date_box) = if stacked {
        let date_width = if name.0.width >= 208.0 { 98.0 } else { 0.0 };
        (
            r(name.0.x, rc.y + 21.0, name.0.width - date_width, 18.0),
            r(
                name.0.x + name.0.width - date_width,
                rc.y + 21.0,
                date_width,
                18.0,
            ),
        )
    } else {
        (inset_x(col.address, 4.0), col.date)
    };
    p.label(
        detail_box,
        &fit_label(detail, detail_box.width, 12.0),
        12.0,
        pal.text_secondary,
    );
    p.label(date_box, date, 12.0, pal.text_secondary);
}

fn short_address(url: &str) -> &str {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    stripped
        .strip_prefix("www.")
        .unwrap_or(stripped)
        .trim_end_matches('/')
}

pub(crate) fn french_date(timestamp_ms: u64) -> String {
    if timestamp_ms == 0 {
        return "—".into();
    }
    const MONTHS: [&str; 12] = [
        "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.",
        "déc.",
    ];
    // Calendrier grégorien UTC, par cycles de 400 ans à partir du 1er mars.
    let days = (timestamp_ms / 86_400_000) as i64 + 719_468;
    let era = days / 146_097;
    let day_of_era = days % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = (march_month + 2) % 12;
    let year = year_of_era + era * 400 + i64::from(month < 2);
    format!("{day} {} {year}", MONTHS[month as usize])
}

fn draw_modal(p: &mut Painter, input: &RenderInput<'_>, rc: Rect) {
    let ui = input.ui;
    let pal = p.pal;
    let adding = ui.add_bookmark_modal_open;
    let (title, cancel, submit, desired_h) = if adding {
        (
            "Ajouter un favori",
            UiAction::CancelAddBookmarkModal,
            UiAction::SubmitAddBookmarkModal,
            253.0,
        )
    } else {
        (
            "Nouveau dossier",
            UiAction::CancelNewFolderModal,
            UiAction::SubmitNewFolderModal,
            184.0,
        )
    };
    let mut overlay = page_painter(p, input);
    overlay.quad(rc, Color::from_hex_alpha(0x000000, 0.43), 0.0);
    overlay.hit(rc, cancel.clone());
    let width = 428.0_f32.min(rc.width * 0.94);
    let height = rc.height.min(desired_h);
    let panel = r(
        rc.x + (rc.width - width) / 2.0,
        rc.y + (rc.height - height) / 2.0,
        width,
        height,
    );
    if height < 28.0 || width < 25.0 {
        p.append_as_overlay(overlay);
        return;
    }
    let mut form = page_painter(p, input);
    form.push_quad(
        Quad::rounded(
            panel.x,
            panel.y,
            panel.width,
            panel.height,
            pal.overlay_bg,
            13.0,
        )
        .with_border(pal.border, 1.0),
    );
    form.hit(panel, UiAction::NoOp);
    let inner = inset_x(panel, 22.0);
    let scale = height / desired_h;
    let heading = r(inner.x, panel.y + 9.0 * scale, inner.width, 36.0 * scale);
    form.text_ex(
        heading,
        &fit_label(title, heading.width, 18.0),
        18.0,
        pal.text_primary,
        FontWeight::Bold,
        TextAlign::Left,
    );
    let first_label = if adding { "Nom" } else { "Nom du dossier" };
    let fields = if adding {
        vec![
            (
                first_label,
                ui.add_bookmark_title.as_str(),
                "Nom du favori",
                ui.add_bookmark_field == 0,
                UiAction::FocusAddBookmarkField(0),
            ),
            (
                "Adresse",
                ui.add_bookmark_url.as_str(),
                "https://",
                ui.add_bookmark_field == 1,
                UiAction::FocusAddBookmarkField(1),
            ),
        ]
    } else {
        vec![(
            first_label,
            ui.new_folder_name.as_str(),
            "Nom du dossier",
            true,
            UiAction::NoOp,
        )]
    };
    for (i, (label, value, placeholder, focused, action)) in fields.into_iter().enumerate() {
        let y = panel.y + (51.0 + i as f32 * 68.0) * scale;
        form.label(
            r(inner.x, y, inner.width, 20.0 * scale),
            label,
            12.0,
            pal.text_secondary,
        );
        text_field(
            &mut form,
            r(inner.x, y + 22.0 * scale, inner.width, 34.0 * scale),
            value,
            placeholder,
            focused,
            action,
        );
    }
    let button_w = 94.0_f32.min(inner.width * 0.45);
    let gap = (inner.width - button_w * 2.0).min(8.0);
    let y = panel.y + (desired_h - 52.0) * scale;
    let submit_rc = r(inner.x + inner.width - button_w, y, button_w, 34.0 * scale);
    small_button(
        &mut form,
        r(submit_rc.x - gap - button_w, y, button_w, submit_rc.height),
        &fit_label("Annuler", button_w, 12.0),
        cancel,
    );
    let text = if adding { "Ajouter" } else { "Créer" };
    accent_button(
        &mut form,
        submit_rc,
        &fit_label(text, button_w, 12.5),
        submit,
    );
    append_page_view(&mut overlay, form, panel);
    p.append_as_overlay(overlay);
}
