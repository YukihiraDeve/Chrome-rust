//! Machine à états du mode horizontal compact/flottant (testable sans fenêtre).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use imagine_core::{EngineKind, TabId};
use imagine_engine::Rect;
use imagine_ui::{UiState, COMPACT_TOP_EDGE_TRIGGER_H};

/// Délai avant masquage automatique de la barre d'onglets compacte après sortie du survol.
pub const TABS_HIDE_DELAY: Duration = Duration::from_millis(350);
/// Durée des transitions ease-out de la barre d'onglets et de la pastille URL.
pub const ANIM_DURATION: Duration = Duration::from_millis(280);
/// Marge confortable autour de la pastille réduite pour déclencher sa ré-expansion.
pub const PILL_HOVER_MARGIN: f32 = 8.0;
/// Seuil de défilement (mode Lecture) pour passer en pastille réduite.
pub const READER_ENTER_SCROLL_Y: f32 = 56.0;
/// Seuil de défilement (mode Lecture) pour revenir à la barre complète (hystérésis).
pub const READER_EXIT_SCROLL_Y: f32 = 2.0;
/// Bande haute surveillée par le moniteur curseur macOS hors état transitoire actif.
pub const GLOBAL_CURSOR_TOP_BAND_Y: f32 = 140.0;

#[derive(Debug, Clone, Copy)]
struct AnimTrack {
    from: f32,
    target: f32,
    started_at: Instant,
    active: bool,
}

impl AnimTrack {
    fn new(initial: f32, now: Instant) -> Self {
        Self {
            from: initial,
            target: initial,
            started_at: now,
            active: false,
        }
    }

    fn set_target(
        &mut self,
        current: &mut f32,
        target: f32,
        now: Instant,
        reduce_motion: bool,
    ) -> bool {
        let target = target.clamp(0.0, 1.0);
        if reduce_motion {
            self.from = target;
            self.target = target;
            self.active = false;
            if (*current - target).abs() > 1e-4 {
                *current = target;
                return true;
            }
            return false;
        }
        if (self.target - target).abs() > 1e-4 || (!self.active && (*current - target).abs() > 1e-4)
        {
            self.from = *current;
            self.target = target;
            self.started_at = now;
            self.active = (*current - target).abs() > 1e-4;
            if !self.active {
                *current = target;
            }
            return true;
        }
        false
    }

    fn step(&mut self, current: &mut f32, now: Instant, reduce_motion: bool) -> (bool, bool) {
        if !self.active {
            if (*current - self.target).abs() > 1e-4 {
                *current = self.target;
                return (true, false);
            }
            return (false, false);
        }
        if reduce_motion {
            self.active = false;
            let changed = (*current - self.target).abs() > 1e-4;
            *current = self.target;
            return (changed, false);
        }
        let elapsed = now.saturating_duration_since(self.started_at);
        let t = (elapsed.as_secs_f32() / ANIM_DURATION.as_secs_f32()).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        let next = if t >= 1.0 {
            self.active = false;
            self.target
        } else {
            self.from + (self.target - self.from) * eased
        };
        let changed = (next - *current).abs() > 1e-5;
        *current = next;
        (changed, self.active)
    }
}

/// Paramètres d'un mouvement curseur évalué par [`CompactController::on_pointer`].
#[derive(Debug, Clone, Copy)]
pub struct CompactPointerInput<'a> {
    pub x: f32,
    pub y: f32,
    pub in_bounds: bool,
    pub compact_active: bool,
    pub pinned: bool,
    pub overlay_open: bool,
    pub hover_keep_rects: &'a [Rect],
    pub pill_rect: Rect,
    pub now: Instant,
    pub reduce_motion: bool,
}

/// Résultat d'une itération de [`CompactController::tick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompactTickOutput {
    pub dirty: bool,
    pub animating: bool,
    pub next_deadline: Option<Instant>,
}

/// Machine à états par fenêtre pour le chrome horizontal compact/flottant.
#[derive(Debug)]
pub struct CompactController {
    tabs_hide_deadline: Option<Instant>,
    tabs_anim: AnimTrack,
    pill_anim: AnimTrack,
    reading_by_tab: HashMap<TabId, bool>,
    last_window_buttons_visible: Option<bool>,
    last_cursor: Option<(f32, f32, bool)>,
}

impl CompactController {
    pub fn new(now: Instant) -> Self {
        Self {
            tabs_hide_deadline: None,
            tabs_anim: AnimTrack::new(0.0, now),
            pill_anim: AnimTrack::new(0.0, now),
            reading_by_tab: HashMap::new(),
            last_window_buttons_visible: None,
            last_cursor: None,
        }
    }

    #[cfg(test)]
    pub fn tabs_hide_deadline(&self) -> Option<Instant> {
        self.tabs_hide_deadline
    }

    pub fn is_animating(&self) -> bool {
        self.tabs_anim.active || self.pill_anim.active
    }

    /// Indique si un état compact transitoire nécessite le suivi curseur hors bande haute.
    pub fn needs_cursor_tracking(&self, ui: &UiState, pinned: bool) -> bool {
        (ui.compact_tabs_revealed && !pinned)
            || ui.compact_pill_expanded
            || self.tabs_hide_deadline.is_some()
    }

    /// Met à jour l'état lecture d'un onglet (depuis `EngineEvent::ChromeScrollState`).
    pub fn set_tab_reading(&mut self, tab: TabId, reading: bool) -> bool {
        let prev = self.reading_by_tab.get(&tab).copied().unwrap_or(false);
        if prev == reading {
            return false;
        }
        if reading {
            self.reading_by_tab.insert(tab, true);
        } else {
            self.reading_by_tab.remove(&tab);
        }
        true
    }

    /// Met à jour l'état lecture d'un onglet en mode Lecture avec hystérésis (`> 56` / `<= 2`).
    pub fn update_reader_scroll(&mut self, tab: TabId, scroll_y: f32) -> bool {
        let prev = self.reading_by_tab.get(&tab).copied().unwrap_or(false);
        let next = if prev {
            scroll_y > READER_EXIT_SCROLL_Y
        } else {
            scroll_y > READER_ENTER_SCROLL_Y
        };
        self.set_tab_reading(tab, next)
    }

    pub fn reset_tab_reading(&mut self, tab: TabId) -> bool {
        self.set_tab_reading(tab, false)
    }

    pub fn remove_tab(&mut self, tab: TabId) -> Option<bool> {
        self.reading_by_tab.remove(&tab)
    }

    pub fn tab_reading(&self, tab: TabId) -> bool {
        self.reading_by_tab.get(&tab).copied().unwrap_or(false)
    }

    /// Synchronise `ui.compact_reading` et les cibles d'animation pour l'onglet actif.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_active_tab(
        &mut self,
        ui: &mut UiState,
        active_tab: Option<(TabId, EngineKind)>,
        compact_active: bool,
        pinned: bool,
        overlay_open: bool,
        now: Instant,
        reduce_motion: bool,
    ) -> bool {
        let reading = if !compact_active {
            false
        } else {
            match active_tab {
                Some((id, EngineKind::WebView | EngineKind::Reader)) => self.tab_reading(id),
                _ => false,
            }
        };
        let mut changed = false;
        if ui.compact_reading != reading {
            ui.compact_reading = reading;
            changed = true;
            if !reading {
                if ui.compact_pill_expanded {
                    ui.compact_pill_expanded = false;
                }
            } else if ui.compact_tabs_revealed || pinned || overlay_open {
                ui.compact_pill_expanded = true;
            }
        }
        changed |= self.sync_anim_targets(ui, compact_active, pinned, overlay_open, now, reduce_motion);
        changed
    }

    /// Traite un mouvement ou une sortie du curseur pour la révélation d'onglets et la pastille.
    pub fn on_pointer(&mut self, ui: &mut UiState, input: CompactPointerInput<'_>) -> bool {
        self.last_cursor = Some((input.x, input.y, input.in_bounds));
        if !input.compact_active {
            return false;
        }
        let mut changed = false;
        let over_top_edge =
            input.in_bounds && input.y >= 0.0 && input.y <= COMPACT_TOP_EDGE_TRIGGER_H;
        let in_keep = input.in_bounds
            && (over_top_edge
                || input
                    .hover_keep_rects
                    .iter()
                    .any(|&rc| rect_contains(rc, input.x, input.y)));
        let over_pill = input.in_bounds
            && rect_contains_expanded(input.pill_rect, PILL_HOVER_MARGIN, input.x, input.y);

        if over_top_edge {
            if !input.pinned && !ui.compact_tabs_revealed {
                ui.compact_tabs_revealed = true;
                changed = true;
            }
            self.tabs_hide_deadline = None;
        }

        if input.pinned || ui.dragging_tab.is_some() {
            self.tabs_hide_deadline = None;
        } else if ui.compact_tabs_revealed {
            if in_keep || input.overlay_open {
                self.tabs_hide_deadline = None;
            } else if self.tabs_hide_deadline.is_none() {
                self.tabs_hide_deadline = Some(input.now + TABS_HIDE_DELAY);
            }
        } else {
            self.tabs_hide_deadline = None;
        }

        if ui.compact_reading {
            if !input.in_bounds {
                if !input.overlay_open && ui.compact_pill_expanded {
                    ui.compact_pill_expanded = false;
                    changed = true;
                }
            } else if over_pill || ui.compact_tabs_revealed || input.pinned || input.overlay_open {
                if !ui.compact_pill_expanded {
                    ui.compact_pill_expanded = true;
                    changed = true;
                }
            } else if ui.compact_pill_expanded && !in_keep {
                ui.compact_pill_expanded = false;
                changed = true;
            }
        } else if ui.compact_pill_expanded {
            ui.compact_pill_expanded = false;
            changed = true;
        }

        changed |= self.sync_anim_targets(
            ui,
            input.compact_active,
            input.pinned,
            input.overlay_open,
            input.now,
            input.reduce_motion,
        );
        changed
    }

    /// Masque immédiatement la barre d'onglets temporaire (ex. touche `Échap`).
    pub fn hide_tabs_immediately(
        &mut self,
        ui: &mut UiState,
        overlay_open: bool,
        now: Instant,
        reduce_motion: bool,
    ) -> bool {
        let mut changed = false;
        if ui.compact_tabs_revealed {
            ui.compact_tabs_revealed = false;
            changed = true;
        }
        self.tabs_hide_deadline = None;
        if ui.compact_reading && ui.compact_pill_expanded && !overlay_open {
            ui.compact_pill_expanded = false;
            changed = true;
        }
        changed |= self.sync_anim_targets(ui, true, false, overlay_open, now, reduce_motion);
        changed
    }

    /// Ré-synchronise l'état compact lors d'un changement de disposition ou d'épinglage.
    pub fn on_layout_changed(
        &mut self,
        ui: &mut UiState,
        compact_active: bool,
        pinned: bool,
        overlay_open: bool,
        now: Instant,
        reduce_motion: bool,
    ) {
        if !compact_active {
            ui.compact_tabs_revealed = false;
            ui.compact_tabs_anim = 0.0;
            ui.compact_pill_expanded = false;
            ui.compact_pill_anim = 0.0;
            self.tabs_hide_deadline = None;
            self.tabs_anim = AnimTrack::new(0.0, now);
            self.pill_anim = AnimTrack::new(0.0, now);
            return;
        }
        if pinned {
            ui.compact_tabs_revealed = false;
            self.tabs_hide_deadline = None;
        }
        self.sync_anim_targets(ui, true, pinned, overlay_open, now, reduce_motion);
    }

    /// Fait avancer le délai d'auto-masquage et les animations ease-out.
    #[allow(clippy::too_many_arguments)]
    pub fn tick(
        &mut self,
        ui: &mut UiState,
        compact_active: bool,
        pinned: bool,
        overlay_open: bool,
        hover_keep_rects: &[Rect],
        now: Instant,
        reduce_motion: bool,
    ) -> CompactTickOutput {
        if !compact_active {
            self.tabs_hide_deadline = None;
            self.tabs_anim.active = false;
            self.pill_anim.active = false;
            return CompactTickOutput {
                dirty: false,
                animating: false,
                next_deadline: None,
            };
        }

        let mut dirty = false;
        let cursor_in_keep = self.last_cursor.is_some_and(|(x, y, in_bounds)| {
            in_bounds
                && ((0.0..=COMPACT_TOP_EDGE_TRIGGER_H).contains(&y)
                    || hover_keep_rects.iter().any(|&rc| rect_contains(rc, x, y)))
        });

        if pinned || ui.dragging_tab.is_some() {
            self.tabs_hide_deadline = None;
        } else if ui.compact_tabs_revealed {
            if overlay_open || cursor_in_keep {
                self.tabs_hide_deadline = None;
            } else if let Some(deadline) = self.tabs_hide_deadline {
                if now >= deadline {
                    self.tabs_hide_deadline = None;
                    ui.compact_tabs_revealed = false;
                    dirty = true;
                }
            } else if self.last_cursor.is_some() {
                self.tabs_hide_deadline = Some(now + TABS_HIDE_DELAY);
            }
        } else {
            self.tabs_hide_deadline = None;
        }

        if ui.compact_reading
            && ui.compact_pill_expanded
            && !overlay_open
            && !ui.compact_tabs_revealed
            && !pinned
            && self.last_cursor.is_some()
            && !cursor_in_keep
        {
            ui.compact_pill_expanded = false;
            dirty = true;
        }

        dirty |= self.sync_anim_targets(ui, true, pinned, overlay_open, now, reduce_motion);

        let (tabs_changed, tabs_animating) =
            self.tabs_anim.step(&mut ui.compact_tabs_anim, now, reduce_motion);
        let (pill_changed, pill_animating) =
            self.pill_anim.step(&mut ui.compact_pill_anim, now, reduce_motion);
        dirty |= tabs_changed || pill_changed;

        CompactTickOutput {
            dirty,
            animating: tabs_animating || pill_animating,
            next_deadline: self.tabs_hide_deadline,
        }
    }

    /// Renvoie `Some(visible)` uniquement si la visibilité des feux tricolores a changé.
    pub fn take_window_buttons_update(&mut self, desired_visible: bool) -> Option<bool> {
        if self.last_window_buttons_visible != Some(desired_visible) {
            self.last_window_buttons_visible = Some(desired_visible);
            Some(desired_visible)
        } else {
            None
        }
    }

    fn sync_anim_targets(
        &mut self,
        ui: &mut UiState,
        compact_active: bool,
        pinned: bool,
        overlay_open: bool,
        now: Instant,
        reduce_motion: bool,
    ) -> bool {
        if !compact_active {
            return false;
        }
        let dragging = ui.dragging_tab.is_some();
        if dragging {
            self.tabs_hide_deadline = None;
        }
        let revealed = dragging || (!pinned && ui.compact_tabs_revealed);
        let changed = ui.compact_tabs_revealed != revealed;
        ui.compact_tabs_revealed = revealed;
        let tabs_target = if pinned || ui.compact_tabs_revealed {
            1.0
        } else {
            0.0
        };
        let pill_target = if ui.compact_reading
            && !ui.compact_pill_expanded
            && !ui.compact_tabs_revealed
            && !pinned
            && !overlay_open
        {
            1.0
        } else {
            0.0
        };
        let a = self
            .tabs_anim
            .set_target(&mut ui.compact_tabs_anim, tabs_target, now, reduce_motion);
        let b = self
            .pill_anim
            .set_target(&mut ui.compact_pill_anim, pill_target, now, reduce_motion);
        changed || a || b
    }
}

fn rect_contains(rc: Rect, x: f32, y: f32) -> bool {
    rc.width > 0.0
        && rc.height > 0.0
        && x >= rc.x
        && x <= rc.x + rc.width
        && y >= rc.y
        && y <= rc.y + rc.height
}

fn rect_contains_expanded(rc: Rect, margin: f32, x: f32, y: f32) -> bool {
    rc.width > 0.0
        && rc.height > 0.0
        && x >= rc.x - margin
        && x <= rc.x + rc.width + margin
        && y >= rc.y - margin
        && y <= rc.y + rc.height + margin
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

    fn sample_keep_rects() -> Vec<Rect> {
        vec![rect(360.0, 0.0, 560.0, 52.0), rect(0.0, 0.0, 1280.0, 44.0)]
    }

    fn sample_pill() -> Rect {
        rect(540.0, 10.0, 200.0, 28.0)
    }

    #[test]
    fn top_edge_6px_reveals_tabs_and_keep_rects_cancel_hide_timer() {
        let t0 = Instant::now();
        let mut ctrl = CompactController::new(t0);
        let mut ui = UiState::default();
        let keeps = sample_keep_rects();
        let pill = sample_pill();

        // Curseur loin du bord haut : rien ne se révèle.
        ctrl.on_pointer(
            &mut ui,
            CompactPointerInput {
                x: 400.0,
                y: 200.0,
                in_bounds: true,
                compact_active: true,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: pill,
                now: t0,
                reduce_motion: false,
            },
        );
        assert!(!ui.compact_tabs_revealed);
        assert_eq!(ctrl.tabs_hide_deadline(), None);

        // Entrée dans la bande capteur 6 px : révélation immédiate.
        ctrl.on_pointer(
            &mut ui,
            CompactPointerInput {
                x: 400.0,
                y: COMPACT_TOP_EDGE_TRIGGER_H,
                in_bounds: true,
                compact_active: true,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: pill,
                now: t0 + Duration::from_millis(10),
                reduce_motion: false,
            },
        );
        assert!(ui.compact_tabs_revealed);
        assert_eq!(ctrl.tabs_hide_deadline(), None);

        // Animation ease-out progresse jusqu'à 1.0 en 280 ms.
        let mid = ctrl.tick(
            &mut ui,
            true,
            false,
            false,
            &keeps,
            t0 + Duration::from_millis(150),
            false,
        );
        assert!(mid.animating);
        assert!(ui.compact_tabs_anim > 0.0 && ui.compact_tabs_anim < 1.0);
        let end = ctrl.tick(
            &mut ui,
            true,
            false,
            false,
            &keeps,
            t0 + Duration::from_millis(300),
            false,
        );
        assert!(!end.animating);
        assert!((ui.compact_tabs_anim - 1.0).abs() < 1e-4);

        // Sortie des zones de maintien : démarre le délai de 350 ms.
        let t_leave = t0 + Duration::from_millis(350);
        ctrl.on_pointer(
            &mut ui,
            CompactPointerInput {
                x: 400.0,
                y: 220.0,
                in_bounds: true,
                compact_active: true,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: pill,
                now: t_leave,
                reduce_motion: false,
            },
        );
        assert_eq!(ctrl.tabs_hide_deadline(), Some(t_leave + TABS_HIDE_DELAY));

        // Retour dans keep_rects avant 350 ms : annule le timer et maintient les onglets.
        ctrl.on_pointer(
            &mut ui,
            CompactPointerInput {
                x: 500.0,
                y: 30.0,
                in_bounds: true,
                compact_active: true,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: pill,
                now: t_leave + Duration::from_millis(200),
                reduce_motion: false,
            },
        );
        assert_eq!(ctrl.tabs_hide_deadline(), None);
        assert!(ui.compact_tabs_revealed);
    }

    #[test]
    fn tabs_auto_hide_after_350ms_and_window_exit() {
        let t0 = Instant::now();
        let mut ctrl = CompactController::new(t0);
        let mut ui = UiState::default();
        let keeps = sample_keep_rects();
        let pill = sample_pill();

        ctrl.on_pointer(
            &mut ui,
            CompactPointerInput {
                x: 300.0,
                y: 3.0,
                in_bounds: true,
                compact_active: true,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: pill,
                now: t0,
                reduce_motion: false,
            },
        );
        assert!(ui.compact_tabs_revealed);

        // Sortie de la fenêtre -> lance le délai 350 ms.
        let t_exit = t0 + Duration::from_millis(300);
        ctrl.on_pointer(
            &mut ui,
            CompactPointerInput {
                x: -10.0,
                y: -10.0,
                in_bounds: false,
                compact_active: true,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: pill,
                now: t_exit,
                reduce_motion: false,
            },
        );
        assert_eq!(ctrl.tabs_hide_deadline(), Some(t_exit + TABS_HIDE_DELAY));

        // Avant 350 ms : toujours révélé.
        ctrl.tick(
            &mut ui,
            true,
            false,
            false,
            &keeps,
            t_exit + Duration::from_millis(349),
            false,
        );
        assert!(ui.compact_tabs_revealed);

        // À 350 ms : masqué et animation vers 0.0 lancée.
        let out = ctrl.tick(
            &mut ui,
            true,
            false,
            false,
            &keeps,
            t_exit + TABS_HIDE_DELAY,
            false,
        );
        assert!(!ui.compact_tabs_revealed);
        assert!(out.dirty);
        assert_eq!(out.next_deadline, None);
    }

    #[test]
    fn tab_drag_holds_compact_tabs_open_and_restarts_the_hide_delay_on_release() {
        let t0 = Instant::now();
        let mut ctrl = CompactController::new(t0);
        let mut ui = UiState::default();
        let keeps = sample_keep_rects();
        let pointer = |y, now| CompactPointerInput {
            x: 400.0,
            y,
            in_bounds: true,
            compact_active: true,
            pinned: false,
            overlay_open: false,
            hover_keep_rects: &keeps,
            pill_rect: sample_pill(),
            now,
            reduce_motion: false,
        };
        ctrl.on_pointer(&mut ui, pointer(3.0, t0));
        let t_leave = t0 + ANIM_DURATION;
        ctrl.on_pointer(&mut ui, pointer(220.0, t_leave));
        assert_eq!(ctrl.tabs_hide_deadline(), Some(t_leave + TABS_HIDE_DELAY));

        ui.dragging_tab = Some(TabId(1));
        ctrl.on_pointer(&mut ui, pointer(240.0, t_leave));
        let released = t_leave + Duration::from_secs(1);
        let held = ctrl.tick(&mut ui, true, false, false, &keeps, released, false);
        assert!(ui.compact_tabs_revealed);
        assert_eq!(ui.compact_tabs_anim, 1.0);
        assert_eq!(held.next_deadline, None);

        ui.dragging_tab = None;
        let ended = ctrl.tick(&mut ui, true, false, false, &keeps, released, false);
        assert!(ui.compact_tabs_revealed);
        assert_eq!(ended.next_deadline, Some(released + TABS_HIDE_DELAY));
        ctrl.tick(&mut ui, true, false, false, &keeps, released + TABS_HIDE_DELAY, false);
        assert!(!ui.compact_tabs_revealed);
    }

    #[test]
    fn pinned_tabs_never_auto_hide() {
        let t0 = Instant::now();
        let mut ctrl = CompactController::new(t0);
        let mut ui = UiState::default();
        let keeps = sample_keep_rects();
        let pill = sample_pill();

        ctrl.on_layout_changed(&mut ui, true, true, false, t0, true);
        assert!((ui.compact_tabs_anim - 1.0).abs() < 1e-4);

        ctrl.on_pointer(
            &mut ui,
            CompactPointerInput {
                x: 600.0,
                y: 400.0,
                in_bounds: true,
                compact_active: true,
                pinned: true,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: pill,
                now: t0 + Duration::from_millis(50),
                reduce_motion: false,
            },
        );
        assert_eq!(ctrl.tabs_hide_deadline(), None);
        ctrl.tick(
            &mut ui,
            true,
            true,
            false,
            &keeps,
            t0 + Duration::from_secs(2),
            false,
        );
        assert!((ui.compact_tabs_anim - 1.0).abs() < 1e-4);
    }

    #[test]
    fn reader_scroll_hysteresis_and_pill_hover_expansion() {
        let t0 = Instant::now();
        let mut ctrl = CompactController::new(t0);
        let mut ui = UiState::default();
        let tab = TabId(42);
        let pill = sample_pill();
        let keeps = vec![rect(400.0, 0.0, 480.0, 52.0)];

        // En-dessous de 56 px : reste faux.
        assert!(!ctrl.update_reader_scroll(tab, 56.0));
        assert!(!ctrl.tab_reading(tab));

        // Au-delà de 56 px : passe en mode lecture.
        assert!(ctrl.update_reader_scroll(tab, 57.0));
        assert!(ctrl.tab_reading(tab));

        // Hystérésis : redescendre à 10 px conserve le mode lecture.
        assert!(!ctrl.update_reader_scroll(tab, 10.0));
        assert!(ctrl.tab_reading(tab));

        ctrl.sync_active_tab(
            &mut ui,
            Some((tab, EngineKind::Reader)),
            true,
            false,
            false,
            t0,
            false,
        );
        assert!(ui.compact_reading);
        ctrl.tick(
            &mut ui,
            true,
            false,
            false,
            &keeps,
            t0 + ANIM_DURATION,
            false,
        );
        assert!((ui.compact_pill_anim - 1.0).abs() < 1e-4);

        // Survol de la pastille dans la marge confortable de 8 px -> ré-expansion.
        let t_hover = t0 + ANIM_DURATION + Duration::from_millis(70);
        ctrl.on_pointer(
            &mut ui,
            CompactPointerInput {
                x: pill.x - 6.0,
                y: pill.y + 10.0,
                in_bounds: true,
                compact_active: true,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: pill,
                now: t_hover,
                reduce_motion: false,
            },
        );
        assert!(ui.compact_pill_expanded);
        ctrl.tick(
            &mut ui,
            true,
            false,
            false,
            &keeps,
            t_hover + ANIM_DURATION,
            false,
        );
        assert!(ui.compact_pill_anim < 1e-4);

        // Sortie de compact_hover_keep_rects -> retour pastille domaine.
        let t_out = t_hover + ANIM_DURATION + Duration::from_millis(50);
        ctrl.on_pointer(
            &mut ui,
            CompactPointerInput {
                x: 100.0,
                y: 300.0,
                in_bounds: true,
                compact_active: true,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: pill,
                now: t_out,
                reduce_motion: false,
            },
        );
        assert!(!ui.compact_pill_expanded);

        // Retour tout en haut (<= 2 px) -> quitte le mode lecture.
        assert!(ctrl.update_reader_scroll(tab, 2.0));
        assert!(!ctrl.tab_reading(tab));

        // Page interne : force compact_reading à false même si l'onglet précédent lisait.
        ctrl.set_tab_reading(tab, true);
        ctrl.sync_active_tab(
            &mut ui,
            Some((TabId(99), EngineKind::Native)),
            true,
            false,
            false,
            t_out,
            true,
        );
        assert!(!ui.compact_reading);
    }

    #[test]
    fn reduce_motion_transitions_instantly_and_window_buttons_deduplicate() {
        let t0 = Instant::now();
        let mut ctrl = CompactController::new(t0);
        let mut ui = UiState::default();
        let keeps = sample_keep_rects();
        let pill = sample_pill();

        ctrl.on_pointer(
            &mut ui,
            CompactPointerInput {
                x: 200.0,
                y: 2.0,
                in_bounds: true,
                compact_active: true,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: pill,
                now: t0,
                reduce_motion: true,
            },
        );
        assert!(ui.compact_tabs_revealed);
        assert!((ui.compact_tabs_anim - 1.0).abs() < 1e-4);
        assert!(!ctrl.is_animating());

        ctrl.hide_tabs_immediately(&mut ui, false, t0 + Duration::from_millis(10), true);
        assert!(!ui.compact_tabs_revealed);
        assert!(ui.compact_tabs_anim.abs() < 1e-4);
        assert!(!ctrl.is_animating());

        // Déduplication des appels à set_window_buttons_visible.
        assert_eq!(ctrl.take_window_buttons_update(false), Some(false));
        assert_eq!(ctrl.take_window_buttons_update(false), None);
        assert_eq!(ctrl.take_window_buttons_update(true), Some(true));
        assert_eq!(ctrl.take_window_buttons_update(true), None);
    }
}
