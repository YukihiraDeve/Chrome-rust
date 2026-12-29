//! Arborescence, table et formulaires de la page imagine://bookmarks.

use std::collections::{HashMap, HashSet};

use imagine_core::{
    extract_monogram, Bookmark, BookmarkFolder, InternalPage, BOOKMARKS_BAR_FOLDER_ID,
    OTHER_BOOKMARKS_FOLDER_ID,
};
use imagine_engine::Rect;
use imagine_gpu::{FontWeight, TextAlign};

use crate::components::{self, ControlState};
use crate::dialog;
use crate::draw::{contains, r, Painter};
use crate::layout::{
    animated_bookmark_rect, bookmark_slot, draw_bookmark_slot, FrameOutput, RenderInput,
};
use crate::menu::{bookmark_action, bookmark_label, folder_icon, folder_name};
use crate::pages::{
    accent_button, append_page_view, bookmark_outline, find_shortcut, fit_label, inset_x,
    page_intersection, page_painter, search_field, search_key, small_button, split_page,
    FieldFocus, PAGE_NAV_BREAKPOINT,
};
use crate::state::{BookmarkDragSurface, HitBox, PlatformChrome, UiAction, UiState};
use crate::tokens::{MaxWidth, Radius, TypeScale};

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
                pal.accent_text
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
            TypeScale::CAPTION.size,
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
    let side = if view.width < 420.0 { 12.0 } else { 23.0 };
    let mut col = inset_x(view, side);
    if col.width > MaxWidth::WIDE {
        col.x += (col.width - MaxWidth::WIDE) * 0.5;
        col.width = MaxWidth::WIDE;
    }
    let tools_inline = col.width >= 665.0;
    let short_view = !tools_inline && view.height < 260.0;
    let header_h = if tools_inline {
        94.0
    } else if col.width >= 395.0 {
        if short_view {
            if model.path.len() > 1 {
                122.0
            } else {
                104.0
            }
        } else {
            135.0
        }
    } else if short_view {
        152.0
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
    let fixed_header = leading_h + 104.0 <= view.height;
    let avail_after_header = if fixed_header {
        (view.height - leading_h - menu_h).max(0.0)
    } else {
        (view.height - menu_h).max(0.0)
    };
    let empty_compact = model.row_count() == 0 && avail_after_header < 184.0;
    let list_h = if model.row_count() == 0 {
        if empty_compact {
            if model.searching {
                76.0
            } else {
                104.0
            }
        } else {
            192.0
        }
    } else {
        TABLE_HEADER_H + ROW_H * model.row_count() as f32 + 8.0
    };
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
        short_view,
    );
    if selected > 0 {
        draw_selection(
            p,
            r(col.x, top + header_h, col.width, banner_h - 8.0),
            selected,
        );
    }

    // L'en-tête ne compte parmi les cibles défilantes que s'il défile avec la liste.
    let mut targets = if fixed_header {
        Vec::new()
    } else {
        p.hits.clone()
    };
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
                (scroll_view.height - menu_h - list_h).max(0.0) / 2.0
            } else {
                0.0
            };
        draw_empty(
            &mut body,
            input.platform,
            r(list.x, empty_y, list.width, list.height),
            model,
            input.ui.bookmarks_search.trim(),
            empty_compact,
        );
        targets.extend(body.hits.iter().cloned());
    } else {
        let rows = draw_table(&mut body, input, list, model, scroll_view, out);
        // Les lignes affichées sont aussi dans `body` : leur version non découpée passe après.
        targets.extend(body.hits.iter().cloned());
        targets.extend(rows);
    }
    out.record_page_scroll(scroll_view, scroll_h, targets);
    append_page_view(p, body, scroll_view);
}

fn draw_header(
    p: &mut Painter,
    input: &RenderInput<'_>,
    rc: Rect,
    model: &BookmarkView<'_>,
    inline: bool,
    short_view: bool,
) {
    let pal = p.pal;
    let heading = inset_x(rc, 8.0);
    let has_crumbs = model.path.len() > 1;
    let crumb_y = rc.y + if short_view { 4.0 } else { 13.0 };
    let mut x = heading.x;
    for &id in &model.path[..model.path.len() - 1] {
        let label = format!("{} ›", model.tree.name(input, id));
        let width = (label.chars().count() as f32 * 6.3 + 6.0).min(heading.x + heading.width - x);
        if width < 18.0 {
            break;
        }
        let step = r(x, crumb_y, width, 19.0);
        p.label(
            step,
            &fit_label(&label, width, TypeScale::CAPTION.size),
            TypeScale::CAPTION.size,
            pal.text_secondary,
        );
        p.hit(step, UiAction::SelectBookmarkFolder(id));
        x += width;
    }

    let title_y = if short_view {
        rc.y + if has_crumbs { 22.0 } else { 6.0 }
    } else {
        rc.y + 33.0
    };
    let summary_y = title_y + if short_view { 27.0 } else { 31.0 };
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
    let title_size = if short_view { 19.5 } else { 22.0 };
    p.text_ex(
        r(heading.x, title_y, title_w, 31.0),
        &fit_label(title, title_w, title_size),
        title_size,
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
        r(heading.x, summary_y, title_w, 20.0),
        &fit_label(&summary, title_w, 12.0),
        12.0,
        pal.text_secondary,
    );

    let split_tools = !inline && rc.width < 395.0;
    let tools_w = if inline { 465.0 } else { heading.width };
    let tools_x = heading.x + heading.width - tools_w;
    let tools_y = if inline {
        rc.y + 45.0
    } else if short_view {
        summary_y + 24.0
    } else {
        rc.y + 91.0
    };
    let tool_h = if short_view { 32.0 } else { 34.0 };
    let more_w = 34.0_f32.min(tools_w / 4.0);
    let add_w = 140.0_f32.min((tools_w - more_w - 8.0).max(0.0));
    let search_w = if split_tools {
        tools_w
    } else {
        tools_w - add_w - more_w - 18.0
    };
    let search = r(tools_x, tools_y, search_w, tool_h);
    search_field(
        p,
        search,
        &input.ui.bookmarks_search,
        "Rechercher dans les favoris",
        FieldFocus::new(input.ui.bookmarks_search_focused, input.ui),
        find_shortcut(input.platform),
    );
    p.hit(search, UiAction::FocusBookmarksSearch);

    let add_x = heading.x + heading.width - add_w - more_w - 8.0;
    let action_y = if split_tools {
        tools_y + tool_h + 7.0
    } else {
        tools_y
    };
    let add = r(add_x, action_y, add_w, tool_h);
    accent_button(
        p,
        add,
        &fit_label("+ Ajouter un favori", add_w - 10.0, 12.5),
        UiAction::OpenAddBookmarkModal,
    );
    small_button(
        p,
        r(add.x + add.width + 8.0, action_y, more_w, tool_h),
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
    let open = match count {
        1 => "Ouvrir".to_string(),
        n => format!("Ouvrir les {n}"),
    };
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
            "Supprimer…",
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
            let indent = (depth as f32 * 14.0).min(inner.width / 3.0);
            let row = r(inner.x + indent, y, inner.width - indent, MENU_ROW_H);
            let action = UiAction::MoveSelectedBookmarksToFolder(id);
            if y + MENU_ROW_H <= clip.y || y >= clip.y + clip.height {
                p.hit(row, action);
                continue;
            }
            nav_row(
                p,
                row,
                model.tree.name(input, id),
                false,
                false,
                None,
                action,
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

fn draw_empty(
    p: &mut Painter,
    platform: PlatformChrome,
    rc: Rect,
    model: &BookmarkView<'_>,
    query: &str,
    compact: bool,
) {
    let pal = p.pal;
    let center = rc.x + rc.width / 2.0;
    let title_y = if compact {
        rc.y + 4.0
    } else {
        let icon_w = 52.0_f32.min(rc.width);
        let icon = r(center - icon_w / 2.0, rc.y + 4.0, icon_w, 52.0);
        p.quad(icon, pal.surface_alt, 26.0);
        if icon.width >= 14.0 {
            bookmark_outline(p, icon, pal.text_secondary);
        }
        rc.y + 67.0
    };
    let title = if model.searching {
        "Aucun résultat".into()
    } else {
        format!("Aucun favori dans « {} »", model.name)
    };
    let title_h = if compact { 24.0 } else { 28.0 };
    let title_size = if compact { 14.5 } else { 15.0 };
    p.centered(
        r(rc.x, title_y, rc.width, title_h),
        &fit_label(&title, rc.width, title_size),
        title_size,
        pal.text_primary,
        FontWeight::SemiBold,
    );
    if model.searching {
        let detail_y = title_y + if compact { 24.0 } else { 28.0 };
        let line1 = if query.is_empty() {
            "Aucun favori ni dossier ne correspond à votre recherche.".to_string()
        } else {
            format!("Aucun favori ni dossier ne correspond à « {query} ».")
        };
        let line2 = "Essayez un autre mot-clé ou sélectionnez un dossier.";
        p.centered(
            r(rc.x, detail_y, rc.width, 20.0),
            &fit_label(&line1, rc.width, 12.0),
            12.0,
            pal.text_secondary,
            FontWeight::Regular,
        );
        if detail_y + 38.0 <= rc.y + rc.height {
            p.centered(
                r(rc.x, detail_y + 18.0, rc.width, 20.0),
                &fit_label(line2, rc.width, 12.0),
                12.0,
                pal.text_secondary,
                FontWeight::Regular,
            );
        }
        return;
    }
    let shortcut = match platform {
        PlatformChrome::MacOs => "⌘D",
        PlatformChrome::Windows => "Ctrl+D",
    };
    let detail = format!("Ajoutez la page ouverte avec {shortcut}.");
    let detail_y = title_y + if compact { 23.0 } else { 27.0 };
    let detail_h = if compact { 22.0 } else { 30.0 };
    p.centered(
        r(rc.x, detail_y, rc.width, detail_h),
        &fit_label(&detail, rc.width, 12.0),
        12.0,
        pal.text_secondary,
        FontWeight::Regular,
    );
    let gap = 8.0_f32.min(rc.width / 12.0);
    let add_w = 158.0_f32.min((rc.width - gap) * 0.46);
    let import_w = 178.0_f32.min(rc.width - gap - add_w);
    let x = center - (add_w + gap + import_w) / 2.0;
    let btn_y = if compact {
        detail_y + 28.0
    } else {
        rc.y + 142.0
    };
    let btn_h = if compact { 32.0 } else { 34.0 };
    accent_button(
        p,
        r(x, btn_y, add_w, btn_h),
        "Ajouter un favori",
        UiAction::OpenAddBookmarkModal,
    );
    small_button(
        p,
        r(x + add_w + gap, btn_y, import_w, btn_h),
        "Importer des favoris",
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

    /// Boutons « Supprimer » et « ⋯ » d'une ligne de favori.
    fn row_buttons(&self, row: Rect) -> (Rect, Rect) {
        let width = self.more.width / 2.0;
        (
            r(self.more.x, row.y, width, row.height),
            r(self.more.x + width, row.y, width, row.height),
        )
    }
}

fn checkbox(p: &mut Painter, ui: &UiState, area: Rect, state: &str, action: UiAction) {
    let ctrl = ControlState::from_ui(ui, &action, false, false);
    if state == "−" {
        let pal = p.pal;
        let rect = r(
            area.x,
            area.y + (area.height - components::CHECKBOX_SIZE) * 0.5,
            components::CHECKBOX_SIZE,
            components::CHECKBOX_SIZE,
        );
        let fill = if ctrl.hovered || ctrl.pressed {
            pal.accent_bright
        } else {
            pal.accent
        };
        p.quad(rect, fill, Radius::SM);
        p.centered(
            rect,
            state,
            TypeScale::CAPTION.size,
            pal.on_accent,
            FontWeight::Bold,
        );
        p.hit(area, action);
    } else {
        components::checkbox(p, area, state == "✓", ctrl, None);
        p.hit(area, action);
    }
}

/// Ne dessine que les lignes visibles, et renvoie les cibles non découpées de toutes les lignes.
fn draw_table(
    p: &mut Painter,
    input: &RenderInput<'_>,
    rc: Rect,
    model: &BookmarkView<'_>,
    clip: Rect,
    out: &mut FrameOutput,
) -> Vec<HitBox> {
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
        checkbox(
            p,
            input.ui,
            head.check,
            state,
            UiAction::ToggleSelectAllBookmarks,
        );
    }
    for (col, label) in [
        (head.name, "Nom"),
        (head.address, "Adresse"),
        (head.date, "Ajouté le"),
    ] {
        p.label(col, label, TypeScale::CAPTION.size, pal.text_secondary);
    }
    let top = rc.y + TABLE_HEADER_H;
    let mut targets = Vec::with_capacity(model.folders.len() + 4 * model.bookmarks.len());
    p.separator_h(rc.x, top, rc.width);
    for (i, &id) in model.folders.iter().enumerate() {
        let row = r(rc.x, top + i as f32 * ROW_H + 1.0, rc.width, ROW_H - 2.0);
        targets.push(HitBox {
            rect: row,
            action: UiAction::SelectBookmarkFolder(id),
        });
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
    for (bookmark, &(_, row)) in model.bookmarks.iter().zip(positions.iter()) {
        let cols = TableColumns::new(row, row.height);
        let (remove, more) = cols.row_buttons(row);
        targets.extend(
            [
                (row, bookmark_action(bookmark)),
                (cols.check, UiAction::ToggleSelectBookmark(bookmark.id)),
                (remove, UiAction::DeleteBookmark(bookmark.id)),
                (more, UiAction::OpenBookmarkRowMenu(bookmark.id)),
            ]
            .map(|(rect, action)| HitBox { rect, action }),
        );
    }
    if clip.width == 0.0 || clip.height == 0.0 {
        return targets;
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
            input.ui,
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
        let (remove_rect, more_rect) = cols.row_buttons(row);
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
    targets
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
            p.centered(
                icon,
                mono,
                TypeScale::CAPTION.size,
                pal.text_primary,
                FontWeight::SemiBold,
            );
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
    let form = if ui.add_bookmark_modal_open {
        let field = |i: u8, label, placeholder, value| {
            let active = ui.add_bookmark_field == i
                && ui
                    .focused_action
                    .as_ref()
                    .is_none_or(|a| matches!(a, UiAction::FocusAddBookmarkField(_)));
            dialog::FormField {
                label,
                placeholder,
                value,
                focus: FieldFocus::new(active, ui),
                action: UiAction::FocusAddBookmarkField(i),
            }
        };
        dialog::Form {
            title: "Ajouter un favori",
            fields: vec![
                field(0, "Nom", "Nom du favori", ui.add_bookmark_title.as_str()),
                field(1, "Adresse", "https://", ui.add_bookmark_url.as_str()),
            ],
            cancel: UiAction::CancelAddBookmarkModal,
            submit: ("Ajouter", UiAction::SubmitAddBookmarkModal),
        }
    } else {
        let active = ui
            .focused_action
            .as_ref()
            .is_none_or(|a| *a == UiAction::FocusNewFolderField);
        dialog::Form {
            title: "Nouveau dossier",
            fields: vec![dialog::FormField {
                label: "Nom du dossier",
                placeholder: "Nom du dossier",
                value: &ui.new_folder_name,
                focus: FieldFocus::new(active, ui),
                action: UiAction::FocusNewFolderField,
            }],
            cancel: UiAction::CancelNewFolderModal,
            submit: ("Créer", UiAction::SubmitNewFolderModal),
        }
    };
    dialog::draw_form(p, rc, form, ui.motion.dialog);
}

#[cfg(test)]
mod mission_c_tests {
    use imagine_core::{
        Bookmark, BookmarksBarMode, BrowserState, InternalPage, LayoutMode, MemoryPressure,
        ResolvedTheme, BOOKMARKS_BAR_FOLDER_ID,
    };
    use imagine_platform::MemorySnapshot;

    use crate::layout::{build_frame, PageData, RenderInput};
    use crate::state::{PlatformChrome, UiAction, UiState};

    fn render_bookmarks(
        ui: &UiState,
        data: PageData<'_>,
        width: f32,
        height: f32,
    ) -> crate::layout::FrameOutput {
        let mut b = BrowserState::new_with_defaults(0);
        b.settings.layout = LayoutMode::Horizontal;
        b.settings.classic_tabs_autohide = false;
        b.settings.bookmarks_bar_mode = BookmarksBarMode::Always;
        b.navigate_active(InternalPage::Bookmarks.url(), 1);
        build_frame(&RenderInput {
            browser: &b,
            ui,
            theme: ResolvedTheme::Light,
            chrome_translucent_effective: false,
            platform: PlatformChrome::MacOs,
            memory: MemorySnapshot {
                app_bytes: 0,
                web_subprocesses_bytes: 0,
                total_bytes: 0,
                subprocess_count: 0,
                pressure: MemoryPressure::Normal,
                metric_name: "test",
            },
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

    #[test]
    fn empty_folder_and_failed_search_are_distinct_and_clickable_at_480x400() {
        for (w, h) in [(480.0, 400.0), (1280.0, 800.0)] {
            // Dossier vide : boutons Ajouter et Importer directement visibles et cliquables.
            let empty_f = render_bookmarks(&UiState::default(), PageData::default(), w, h);
            assert!(
                empty_f
                    .main_list
                    .texts
                    .iter()
                    .any(|t| t.text.contains("Aucun favori dans")),
                "titre dossier vide absent à {w}x{h}"
            );
            for action in [
                UiAction::OpenAddBookmarkModal,
                UiAction::OpenInternalPage(InternalPage::Import),
                UiAction::FocusBookmarksSearch,
            ] {
                let hit = empty_f
                    .hit_boxes
                    .iter()
                    .rev()
                    .find(|hb| hb.action == action)
                    .unwrap_or_else(|| panic!("{action:?} absent à {w}x{h}"));
                let cx = hit.rect.x + hit.rect.width * 0.5;
                let cy = hit.rect.y + hit.rect.height * 0.5;
                assert_eq!(
                    empty_f.hit_test_main(cx, cy),
                    Some(action.clone()),
                    "clic {action:?} à {w}x{h}"
                );
            }

            // Recherche infructueuse : message distinct + indication utile en français.
            let items = [Bookmark {
                id: 1,
                url: "https://doc.rust-lang.org/".into(),
                title: "Documentation Rust".into(),
                folder: String::new(),
                folder_id: BOOKMARKS_BAR_FOLDER_ID,
                created_at_ms: 1,
                position: 0,
            }];
            let ui = UiState {
                bookmarks_search: "python".into(),
                bookmarks_search_focused: true,
                ..UiState::default()
            };
            let miss_f = render_bookmarks(
                &ui,
                PageData {
                    bookmarks: &items,
                    ..PageData::default()
                },
                w,
                h,
            );
            let texts: Vec<&str> = miss_f
                .main_list
                .texts
                .iter()
                .map(|t| t.text.as_str())
                .collect();
            assert!(texts.iter().any(|t| t.contains("Aucun résultat")));
            assert!(
                texts
                    .iter()
                    .any(|t| t.contains("ne correspond") || t.contains("mot-clé")),
                "indication utile absente pour recherche infructueuse à {w}x{h}: {texts:?}"
            );
            assert!(!texts.iter().any(|t| t.contains("Aucun favori dans")));
        }
    }
}
