//! Seuils et géométrie des gestes de glisser-déposer.

use std::collections::HashMap;

use imagine_core::{Bookmark, BrowserState, SplitEdge, TabId, BOOKMARKS_BAR_FOLDER_ID};
use imagine_engine::Rect;
use imagine_ui::layout::BOOKMARK_BAR_GAP;
use imagine_ui::tokens::{damped_spring_step, SPRING_RATE};
use imagine_ui::{
    BookmarkDragPreview, BookmarkDragSurface, FrameOutput, PlatformChrome, BOOKMARK_MANAGER_ROW_H,
};
use winit::dpi::{LogicalPosition, PhysicalPosition, PhysicalSize, Position};
use winit::window::Window;

pub const DETACH_MARGIN: f32 = 32.0;
pub const TOP_DETACH_MARGIN: f32 = 56.0;
pub const HORIZONTAL_REORDER_TOP_SLACK: f32 = 24.0;

/// Politique : un glisser sur l'unique onglet déplace-t-il la fenêtre entière ?
/// Windows uniquement ; sur macOS seul le fond libre de la barre déplace la fenêtre.
/// Alt reste réservé au glisser d'URL.
pub(super) fn promotes_single_tab_to_window_drag(
    platform: PlatformChrome,
    tab_count: usize,
    alt: bool,
) -> bool {
    platform == PlatformChrome::Windows && tab_count == 1 && !alt
}

pub(super) enum DragKind {
    Tab(TabId),
    UrlBadge {
        url: String,
        title: String,
    },
    Bookmark {
        preview: BookmarkDragPreview,
        tab: Option<TabId>,
    },
}

pub(super) struct PointerDrag {
    pub window_key: u32,
    pub kind: DragKind,
    start: (f32, f32),
    pub moved: bool,
    pub cancelled: bool,
    pub split_partner: Option<TabId>,
    pub source_active_tab: Option<TabId>,
    pub live_detached: Option<LiveDetachedWindow>,
    last_tab_cursor: Option<ScreenPoint>,
}

impl PointerDrag {
    pub fn new(window_key: u32, start: (f32, f32), kind: DragKind) -> Self {
        Self {
            window_key,
            kind,
            start,
            moved: false,
            cancelled: false,
            split_partner: None,
            source_active_tab: None,
            live_detached: None,
            last_tab_cursor: None,
        }
    }

    pub fn start(&self) -> (f32, f32) {
        self.start
    }

    pub fn update_distance(&mut self, point: (f32, f32)) {
        let distance = (point.0 - self.start.0).hypot(point.1 - self.start.1);
        self.moved |= match self.kind {
            DragKind::Tab(_) => distance >= 8.0,
            DragKind::UrlBadge { .. } => distance >= 6.0,
            DragKind::Bookmark { .. } => distance > 6.0,
        };
    }

    pub fn record_cursor(&mut self, screen: ScreenPoint) -> bool {
        if !matches!(self.kind, DragKind::Tab(_)) {
            return true;
        }
        // AppKit et winit peuvent arrondir différemment le même point global.
        if self.last_tab_cursor.is_some_and(|last| {
            (last.x - screen.x).abs() < 1.0 / 64.0 && (last.y - screen.y).abs() < 1.0 / 64.0
        }) {
            return false;
        }
        self.last_tab_cursor = Some(screen);
        true
    }
}

pub(super) struct LiveDetachedWindow {
    pub window_key: u32,
    pub reattach_origin: Option<(u32, usize)>,
    pub initial_pos: ScreenPoint,
    pub cursor: ScreenPoint,
    pub current_pos: ScreenPoint,
    pub target_pos: ScreenPoint,
    pub grab_offset: (f64, f64),
    pub last_applied_pos: PhysicalPosition<i32>,
}

impl LiveDetachedWindow {
    pub fn for_single_tab_window(
        window_key: u32,
        initial_pos: ScreenPoint,
        outer: PhysicalPosition<i32>,
        cursor: ScreenPoint,
        grab_offset: (f64, f64),
    ) -> Self {
        Self {
            window_key,
            reattach_origin: None,
            initial_pos,
            cursor,
            current_pos: initial_pos,
            target_pos: cursor.minus(grab_offset),
            grab_offset,
            last_applied_pos: outer,
        }
    }

    pub fn follow(&mut self, cursor: ScreenPoint) {
        self.cursor = cursor;
        self.target_pos = cursor.minus(self.grab_offset);
    }

    pub fn cancel(&mut self) -> Option<(u32, usize)> {
        if self.reattach_origin.is_some() {
            self.follow(self.cursor);
        } else {
            self.target_pos = self.initial_pos;
        }
        self.reattach_origin
    }

    pub fn apply_position(
        &mut self,
        position: PhysicalPosition<i32>,
        set_outer_position: impl FnOnce(PhysicalPosition<i32>),
    ) {
        if position != self.last_applied_pos {
            set_outer_position(position);
            self.last_applied_pos = position;
            self.current_pos = self.target_pos;
        }
    }
}

pub(super) fn contains(rect: Rect, (x, y): (f32, f32)) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TabDrop {
    Reorder(usize),
    Transfer { window_key: u32, index: usize },
    Split(SplitEdge),
    Detach,
    External,
}

pub(super) fn classify_tab_drop(
    (width, height): (f32, f32),
    content: Option<Rect>,
    tab_row_bottom: f32,
    reorder: Option<usize>,
    (x, y): (f32, f32),
) -> Option<TabDrop> {
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    if let Some(index) = reorder {
        return Some(TabDrop::Reorder(index));
    }
    if x < -DETACH_MARGIN
        || x > width + DETACH_MARGIN
        || y < -TOP_DETACH_MARGIN
        || y > height + DETACH_MARGIN
    {
        return Some(TabDrop::Detach);
    }
    if y < tab_row_bottom {
        return None;
    }
    let content = content.filter(|rect| rect.width > 0.0 && rect.height > 0.0)?;
    let x = (x - content.x).max(0.0).min(content.width);
    let y = (y - content.y).max(0.0).min(content.height);
    let edge = if x <= content.width * 0.32 {
        SplitEdge::Left
    } else if x >= content.width * 0.68 {
        SplitEdge::Right
    } else if y >= content.height * 0.70 {
        SplitEdge::Bottom
    } else {
        return None;
    };
    Some(TabDrop::Split(edge))
}

pub(super) fn split_partner(browser: &BrowserState, tab: TabId) -> Option<TabId> {
    let eligible = |id| {
        id != tab
            && browser
                .split_group_for_tab(id)
                .is_none_or(|group| group.panes.len() < 4 && !group.panes.contains(&tab))
    };
    if let Some(active) = browser.active_tab.filter(|&active| active != tab) {
        return Some(active);
    }
    let index = browser.tabs.iter().position(|meta| meta.id == tab)?;
    browser
        .tabs
        .iter()
        .enumerate()
        .filter(|(_, meta)| eligible(meta.id))
        .min_by_key(|(i, _)| i.abs_diff(index))
        .map(|(_, meta)| meta.id)
}

/// Renvoie l'index dans la liste complète, en excluant l'onglet déplacé lors d'un réordonnancement.
pub(super) fn drop_index(
    browser: &BrowserState,
    visible: &[(TabId, Rect)],
    point: (f32, f32),
    vertical: bool,
    dragged: Option<TabId>,
) -> usize {
    let source_index = dragged.and_then(|id| browser.tabs.iter().position(|tab| tab.id == id));
    let after_removal =
        |index| index - usize::from(source_index.is_some_and(|source| source < index));
    let mut slot = None;
    for &(id, rect) in visible {
        if Some(id) == dragged {
            continue;
        }
        let Some(index) = browser.tabs.iter().position(|tab| tab.id == id) else {
            continue;
        };
        let (axis, midpoint) = if vertical {
            (point.1, rect.y + rect.height / 2.0)
        } else {
            (point.0, rect.x + rect.width / 2.0)
        };
        if axis < midpoint {
            return after_removal(index);
        }
        slot = Some(after_removal(index + 1));
    }
    slot.or(source_index).unwrap_or(browser.tabs.len())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BookmarkDrop {
    Between(usize),
    Folder(i64),
}

pub(super) struct BookmarkDropArea<'a> {
    pub rows: &'a [(i64, Rect)],
    folders: [&'a [(i64, Rect)]; 2],
    bounds: Rect,
}

impl<'a> BookmarkDropArea<'a> {
    pub fn new(frame: &'a FrameOutput, surface: BookmarkDragSurface) -> Self {
        match surface {
            BookmarkDragSurface::Bar => Self {
                rows: &frame.bookmark_bar_rects,
                folders: [
                    &frame.bookmark_bar_folder_rects,
                    &frame.manager_folder_rects,
                ],
                bounds: frame.bookmark_bar_drop_rect,
            },
            BookmarkDragSurface::Manager => Self {
                rows: &frame.manager_bookmark_rects,
                folders: [
                    &frame.manager_folder_rects,
                    &frame.bookmark_bar_folder_rects,
                ],
                bounds: frame.manager_bookmark_drop_rect,
            },
        }
    }

    pub fn target(&self, preview: &BookmarkDragPreview) -> Option<BookmarkDrop> {
        if let Some((id, _)) = self
            .folders
            .into_iter()
            .flatten()
            .find(|(_, rect)| contains(*rect, preview.cursor))
        {
            return Some(BookmarkDrop::Folder(*id));
        }
        if !contains(self.bounds, preview.cursor) {
            return None;
        }
        let before = self
            .rows
            .iter()
            .filter(|(id, _)| *id != preview.bookmark_id)
            .take_while(|(_, rect)| match preview.surface {
                BookmarkDragSurface::Bar => preview.cursor.0 >= rect.x + rect.width * 0.5,
                BookmarkDragSurface::Manager => preview.cursor.1 >= rect.y + rect.height * 0.5,
            })
            .count();
        Some(BookmarkDrop::Between(before))
    }
}

pub(super) fn bookmark_folder_id(bookmark: &Bookmark) -> i64 {
    if bookmark.folder_id > 0 {
        bookmark.folder_id
    } else {
        BOOKMARKS_BAR_FOLDER_ID
    }
}

/// Traduit une case visible en index dans le dossier complet, après le retrait du favori.
/// Une recherche ou le débordement de la barre peuvent masquer des favoris entre deux cases.
pub(super) fn bookmark_storage_index(
    bookmarks: &[Bookmark],
    rows: &[(i64, Rect)],
    dragged: i64,
    target: usize,
) -> Option<(i64, usize)> {
    let source = bookmarks.iter().find(|b| b.id == dragged)?;
    let folder = bookmark_folder_id(source);
    let from = rows.iter().position(|(id, _)| *id == dragged)?;
    let siblings = || bookmarks.iter().filter(|b| bookmark_folder_id(b) == folder);
    if from == target {
        return siblings()
            .position(|b| b.id == dragged)
            .map(|index| (folder, index));
    }
    let position = |id| {
        siblings()
            .filter(|b| b.id != dragged)
            .position(|b| b.id == id)
    };
    let neighbor = |index: usize| {
        rows.get(index + usize::from(index >= from))
            .map(|(id, _)| *id)
    };
    let index = neighbor(target).and_then(position).or_else(|| {
        target
            .checked_sub(1)
            .and_then(neighbor)
            .and_then(position)
            .map(|index| index + 1)
    })?;
    Some((folder, index))
}

pub(super) fn bookmark_drag_offsets(
    rows: &[(i64, Rect)],
    preview: &BookmarkDragPreview,
    target: Option<BookmarkDrop>,
) -> HashMap<i64, (f32, f32)> {
    let Some(from) = rows.iter().position(|(id, _)| *id == preview.bookmark_id) else {
        return HashMap::new();
    };
    let (range, direction) = match target {
        Some(BookmarkDrop::Between(to)) if to < from => (to..from, 1.0),
        Some(BookmarkDrop::Between(to)) => (from + 1..to + 1, -1.0),
        Some(BookmarkDrop::Folder(_)) => (from + 1..rows.len(), -1.0),
        None => return HashMap::new(),
    };
    let offset = match preview.surface {
        BookmarkDragSurface::Bar => (direction * (rows[from].1.width + BOOKMARK_BAR_GAP), 0.0),
        BookmarkDragSurface::Manager => (0.0, direction * BOOKMARK_MANAGER_ROW_H),
    };
    rows[range].iter().map(|(id, _)| (*id, offset)).collect()
}

pub(super) fn advance_bookmark_offsets(
    offsets: &mut HashMap<i64, (f32, f32)>,
    targets: &HashMap<i64, (f32, f32)>,
    dt: f32,
    reduced_motion: bool,
) {
    if reduced_motion {
        offsets.clear();
        for (&id, &target) in targets {
            if target != (0.0, 0.0) {
                offsets.insert(id, target);
            }
        }
        return;
    }
    for &id in targets.keys() {
        offsets.entry(id).or_default();
    }
    offsets.retain(|id, offset| {
        let target = targets.get(id).copied().unwrap_or_default();
        offset.0 = damped_spring_step(offset.0, target.0, SPRING_RATE, dt);
        offset.1 = damped_spring_step(offset.1, target.1, SPRING_RATE, dt);
        if (target.0 - offset.0).hypot(target.1 - offset.1) < 0.4 {
            *offset = target;
        }
        *offset != (0.0, 0.0)
    });
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ScreenPoint {
    x: f64,
    y: f64,
}

fn desktop_scale(window: &Window) -> f64 {
    // AppKit expose des points globaux, Win32 des pixels globaux.
    if cfg!(target_os = "macos") {
        window.scale_factor()
    } else {
        1.0
    }
}

impl ScreenPoint {
    pub fn from_global((x, y): (f64, f64)) -> Self {
        Self { x, y }
    }

    pub fn from_outer_position(position: PhysicalPosition<i32>, window: &Window) -> Self {
        Self::from_physical_position_at_scale(position, desktop_scale(window))
    }

    fn from_physical_position_at_scale(position: PhysicalPosition<i32>, scale: f64) -> Self {
        Self::from_global((f64::from(position.x) / scale, f64::from(position.y) / scale))
    }

    pub fn minus(self, (x, y): (f64, f64)) -> Self {
        Self {
            x: self.x - x,
            y: self.y - y,
        }
    }

    pub fn below(self, edge: Self) -> Self {
        Self {
            y: self.y.max(edge.y),
            ..self
        }
    }

    pub fn right_of(self, edge: Self) -> Self {
        Self {
            x: self.x.max(edge.x),
            ..self
        }
    }

    pub fn physical_position(self, window: &Window) -> PhysicalPosition<i32> {
        self.physical_position_at_scale(desktop_scale(window))
    }

    fn physical_position_at_scale(self, scale: f64) -> PhysicalPosition<i32> {
        PhysicalPosition::new(
            (self.x * scale).round() as i32,
            (self.y * scale).round() as i32,
        )
    }

    pub fn window_position(self) -> Position {
        if cfg!(target_os = "macos") {
            LogicalPosition::new(self.x, self.y).into()
        } else {
            PhysicalPosition::new(self.x.round() as i32, self.y.round() as i32).into()
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct WindowBounds {
    origin: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    scale: f64,
    desktop_scale: f64,
}

impl WindowBounds {
    pub fn of(window: &Window) -> Option<Self> {
        let scale = window.scale_factor();
        Some(Self {
            origin: window.inner_position().ok()?,
            size: window.inner_size(),
            scale,
            desktop_scale: desktop_scale(window),
        })
    }

    pub fn grab_offset(self, outer: PhysicalPosition<i32>, (x, y): (f32, f32)) -> (f64, f64) {
        let global = self.screen_from_logical((x, y));
        let outer = ScreenPoint::from_physical_position_at_scale(outer, self.desktop_scale);
        (global.x - outer.x, global.y - outer.y)
    }

    pub fn screen_from_logical(self, (x, y): (f32, f32)) -> ScreenPoint {
        self.screen(LogicalPosition::new(f64::from(x), f64::from(y)).to_physical(self.scale))
    }

    pub fn screen(self, local: PhysicalPosition<f64>) -> ScreenPoint {
        ScreenPoint {
            x: (f64::from(self.origin.x) + local.x) / self.desktop_scale,
            y: (f64::from(self.origin.y) + local.y) / self.desktop_scale,
        }
    }

    fn local_physical(self, screen: ScreenPoint) -> PhysicalPosition<f64> {
        PhysicalPosition::new(
            screen.x * self.desktop_scale - f64::from(self.origin.x),
            screen.y * self.desktop_scale - f64::from(self.origin.y),
        )
    }

    pub fn local(self, screen: ScreenPoint) -> (f32, f32) {
        let p = self.local_physical(screen).to_logical::<f32>(self.scale);
        (p.x, p.y)
    }

    pub fn logical_size(self) -> (f32, f32) {
        let size = self.size.to_logical::<f32>(self.scale);
        (size.width, size.height)
    }

    pub fn hit(self, screen: ScreenPoint) -> bool {
        let p = self.local_physical(screen);
        p.x >= 0.0
            && p.x < f64::from(self.size.width)
            && p.y >= 0.0
            && p.y < f64::from(self.size.height)
    }
}

/// Les fenêtres sont fournies de l'avant vers l'arrière.
pub(super) fn hit_window(
    front_to_back: impl IntoIterator<Item = (u32, WindowBounds)>,
    point: ScreenPoint,
) -> Option<(u32, (f32, f32))> {
    front_to_back
        .into_iter()
        .find(|(_, bounds)| bounds.hit(point))
        .map(|(key, bounds)| (key, bounds.local(point)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn bookmark_targets_and_offsets_work_in_both_directions_and_settle() {
        let bar_rows = [
            (1, rect(36.0, 2.0, 40.0, 24.0)),
            (2, rect(80.0, 2.0, 56.0, 24.0)),
            (3, rect(140.0, 2.0, 64.0, 24.0)),
        ];
        let manager_rows = [
            (1, rect(36.0, 2.0, 180.0, 41.0)),
            (2, rect(36.0, 45.0, 180.0, 41.0)),
            (3, rect(36.0, 88.0, 180.0, 41.0)),
        ];
        let folders = [(9, rect(0.0, 0.0, 34.0, 34.0))];
        for (surface, rows, end, forward, backward) in [
            (
                BookmarkDragSurface::Bar,
                &bar_rows,
                (190.0, 14.0),
                (-44.0, 0.0),
                (68.0, 0.0),
            ),
            (
                BookmarkDragSurface::Manager,
                &manager_rows,
                (60.0, 118.0),
                (0.0, -43.0),
                (0.0, 43.0),
            ),
        ] {
            let area = BookmarkDropArea {
                rows,
                folders: [&folders, &[]],
                bounds: rect(36.0, 2.0, 180.0, 130.0),
            };
            let mut preview = BookmarkDragPreview {
                bookmark_id: 1,
                label: "A".into(),
                monogram: "A".into(),
                surface,
                cursor: end,
                grab_offset: (0.0, 0.0),
                size: (rows[0].1.width, rows[0].1.height),
                target_index: None,
                target_folder_drop: None,
            };
            let target = area.target(&preview);
            assert_eq!(target, Some(BookmarkDrop::Between(2)));
            let targets = bookmark_drag_offsets(rows, &preview, target);
            assert_eq!(targets, [(2, forward), (3, forward)].into());
            let mut offsets = HashMap::new();
            advance_bookmark_offsets(&mut offsets, &targets, 0.016, false);
            let one_frame = offsets[&2];
            assert!(one_frame.0.hypot(one_frame.1) > 0.0);
            assert!(one_frame.0.hypot(one_frame.1) < forward.0.hypot(forward.1));
            for _ in 0..60 {
                advance_bookmark_offsets(&mut offsets, &targets, 0.016, false);
            }
            assert_eq!(offsets, targets);
            for _ in 0..60 {
                advance_bookmark_offsets(&mut offsets, &HashMap::new(), 0.016, false);
            }
            assert!(offsets.is_empty());

            // En mouvement réduit, le glisser-déposer des favoris passe en 0 ms.
            advance_bookmark_offsets(&mut offsets, &targets, 0.016, true);
            assert_eq!(offsets, targets);
            advance_bookmark_offsets(&mut offsets, &HashMap::new(), 0.016, true);
            assert!(offsets.is_empty());

            preview.bookmark_id = 3;
            preview.cursor = (40.0, 10.0);
            let target = area.target(&preview);
            assert_eq!(target, Some(BookmarkDrop::Between(0)));
            assert_eq!(
                bookmark_drag_offsets(rows, &preview, target),
                [(1, backward), (2, backward)].into()
            );
            preview.bookmark_id = 1;
            preview.cursor = (10.0, 10.0);
            let target = area.target(&preview);
            assert_eq!(target, Some(BookmarkDrop::Folder(9)));
            assert_eq!(bookmark_drag_offsets(rows, &preview, target), targets);
            preview.cursor = (220.0, 14.0);
            assert_eq!(area.target(&preview), None);

            let mut drag =
                PointerDrag::new(1, (0.0, 0.0), DragKind::Bookmark { preview, tab: None });
            drag.update_distance((6.0, 0.0));
            assert!(!drag.moved);
            drag.update_distance((6.1, 0.0));
            assert!(drag.moved);
        }
    }

    #[test]
    fn bookmark_target_indices_include_entries_hidden_by_search_or_overflow() {
        let bookmarks: Vec<_> = (1..=5)
            .map(|id| Bookmark {
                id,
                url: format!("https://example.org/{id}"),
                title: id.to_string(),
                folder: String::new(),
                folder_id: if id == 5 { 9 } else { BOOKMARKS_BAR_FOLDER_ID },
                created_at_ms: 0,
                position: id - 1,
            })
            .collect();
        let rows = [1, 3, 5].map(|id| (id, rect(0.0, 0.0, 40.0, 24.0)));
        assert_eq!(
            bookmark_storage_index(&bookmarks, &rows, 1, 1),
            Some((BOOKMARKS_BAR_FOLDER_ID, 2))
        );
        assert_eq!(
            bookmark_storage_index(&bookmarks, &rows, 3, 0),
            Some((BOOKMARKS_BAR_FOLDER_ID, 0))
        );
        assert_eq!(
            bookmark_storage_index(&bookmarks, &rows, 3, 1),
            Some((BOOKMARKS_BAR_FOLDER_ID, 2))
        );
        assert_eq!(bookmark_storage_index(&bookmarks, &rows, 3, 2), None);
    }

    #[test]
    fn reordering_uses_neighbor_midpoints_with_no_oscillation_before_redraw() {
        let mut b = BrowserState::with_id_base(1, 0);
        let first = b.active_tab.unwrap();
        let second = b.open_new_tab(0);
        let third = b.open_new_tab(0);
        let tabs = [
            (first, rect(0.0, 0.0, 100.0, 28.0)),
            (second, rect(100.0, 0.0, 100.0, 28.0)),
            (third, rect(200.0, 0.0, 100.0, 28.0)),
        ];
        let index =
            |browser: &BrowserState, x| drop_index(browser, &tabs, (x, 14.0), false, Some(first));
        assert_eq!(index(&b, 149.0), 0);
        assert_eq!(index(&b, 150.0), 1);
        assert!(b.move_tab(first, 1));
        assert_eq!(index(&b, 151.0), 1);
        assert_eq!(index(&b, 251.0), 2);
    }

    #[test]
    fn drops_into_vertical_list_with_hidden_tabs() {
        let mut b = BrowserState::with_id_base(1, 0);
        let second = b.open_new_tab(0);
        let third = b.open_new_tab(0);
        b.open_new_tab(0);
        let visible = [
            (second, rect(10.0, 100.0, 220.0, 34.0)),
            (third, rect(10.0, 138.0, 220.0, 34.0)),
        ];
        assert_eq!(drop_index(&b, &visible, (600.0, 103.0), true, None), 1);
        assert_eq!(drop_index(&b, &visible, (600.0, 140.0), true, None), 2);
        assert_eq!(drop_index(&b, &visible, (600.0, 185.0), true, None), 3);
        assert_eq!(drop_index(&b, &[], (0.0, 0.0), true, None), 4);
    }

    #[test]
    fn screen_hit_tests_use_the_frontmost_window_and_its_scale() {
        let front = WindowBounds {
            origin: PhysicalPosition::new(-200, 30),
            size: PhysicalSize::new(200, 120),
            scale: 2.0,
            desktop_scale: 1.0,
        };
        let back = WindowBounds {
            origin: PhysicalPosition::new(-100, 40),
            size: PhysicalSize::new(220, 180),
            scale: 1.0,
            desktop_scale: 1.0,
        };
        let windows = [(2, front), (1, back)];
        let point = back.screen(PhysicalPosition::new(50.0, 10.0));
        assert_eq!(hit_window(windows, point), Some((2, (75.0, 10.0))));
        assert_eq!(
            hit_window(windows, ScreenPoint { x: 0.0, y: 60.0 }),
            Some((1, (100.0, 20.0)))
        );
        assert_eq!(
            hit_window(
                windows,
                ScreenPoint {
                    x: -200.0,
                    y: 150.0
                }
            ),
            None
        );
    }

    #[test]
    fn appkit_normalizes_global_coordinates_across_different_display_scales() {
        let retina = WindowBounds {
            origin: PhysicalPosition::new(2000, 100),
            size: PhysicalSize::new(800, 600),
            scale: 2.0,
            desktop_scale: 2.0,
        };
        let standard = WindowBounds {
            origin: PhysicalPosition::new(1400, 100),
            size: PhysicalSize::new(400, 300),
            scale: 1.0,
            desktop_scale: 1.0,
        };
        let point = retina.screen(PhysicalPosition::new(860.0, 144.0));
        assert_eq!(
            hit_window([(1, retina), (2, standard)], point),
            Some((2, (30.0, 22.0)))
        );
    }

    #[test]
    fn live_window_follows_the_cursor_and_only_applies_distinct_physical_positions() {
        let grab_offset = (20.0, 12.0);
        let cursor = ScreenPoint { x: 100.0, y: 80.0 };
        let initial = cursor.minus(grab_offset);
        let mut live = LiveDetachedWindow {
            window_key: 2,
            reattach_origin: Some((1, 0)),
            initial_pos: initial,
            cursor,
            current_pos: initial,
            target_pos: initial,
            grab_offset,
            last_applied_pos: PhysicalPosition::new(160, 136),
        };
        let mut positions = Vec::new();
        let mut apply = |live: &mut LiveDetachedWindow| {
            let position = live.target_pos.physical_position_at_scale(2.0);
            live.apply_position(position, |position| positions.push(position));
        };

        let cursor = ScreenPoint { x: 124.0, y: 90.0 };
        live.follow(cursor);
        assert_eq!(live.cursor, cursor);
        apply(&mut live);
        assert_eq!(live.current_pos, ScreenPoint { x: 104.0, y: 78.0 });
        assert_eq!(live.last_applied_pos, PhysicalPosition::new(208, 156));

        live.follow(ScreenPoint {
            x: 124.125,
            y: 90.125,
        });
        apply(&mut live);
        assert_eq!(live.current_pos, ScreenPoint { x: 104.0, y: 78.0 });

        let edge = ScreenPoint { x: 116.0, y: 96.0 };
        live.target_pos = live.target_pos.below(edge);
        apply(&mut live);
        assert_eq!(
            live.current_pos,
            ScreenPoint {
                x: 104.125,
                y: 96.0
            }
        );

        live.follow(cursor);
        live.target_pos = live.target_pos.right_of(edge);
        apply(&mut live);
        assert_eq!(live.current_pos, ScreenPoint { x: 116.0, y: 78.0 });

        live.follow(cursor);
        apply(&mut live);
        assert_eq!(live.current_pos, ScreenPoint { x: 104.0, y: 78.0 });
        assert_eq!(
            positions,
            [
                PhysicalPosition::new(208, 156),
                PhysicalPosition::new(208, 192),
                PhysicalPosition::new(232, 156),
                PhysicalPosition::new(208, 156),
            ]
        );

        live.target_pos = live.target_pos.below(edge);
        assert_eq!(live.cancel(), Some((1, 0)));
        assert_eq!(live.target_pos, cursor.minus(grab_offset));
    }

    #[test]
    fn only_windows_promotes_a_lone_tab_drag_to_a_window_drag() {
        use imagine_ui::PlatformChrome::{MacOs, Windows};
        // macOS : seul le fond libre de la barre déplace la fenêtre, jamais l'onglet unique.
        assert!(!promotes_single_tab_to_window_drag(MacOs, 1, false));
        assert!(!promotes_single_tab_to_window_drag(MacOs, 2, false));
        assert!(!promotes_single_tab_to_window_drag(MacOs, 1, true));
        // Windows : l'onglet unique déplace sa fenêtre, sauf avec Alt (glisser l'URL) ou plusieurs onglets.
        assert!(promotes_single_tab_to_window_drag(Windows, 1, false));
        assert!(!promotes_single_tab_to_window_drag(Windows, 1, true));
        assert!(!promotes_single_tab_to_window_drag(Windows, 2, false));
        assert!(!promotes_single_tab_to_window_drag(Windows, 0, false));
    }

    #[test]
    fn lone_tab_drag_without_live_window_has_no_detach_target() {
        // Sans fenêtre vivante (macOS), le relâchement ne doit jamais détacher le dernier onglet :
        // la politique de promotion reste fermée et `tab_drop` filtre Detach si < 2 onglets.
        use imagine_ui::PlatformChrome::MacOs;
        let drag = PointerDrag::new(1, (42.5, 15.5), DragKind::Tab(TabId(1)));
        assert!(drag.live_detached.is_none());
        assert!(!promotes_single_tab_to_window_drag(MacOs, 1, false));
    }

    // Intention : comportement Windows (fenêtre à onglet unique suivie sous le curseur) ;
    // sur macOS cette promotion est désactivée, voir `promotes_single_tab_to_window_drag`.
    #[test]
    fn single_tab_window_tracks_the_original_grab_and_restores_its_position() {
        let outer = PhysicalPosition::new(160, 136);
        let bounds = WindowBounds {
            origin: PhysicalPosition::new(164, 142),
            size: PhysicalSize::new(800, 600),
            scale: 2.0,
            desktop_scale: 2.0,
        };
        let mut drag = PointerDrag::new(1, (42.5, 15.5), DragKind::Tab(TabId(1)));
        let initial_pos = ScreenPoint::from_physical_position_at_scale(outer, 2.0);
        let grab_offset = bounds.grab_offset(outer, drag.start());
        let grab_cursor = ScreenPoint::from_global((124.5, 86.5));
        assert_eq!(grab_cursor.minus(grab_offset), initial_pos);

        drag.update_distance(bounds.local(ScreenPoint::from_global((132.0, 86.5))));
        assert!(!drag.moved);
        let threshold_cursor = ScreenPoint::from_global((132.5, 86.5));
        drag.update_distance(bounds.local(threshold_cursor));
        assert!(drag.moved);
        let mut live = LiveDetachedWindow::for_single_tab_window(
            drag.window_key,
            initial_pos,
            outer,
            threshold_cursor,
            grab_offset,
        );
        assert_eq!(live.window_key, drag.window_key);
        assert_eq!(live.reattach_origin, None);
        assert_eq!(live.current_pos, initial_pos);

        let apply = |live: &mut LiveDetachedWindow, expected| {
            let position = live.target_pos.physical_position_at_scale(2.0);
            let mut applied = None;
            live.apply_position(position, |position| applied = Some(position));
            assert_eq!(applied, Some(expected));
        };
        apply(&mut live, PhysicalPosition::new(176, 136));

        let cursor = ScreenPoint::from_global((144.5, 96.5));
        live.follow(cursor);
        apply(&mut live, PhysicalPosition::new(200, 156));

        let edge = ScreenPoint::from_global((112.0, 102.0));
        live.target_pos = live.target_pos.below(edge);
        apply(&mut live, PhysicalPosition::new(200, 204));
        live.follow(cursor);
        live.target_pos = live.target_pos.right_of(edge);
        apply(&mut live, PhysicalPosition::new(224, 156));
        live.follow(cursor);
        apply(&mut live, PhysicalPosition::new(200, 156));

        assert_eq!(live.cancel(), None);
        apply(&mut live, outer);
        assert_eq!(live.current_pos, initial_pos);
    }

    #[test]
    fn global_cursor_coordinates_match_physical_window_positions() {
        for (global, scale, physical) in [
            ((-520.0, -180.0), 1.0, PhysicalPosition::new(-520, -180)),
            ((-260.5, 45.5), 2.0, PhysicalPosition::new(-521, 91)),
        ] {
            let point = ScreenPoint::from_global(global);
            assert_eq!(point.physical_position_at_scale(scale), physical);
            assert_eq!(
                ScreenPoint::from_physical_position_at_scale(physical, scale),
                point
            );
        }
    }

    #[test]
    fn drag_thresholds_depend_on_the_drag_kind() {
        let mut badge = PointerDrag::new(
            1,
            (0.0, 0.0),
            DragKind::UrlBadge {
                url: String::new(),
                title: String::new(),
            },
        );
        let mut tab = PointerDrag::new(1, (0.0, 0.0), DragKind::Tab(TabId(1)));
        for drag in [&mut badge, &mut tab] {
            drag.update_distance((0.0, 6.0));
        }
        assert!(badge.moved && !tab.moved);
        tab.update_distance((8.0, 0.0));
        tab.update_distance((0.0, 0.0));
        assert!(tab.moved);
    }

    #[test]
    fn classify_tab_drop_allows_more_room_above_the_window() {
        let drop = |y| classify_tab_drop((200.0, 140.0), None, 38.0, None, (100.0, y));
        assert_eq!(drop(-40.0), None);
        assert_eq!(drop(-56.0), None);
        assert_eq!(drop(-57.0), Some(TabDrop::Detach));
    }

    #[test]
    fn classify_tab_drop_splits_within_the_margin_and_detaches_beyond_it() {
        let drop = |point| {
            let content = rect(0.0, 0.0, 200.0, 140.0);
            classify_tab_drop((200.0, 140.0), Some(content), 38.0, None, point)
        };
        for offset in [1.0, 10.0, 20.0, DETACH_MARGIN] {
            for (point, edge) in [
                ((-offset, 60.0), SplitEdge::Left),
                ((200.0 + offset, 60.0), SplitEdge::Right),
                ((100.0, 140.0 + offset), SplitEdge::Bottom),
            ] {
                assert_eq!(drop(point), Some(TabDrop::Split(edge)), "{point:?}");
            }
        }
        for point in [(-33.0, 60.0), (233.0, 60.0), (100.0, 173.0)] {
            assert_eq!(drop(point), Some(TabDrop::Detach), "{point:?}");
        }
    }

    #[test]
    fn classify_tab_drop_leaves_the_center_and_tab_row_margins_unclaimed() {
        let content = rect(0.0, 0.0, 200.0, 140.0);
        let tab_row_bottom = imagine_ui::layout::TAB_BAR_H;
        let at = |point, reorder| {
            classify_tab_drop(
                (200.0, 140.0),
                Some(content),
                tab_row_bottom,
                reorder,
                point,
            )
        };
        assert_eq!(at((185.0, 20.0), None), None);
        assert_eq!(at((215.0, 20.0), None), None);
        assert_eq!(at((100.0, 70.0), None), None);
        assert_eq!(at((185.0, 20.0), Some(2)), Some(TabDrop::Reorder(2)));
        assert_eq!(
            at((152.0, tab_row_bottom), None),
            Some(TabDrop::Split(SplitEdge::Right))
        );
        assert_eq!(
            at((48.0, 70.0), None),
            Some(TabDrop::Split(SplitEdge::Left))
        );
        assert_eq!(
            at((100.0, 105.0), None),
            Some(TabDrop::Split(SplitEdge::Bottom))
        );
        assert_eq!(at((100.0, 97.0), None), None);
        assert_eq!(
            at((100.0, 98.0), None),
            Some(TabDrop::Split(SplitEdge::Bottom))
        );
        assert_eq!(
            at((64.0, 70.0), None),
            Some(TabDrop::Split(SplitEdge::Left))
        );
        assert_eq!(at((65.0, 70.0), None), None);
        assert_eq!(at((135.0, 70.0), None), None);
        assert_eq!(
            at((136.0, 70.0), None),
            Some(TabDrop::Split(SplitEdge::Right))
        );
        assert_eq!(DETACH_MARGIN, 32.0);
    }

    #[test]
    fn tab_drag_processes_each_cursor_position_once() {
        let mut drag = PointerDrag::new(1, (0.0, 0.0), DragKind::Tab(TabId(1)));
        let cursor = ScreenPoint::from_global((320.0, 80.0));
        assert!(drag.record_cursor(cursor));
        assert!(!drag.record_cursor(cursor));
        assert!(!drag.record_cursor(ScreenPoint::from_global((320.001, 80.0))));
        assert!(drag.record_cursor(ScreenPoint::from_global((319.5, 80.0))));
        assert!(drag.record_cursor(cursor));
    }

    #[test]
    fn split_partner_prefers_the_previous_active_tab_then_a_neighbor() {
        let mut browser = BrowserState::new_empty_with_id_base(1);
        let first = browser.open_new_tab(0);
        let second = browser.open_new_tab(0);
        let third = browser.open_new_tab(0);
        assert_eq!(split_partner(&browser, first), Some(third));
        assert_eq!(split_partner(&browser, third), Some(second));
        browser.split_tabs_together(&[second, third], None, 1);
        assert_eq!(split_partner(&browser, second), Some(third));
        assert_eq!(split_partner(&browser, third), Some(first));
    }
}
