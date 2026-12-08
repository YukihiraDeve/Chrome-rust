//! Seuils et géométrie des gestes de glisser-déposer.

use imagine_core::{BrowserState, TabId};
use imagine_engine::Rect;
use winit::dpi::{LogicalPosition, PhysicalPosition, PhysicalSize, Position};
use winit::window::Window;

pub(super) enum DragKind {
    Tab(TabId),
    UrlBadge { url: String, title: String },
}

pub(super) struct PointerDrag {
    pub window_key: u32,
    pub kind: DragKind,
    start: (f32, f32),
    pub moved: bool,
}

impl PointerDrag {
    pub fn new(window_key: u32, start: (f32, f32), kind: DragKind) -> Self {
        Self {
            window_key,
            kind,
            start,
            moved: false,
        }
    }

    pub fn update_distance(&mut self, point: (f32, f32)) {
        let threshold = match self.kind {
            DragKind::Tab(_) => 8.0,
            DragKind::UrlBadge { .. } => 6.0,
        };
        self.moved |= (point.0 - self.start.0).hypot(point.1 - self.start.1) >= threshold;
    }
}

pub(super) fn contains(rect: Rect, (x, y): (f32, f32)) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

pub(super) fn vertically_outside(bar: Rect, y: f32) -> bool {
    (bar.y - y).max(y - (bar.y + bar.height)) > 30.0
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

#[derive(Clone, Copy)]
pub(super) struct ScreenPoint {
    x: f64,
    y: f64,
}

impl ScreenPoint {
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
        // AppKit expose une origine globale en points, convertie par winit au facteur de la fenêtre.
        // Win32 fournit déjà des pixels dans un espace commun à tous les écrans.
        let desktop_scale = if cfg!(target_os = "macos") {
            scale
        } else {
            1.0
        };
        Some(Self {
            origin: window.inner_position().ok()?,
            size: window.inner_size(),
            scale,
            desktop_scale,
        })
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

    fn hit(self, screen: ScreenPoint) -> bool {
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
    fn drag_thresholds_and_vertical_detachment_distance() {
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
        let bar = rect(10.0, 40.0, 200.0, 40.0);
        assert!(!vertically_outside(bar, 10.0));
        assert!(!vertically_outside(bar, 110.0));
        assert!(vertically_outside(bar, 9.0));
        assert!(vertically_outside(bar, 111.0));
    }
}
