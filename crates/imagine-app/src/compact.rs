//! Machine à états du mode horizontal compact/flottant (testable sans fenêtre).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use imagine_core::{EngineKind, TabId};
use imagine_engine::Rect;
use imagine_ui::tokens::{ease_out_cubic, MotionDuration};
use imagine_ui::{UiState, COMPACT_TOP_EDGE_TRIGGER_H};

/// Délai avant masquage automatique de la barre d'onglets compacte après sortie du survol.
pub const TABS_HIDE_DELAY: Duration = Duration::from_millis(350);
/// Durée de survol du bord haut avant de révéler la rangée Classique masquée.
const CLASSIC_TABS_REVEAL_DELAY: Duration = Duration::from_millis(70);
/// Hauteur logique (incluse) de la zone d'entrée du survol en Classique masqué.
const CLASSIC_TABS_ENTRY_H: f32 = 10.0;
/// Hauteur logique (incluse) jusqu'où un survol déjà armé garde son délai sans le relancer.
const CLASSIC_TABS_HOLD_H: f32 = 14.0;
/// Durée des transitions ease-out de la barre d'onglets et de la pastille URL.
pub const ANIM_DURATION: Duration = MotionDuration::SLOW;
/// Marge confortable autour de la pastille réduite pour déclencher sa ré-expansion.
pub const PILL_HOVER_MARGIN: f32 = 8.0;
/// Seuil de défilement (mode Lecture) pour passer en pastille réduite.
pub const READER_ENTER_SCROLL_Y: f32 = 56.0;
/// Seuil de défilement (mode Lecture) pour revenir à la barre complète (hystérésis).
pub const READER_EXIT_SCROLL_Y: f32 = 2.0;
/// Bande haute surveillée par le moniteur curseur macOS hors état transitoire actif.
pub const GLOBAL_CURSOR_TOP_BAND_Y: f32 = 140.0;
/// Inactivité (sans mouvement réel) après laquelle la barre URL se réduit en pastille.
pub const IDLE_COLLAPSE_DELAY: Duration = Duration::from_secs(3);
/// Déplacement minimal (px logiques) depuis la dernière activité pour compter comme mouvement.
pub const IDLE_MOVE_EPSILON: f32 = 1.0;

/// Échantillonnage (ms) des mouvements sur la page remontés par le moniteur curseur natif.
pub const IDLE_MONITOR_SAMPLE_MS: u64 = 100;

/// Filtre des mouvements bruts (`DeviceEvent::MouseMotion`) utilisés pour l'inactivité quand
/// aucun moniteur curseur natif n'existe (Windows : WebView2 absorbe `CursorMoved`).
/// Au plus un mouvement admis par `IDLE_MONITOR_SAMPLE_MS`, quelle que soit la fréquence souris.
#[derive(Debug, Default)]
pub struct IdleMotionGate {
    last_admitted: Option<Instant>,
}

impl IdleMotionGate {
    pub fn admit(&mut self, now: Instant) -> bool {
        let sample = Duration::from_millis(IDLE_MONITOR_SAMPLE_MS);
        if self
            .last_admitted
            .is_some_and(|last| now.saturating_duration_since(last) < sample)
        {
            return false;
        }
        self.last_admitted = Some(now);
        true
    }
}

/// Cycle d'inactivité de la barre URL (page WebView/Reader seulement).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdleState {
    /// Exclu (mode, moteur, épinglage, overlay, saisie, glissement, scroll déjà réduit…).
    Disarmed,
    /// Barre visible, réduction à l'échéance sauf mouvement réel.
    Armed(Instant),
    /// Échéance atteinte alors que le curseur survole le chrome : attend un mouvement réel.
    Held,
    /// Réduit en pastille pour cause d'inactivité.
    Collapsed,
}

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
        let eased = ease_out_cubic(t);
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
    pub classic_tabs_autohide: bool,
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
    tabs_reveal_deadline: Option<Instant>,
    tabs_hide_deadline: Option<Instant>,
    tabs_anim: AnimTrack,
    pill_anim: AnimTrack,
    reading_by_tab: HashMap<TabId, bool>,
    last_window_buttons_visible: Option<bool>,
    last_cursor: Option<(f32, f32, bool)>,
    /// Dernier mode Classique masqué vu par `on_pointer` (bande de maintien élargie).
    last_classic_autohide: bool,
    idle: IdleState,
    idle_tab: Option<TabId>,
    idle_engine: Option<EngineKind>,
    idle_eligible: bool,
    idle_input_blocked: bool,
    cursor_in_keep: bool,
    activity_anchor: Option<(f32, f32)>,
}

impl CompactController {
    pub fn new(now: Instant) -> Self {
        Self {
            tabs_reveal_deadline: None,
            tabs_hide_deadline: None,
            tabs_anim: AnimTrack::new(0.0, now),
            pill_anim: AnimTrack::new(0.0, now),
            reading_by_tab: HashMap::new(),
            last_window_buttons_visible: None,
            last_cursor: None,
            last_classic_autohide: false,
            idle: IdleState::Disarmed,
            idle_tab: None,
            idle_engine: None,
            idle_eligible: false,
            idle_input_blocked: false,
            cursor_in_keep: false,
            activity_anchor: None,
        }
    }

    #[cfg(test)]
    fn idle_deadline(&self) -> Option<Instant> {
        self.idle_deadline_value()
    }

    #[cfg(test)]
    fn idle_collapsed(&self) -> bool {
        self.idle == IdleState::Collapsed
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
            || self.tabs_reveal_deadline.is_some()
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

    /// Indique si le suivi curseur global doit remonter les mouvements sur la page
    /// (inactivité armée ou réduite) même hors bande haute.
    pub fn needs_idle_tracking(&self) -> bool {
        matches!(
            self.idle,
            IdleState::Armed(_) | IdleState::Held | IdleState::Collapsed
        )
    }

    /// Déclare une saisie ou un glissement en cours (recherche, panneau…) : suspend l'inactivité.
    pub fn set_idle_input_blocked(&mut self, blocked: bool) {
        self.idle_input_blocked = blocked;
    }

    /// Réinitialise le cycle d'inactivité d'un onglet (navigation, changement de moteur).
    /// Renvoie `true` si la barre était réduite pour inactivité (le rendu doit être resynchronisé).
    pub fn reset_tab_idle(&mut self, tab: TabId) -> bool {
        if self.idle_tab != Some(tab) {
            return false;
        }
        let was_collapsed = self.idle == IdleState::Collapsed;
        self.idle = IdleState::Disarmed;
        was_collapsed
    }

    fn idle_blocked(&self, ui: &UiState, pinned: bool, overlay_open: bool) -> bool {
        !self.idle_eligible
            || pinned
            || overlay_open
            || self.idle_input_blocked
            || ui.dragging_tab.is_some()
            || ui.compact_tabs_revealed
            || self.idle_tab.is_some_and(|tab| self.tab_reading(tab))
    }

    /// Mouvement réel sur la page ou le chrome : reporte l'échéance, ou réaffiche la barre
    /// si elle avait été réduite pour inactivité.
    fn note_activity(&mut self, now: Instant) {
        if self.idle != IdleState::Disarmed {
            self.idle = IdleState::Armed(now + IDLE_COLLAPSE_DELAY);
        }
    }

    /// Activité réelle non positionnelle (molette Reader…) évaluée pour l'inactivité.
    pub fn on_activity(
        &mut self,
        ui: &mut UiState,
        pinned: bool,
        overlay_open: bool,
        now: Instant,
        reduce_motion: bool,
    ) -> bool {
        self.note_activity(now);
        let mut changed = self.sync_idle(ui, pinned, overlay_open, now);
        changed |= self.sync_anim_targets(
            ui,
            self.idle_eligible,
            pinned,
            overlay_open,
            now,
            reduce_motion,
        );
        changed
    }

    /// Fait avancer le cycle d'inactivité et reporte l'état « lecture » effectif dans l'UI.
    fn sync_idle(
        &mut self,
        ui: &mut UiState,
        pinned: bool,
        overlay_open: bool,
        now: Instant,
    ) -> bool {
        if self.idle_blocked(ui, pinned, overlay_open) {
            self.idle = IdleState::Disarmed;
        } else {
            match self.idle {
                IdleState::Disarmed => self.idle = IdleState::Armed(now + IDLE_COLLAPSE_DELAY),
                IdleState::Armed(deadline) if now >= deadline => {
                    self.idle = if self.cursor_in_keep {
                        IdleState::Held
                    } else {
                        IdleState::Collapsed
                    };
                }
                // Le survol bloquant a cessé (sortie du chrome, `CursorLeft` vers la WebView,
                // zone conservée disparue) : nouveau délai complet, jamais de `Held` résiduel.
                IdleState::Held if !self.cursor_in_keep => {
                    self.idle = IdleState::Armed(now + IDLE_COLLAPSE_DELAY);
                }
                _ => {}
            }
        }
        let reading = self.idle_eligible
            && (self.idle == IdleState::Collapsed
                || self.idle_tab.is_some_and(|tab| self.tab_reading(tab)));
        if ui.compact_reading == reading {
            return false;
        }
        ui.compact_reading = reading;
        if !reading {
            ui.compact_pill_expanded = false;
        } else if ui.compact_tabs_revealed || pinned || overlay_open {
            ui.compact_pill_expanded = true;
        }
        true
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
        let (tab, engine) = match active_tab {
            Some((id, kind @ (EngineKind::WebView | EngineKind::Reader))) if compact_active => {
                (Some(id), Some(kind))
            }
            _ => (None, None),
        };
        if self.idle_tab != tab || self.idle_engine != engine {
            // Changement d'onglet, de moteur ou de mode : nouveau cycle.
            self.idle = IdleState::Disarmed;
            self.idle_tab = tab;
            self.idle_engine = engine;
            self.idle_eligible = tab.is_some();
        }
        let mut changed = self.sync_idle(ui, pinned, overlay_open, now);
        changed |=
            self.sync_anim_targets(ui, compact_active, pinned, overlay_open, now, reduce_motion);
        changed
    }

    /// Traite un mouvement ou une sortie du curseur pour la révélation d'onglets et la pastille.
    pub fn on_pointer(&mut self, ui: &mut UiState, input: CompactPointerInput<'_>) -> bool {
        self.last_cursor = Some((input.x, input.y, input.in_bounds));
        self.last_classic_autohide = input.classic_tabs_autohide;
        if !input.compact_active {
            self.tabs_reveal_deadline = None;
            return false;
        }
        let mut changed = false;
        let classic = input.classic_tabs_autohide;
        let entry_h = if classic {
            CLASSIC_TABS_ENTRY_H
        } else {
            COMPACT_TOP_EDGE_TRIGGER_H
        };
        let over_top_edge = input.in_bounds && input.y >= 0.0 && input.y <= entry_h;
        let in_top_band = Self::in_top_band(classic, input.y, input.in_bounds);
        let in_keep = input.in_bounds
            && (in_top_band
                || input
                    .hover_keep_rects
                    .iter()
                    .any(|&rc| rect_contains(rc, input.x, input.y)));
        let over_pill = input.in_bounds
            && rect_contains_expanded(input.pill_rect, PILL_HOVER_MARGIN, input.x, input.y);

        self.cursor_in_keep = in_keep;
        if input.in_bounds && self.pointer_moved(input.x, input.y) {
            self.note_activity(input.now);
        }
        changed |= self.sync_idle(ui, input.pinned, input.overlay_open, input.now);

        if classic && !input.pinned && !ui.compact_tabs_revealed && ui.dragging_tab.is_none() {
            if over_top_edge {
                self.tabs_reveal_deadline
                    .get_or_insert(input.now + CLASSIC_TABS_REVEAL_DELAY);
            } else if !in_top_band {
                self.tabs_reveal_deadline = None;
            }
            // Marge de maintien (10 < y <= 14) : l'échéance existante est conservée, jamais armée.
        } else {
            self.tabs_reveal_deadline = None;
            if over_top_edge && !input.pinned && !ui.compact_tabs_revealed {
                ui.compact_tabs_revealed = true;
                changed = true;
            }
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

    /// Vrai si le curseur a réellement bougé depuis la dernière activité (filtre les doublons).
    fn pointer_moved(&mut self, x: f32, y: f32) -> bool {
        let moved = self
            .activity_anchor
            .is_none_or(|(ax, ay)| (x - ax).abs().max((y - ay).abs()) >= IDLE_MOVE_EPSILON);
        if moved {
            self.activity_anchor = Some((x, y));
        }
        moved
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
        self.tabs_reveal_deadline = None;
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
        self.tabs_reveal_deadline = None;
        if !compact_active {
            ui.compact_tabs_revealed = false;
            ui.compact_tabs_anim = 0.0;
            ui.compact_pill_expanded = false;
            ui.compact_pill_anim = 0.0;
            self.tabs_hide_deadline = None;
            self.tabs_anim = AnimTrack::new(0.0, now);
            self.pill_anim = AnimTrack::new(0.0, now);
            self.idle = IdleState::Disarmed;
            self.idle_eligible = false;
            self.idle_tab = None;
            self.idle_engine = None;
            ui.compact_reading = false;
            return;
        }
        if pinned {
            ui.compact_tabs_revealed = false;
            self.tabs_hide_deadline = None;
        }
        self.sync_anim_targets(ui, true, pinned, overlay_open, now, reduce_motion);
    }

    /// Fait avancer les délais de révélation et de masquage, puis les animations ease-out.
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
            self.tabs_reveal_deadline = None;
            self.tabs_hide_deadline = None;
            self.tabs_anim.active = false;
            self.pill_anim.active = false;
            self.idle = IdleState::Disarmed;
            return CompactTickOutput {
                dirty: false,
                animating: false,
                next_deadline: None,
            };
        }

        let mut dirty = false;
        let classic = self.last_classic_autohide;
        let cursor_in_keep = self.last_cursor.is_some_and(|(x, y, in_bounds)| {
            in_bounds
                && (Self::in_top_band(classic, y, in_bounds)
                    || hover_keep_rects.iter().any(|&rc| rect_contains(rc, x, y)))
        });

        self.cursor_in_keep = cursor_in_keep;
        dirty |= self.sync_idle(ui, pinned, overlay_open, now);

        if pinned || ui.dragging_tab.is_some() || ui.compact_tabs_revealed {
            self.tabs_reveal_deadline = None;
        } else if self
            .tabs_reveal_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.tabs_reveal_deadline = None;
            ui.compact_tabs_revealed = true;
            dirty = true;
        }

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
            self.tabs_anim
                .step(&mut ui.compact_tabs_anim, now, reduce_motion);
        let (pill_changed, pill_animating) =
            self.pill_anim
                .step(&mut ui.compact_pill_anim, now, reduce_motion);
        dirty |= tabs_changed || pill_changed;

        CompactTickOutput {
            dirty,
            animating: tabs_animating || pill_animating,
            next_deadline: earliest(
                earliest(self.tabs_reveal_deadline, self.tabs_hide_deadline),
                self.idle_deadline_value(),
            ),
        }
    }

    /// Bande haute qui maintient la rangée : 6 px en Compact, 14 px (marge incluse) en Classique.
    fn in_top_band(classic: bool, y: f32, in_bounds: bool) -> bool {
        let h = if classic {
            CLASSIC_TABS_HOLD_H
        } else {
            COMPACT_TOP_EDGE_TRIGGER_H
        };
        in_bounds && (0.0..=h).contains(&y)
    }

    fn idle_deadline_value(&self) -> Option<Instant> {
        match self.idle {
            IdleState::Armed(deadline) => Some(deadline),
            _ => None,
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
        let a =
            self.tabs_anim
                .set_target(&mut ui.compact_tabs_anim, tabs_target, now, reduce_motion);
        let b =
            self.pill_anim
                .set_target(&mut ui.compact_pill_anim, pill_target, now, reduce_motion);
        changed || a || b
    }
}

fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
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
                classic_tabs_autohide: false,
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
                classic_tabs_autohide: false,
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
                classic_tabs_autohide: false,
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
                classic_tabs_autohide: false,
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
                classic_tabs_autohide: false,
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
                classic_tabs_autohide: false,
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
            classic_tabs_autohide: false,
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
        ctrl.tick(
            &mut ui,
            true,
            false,
            false,
            &keeps,
            released + TABS_HIDE_DELAY,
            false,
        );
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
                classic_tabs_autohide: false,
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
                classic_tabs_autohide: false,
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
                classic_tabs_autohide: false,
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
                classic_tabs_autohide: false,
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

    // ---------- Réduction après inactivité ----------

    const SEC: Duration = Duration::from_secs(1);

    struct Idle {
        ctrl: CompactController,
        ui: UiState,
        t0: Instant,
        tab: TabId,
        keeps: Vec<Rect>,
        pill: Rect,
    }

    impl Idle {
        fn new() -> Self {
            let t0 = Instant::now();
            Self {
                ctrl: CompactController::new(t0),
                ui: UiState::default(),
                t0,
                tab: TabId(7),
                keeps: sample_keep_rects(),
                pill: sample_pill(),
            }
        }

        fn sync_with(
            &mut self,
            engine: EngineKind,
            pinned: bool,
            overlay: bool,
            at: Duration,
        ) -> bool {
            self.ctrl.sync_active_tab(
                &mut self.ui,
                Some((self.tab, engine)),
                true,
                pinned,
                overlay,
                self.t0 + at,
                true,
            )
        }

        fn sync(&mut self, at: Duration) -> bool {
            self.sync_with(EngineKind::WebView, false, false, at)
        }

        fn mouse(&mut self, x: f32, y: f32, at: Duration) -> bool {
            let keeps = self.keeps.clone();
            self.ctrl.on_pointer(
                &mut self.ui,
                CompactPointerInput {
                    x,
                    y,
                    in_bounds: true,
                    compact_active: true,
                    classic_tabs_autohide: false,
                    pinned: false,
                    overlay_open: false,
                    hover_keep_rects: &keeps,
                    pill_rect: self.pill,
                    now: self.t0 + at,
                    reduce_motion: true,
                },
            )
        }

        fn tick(&mut self, at: Duration) -> CompactTickOutput {
            let keeps = self.keeps.clone();
            self.ctrl
                .tick(&mut self.ui, true, false, false, &keeps, self.t0 + at, true)
        }
    }

    #[test]
    fn idle_collapse_starts_at_display_and_fires_at_exactly_3s() {
        let mut h = Idle::new();
        // Dès l'affichage, sans le moindre mouvement : échéance posée une seule fois.
        h.sync(Duration::ZERO);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + IDLE_COLLAPSE_DELAY));
        assert!(!h.ui.compact_reading);

        let before = h.tick(IDLE_COLLAPSE_DELAY - Duration::from_millis(1));
        assert!(!h.ui.compact_reading);
        assert_eq!(before.next_deadline, Some(h.t0 + IDLE_COLLAPSE_DELAY));

        let fired = h.tick(IDLE_COLLAPSE_DELAY);
        assert!(fired.dirty);
        assert!(h.ui.compact_reading && h.ctrl.idle_collapsed());
        assert!(!h.ui.compact_pill_expanded);
        assert_eq!(h.ui.compact_pill_anim, 1.0, "même pastille que le scroll");
        assert_eq!(
            fired.next_deadline, None,
            "plus d'échéance : pas de polling"
        );
    }

    #[test]
    fn idle_collapse_uses_the_same_animated_pill_as_scroll() {
        let mut h = Idle::new();
        h.ctrl.sync_active_tab(
            &mut h.ui,
            Some((h.tab, EngineKind::Reader)),
            true,
            false,
            false,
            h.t0,
            false,
        );
        let keeps = h.keeps.clone();
        let at = h.t0 + IDLE_COLLAPSE_DELAY;
        let out = h
            .ctrl
            .tick(&mut h.ui, true, false, false, &keeps, at, false);
        assert!(h.ui.compact_reading && out.animating && h.ctrl.is_animating());
        h.ctrl.tick(
            &mut h.ui,
            true,
            false,
            false,
            &keeps,
            at + ANIM_DURATION,
            false,
        );
        assert_eq!(h.ui.compact_pill_anim, 1.0);
        assert!(!h.ctrl.is_animating());
    }

    #[test]
    fn movement_before_threshold_postpones_the_deadline() {
        let mut h = Idle::new();
        h.sync(Duration::ZERO);
        h.mouse(600.0, 400.0, 2 * SEC);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 5 * SEC));
        h.tick(3 * SEC);
        assert!(!h.ui.compact_reading);
        h.mouse(640.0, 420.0, 4 * SEC);
        h.tick(5 * SEC);
        assert!(!h.ui.compact_reading, "second report");
        h.tick(7 * SEC);
        assert!(h.ui.compact_reading);
    }

    #[test]
    fn identical_events_renders_and_jitter_do_not_rearm() {
        let mut h = Idle::new();
        h.sync(Duration::ZERO);
        h.mouse(600.0, 400.0, SEC);
        let armed = h.ctrl.idle_deadline();
        assert_eq!(armed, Some(h.t0 + 4 * SEC));
        // Doublon exact (moniteur global + CursorMoved), micro-tremblement, rendus répétés.
        h.mouse(600.0, 400.0, 2 * SEC);
        h.mouse(600.4, 400.3, 2 * SEC + Duration::from_millis(500));
        for ms in [2100, 2200, 2900] {
            h.sync(Duration::from_millis(ms));
            h.tick(Duration::from_millis(ms));
        }
        assert_eq!(h.ctrl.idle_deadline(), armed);
        h.tick(4 * SEC);
        assert!(h.ui.compact_reading);
    }

    #[test]
    fn real_activity_reshows_the_bar_only_after_an_idle_collapse() {
        let mut h = Idle::new();
        h.sync(Duration::ZERO);
        h.tick(3 * SEC);
        assert!(h.ui.compact_reading);
        // Mouvement réel : barre réaffichée et nouveau délai complet.
        assert!(h.mouse(300.0, 500.0, 10 * SEC));
        assert!(!h.ui.compact_reading && !h.ui.compact_pill_expanded);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 13 * SEC));
        h.tick(13 * SEC);
        assert!(h.ui.compact_reading);

        // Réduction causée par le scroll : l'activité ne réaffiche pas la barre.
        let mut s = Idle::new();
        s.sync(Duration::ZERO);
        s.ctrl.set_tab_reading(s.tab, true);
        s.sync(SEC);
        assert!(s.ui.compact_reading);
        assert_eq!(s.ctrl.idle_deadline(), None);
        s.mouse(300.0, 500.0, 2 * SEC);
        s.mouse(380.0, 520.0, 3 * SEC);
        assert!(s.ui.compact_reading, "réduction par scroll inchangée");
        // Retour en haut de page : l'inactivité repart depuis cet instant.
        s.ctrl.set_tab_reading(s.tab, false);
        s.sync(10 * SEC);
        assert!(!s.ui.compact_reading);
        assert_eq!(s.ctrl.idle_deadline(), Some(s.t0 + 13 * SEC));
    }

    #[test]
    fn scroll_collapse_overrides_an_idle_collapse_and_keeps_hysteresis() {
        let mut h = Idle::new();
        h.sync(Duration::ZERO);
        h.tick(3 * SEC);
        assert!(h.ctrl.idle_collapsed());
        assert!(h.ctrl.update_reader_scroll(h.tab, 57.0));
        h.sync(4 * SEC);
        assert!(!h.ctrl.idle_collapsed(), "la cause est désormais le scroll");
        h.mouse(10.0, 300.0, 5 * SEC);
        assert!(h.ui.compact_reading);
        // Hystérésis conservée : 10 px reste en lecture, 2 px en sort.
        assert!(!h.ctrl.update_reader_scroll(h.tab, 10.0));
        h.sync(6 * SEC);
        assert!(h.ui.compact_reading);
        assert!(h.ctrl.update_reader_scroll(h.tab, 2.0));
        h.sync(7 * SEC);
        assert!(!h.ui.compact_reading);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 10 * SEC));
    }

    #[test]
    fn pill_hover_always_reopens_even_without_movement() {
        let mut h = Idle::new();
        h.pill = rect(540.0, 300.0, 200.0, 28.0);
        h.sync(Duration::ZERO);
        h.mouse(600.0, 310.0, SEC);
        h.tick(4 * SEC);
        assert!(h.ui.compact_reading && !h.ui.compact_pill_expanded);
        // Doublon exact (aucun mouvement réel) mais survol de la pastille : elle se rouvre.
        assert!(h.mouse(600.0, 310.0, 5 * SEC));
        assert!(h.ui.compact_pill_expanded && h.ui.compact_reading);
        assert!(
            h.ctrl.idle_collapsed(),
            "pas d'activité : toujours réduit pour inactivité"
        );
        // Un vrai mouvement hors pastille réaffiche la barre.
        h.mouse(100.0, 600.0, 6 * SEC);
        assert!(!h.ui.compact_reading && !h.ui.compact_pill_expanded);
    }

    #[test]
    fn excluded_states_never_arm_the_idle_collapse() {
        let at = Duration::ZERO;
        // Moteur non web, mode non compact.
        let mut h = Idle::new();
        h.sync_with(EngineKind::Native, false, false, at);
        assert_eq!(h.ctrl.idle_deadline(), None);
        assert_eq!(h.tick(5 * SEC).next_deadline, None);
        assert!(!h.ui.compact_reading);
        // Épinglé.
        let mut h = Idle::new();
        h.sync_with(EngineKind::WebView, true, false, at);
        assert_eq!(h.ctrl.idle_deadline(), None);
        // Menu / overlay / omnibox.
        let mut h = Idle::new();
        h.sync_with(EngineKind::Reader, false, true, at);
        assert_eq!(h.ctrl.idle_deadline(), None);
        // Saisie (recherche dans la page…) ou glissement (panneau, séparateur, favori).
        let mut h = Idle::new();
        h.ctrl.set_idle_input_blocked(true);
        h.sync(at);
        assert_eq!(h.ctrl.idle_deadline(), None);
        // Glissement d'onglet.
        let mut h = Idle::new();
        h.ui.dragging_tab = Some(h.tab);
        h.sync(at);
        assert_eq!(h.ctrl.idle_deadline(), None);
        // Barre d'onglets révélée.
        let mut h = Idle::new();
        h.ui.compact_tabs_revealed = true;
        h.sync(at);
        assert_eq!(h.ctrl.idle_deadline(), None);
        // Mode non compact.
        let mut h = Idle::new();
        h.ctrl.sync_active_tab(
            &mut h.ui,
            Some((h.tab, EngineKind::WebView)),
            false,
            false,
            false,
            h.t0,
            true,
        );
        assert_eq!(h.ctrl.idle_deadline(), None);
    }

    #[test]
    fn exclusions_that_start_later_cancel_and_restart_the_cycle() {
        let mut h = Idle::new();
        h.sync(Duration::ZERO);
        h.tick(3 * SEC);
        assert!(h.ui.compact_reading);
        // Un overlay s'ouvre : la barre revient, plus d'échéance.
        h.sync_with(EngineKind::WebView, false, true, 4 * SEC);
        assert!(!h.ui.compact_reading);
        assert_eq!(h.ctrl.idle_deadline(), None);
        // Fermeture : nouveau cycle complet depuis l'instant de fermeture.
        h.sync(5 * SEC);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 8 * SEC));
        // Saisie en cours : suspend, puis repart.
        h.ctrl.set_idle_input_blocked(true);
        h.sync(6 * SEC);
        assert_eq!(h.ctrl.idle_deadline(), None);
        h.ctrl.set_idle_input_blocked(false);
        h.sync(7 * SEC);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 10 * SEC));
    }

    #[test]
    fn tab_switch_navigation_engine_and_mode_changes_reset_the_cycle() {
        let mut h = Idle::new();
        h.sync(Duration::ZERO);
        h.tick(3 * SEC);
        assert!(h.ui.compact_reading);
        // Changement d'onglet.
        h.tab = TabId(8);
        h.sync(4 * SEC);
        assert!(!h.ui.compact_reading);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 7 * SEC));
        // Navigation : la réduction est annulée et un nouveau délai repart.
        h.tick(7 * SEC);
        assert!(h.ui.compact_reading);
        assert!(h.ctrl.reset_tab_idle(h.tab));
        h.sync(8 * SEC);
        assert!(!h.ui.compact_reading);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 11 * SEC));
        // Navigation d'un autre onglet : sans effet.
        assert!(!h.ctrl.reset_tab_idle(TabId(99)));
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 11 * SEC));
        // Changement de moteur (Reader) puis page interne : cycle neuf puis arrêt.
        h.sync_with(EngineKind::Reader, false, false, 9 * SEC);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 12 * SEC));
        h.sync_with(EngineKind::Native, false, false, 10 * SEC);
        assert_eq!(h.ctrl.idle_deadline(), None);
        // Changement de mode (compact → classique).
        h.sync_with(EngineKind::WebView, false, false, 11 * SEC);
        h.tick(14 * SEC);
        assert!(h.ui.compact_reading);
        h.ctrl
            .on_layout_changed(&mut h.ui, false, false, false, h.t0 + 15 * SEC, true);
        assert!(!h.ui.compact_reading);
        assert_eq!(h.ctrl.idle_deadline(), None);
        assert!(!h.ctrl.needs_idle_tracking());
    }

    #[test]
    fn deadline_while_hovering_chrome_waits_for_real_movement() {
        let mut h = Idle::new();
        h.sync(Duration::ZERO);
        // Curseur dans la zone de survol conservée (barre) à l'échéance.
        h.mouse(600.0, 20.0, SEC);
        h.ui.compact_tabs_revealed = false;
        h.sync(SEC);
        let out = h.tick(5 * SEC);
        assert!(!h.ui.compact_reading, "survol du chrome : pas de réduction");
        assert_eq!(
            out.next_deadline, None,
            "en attente d'un mouvement, sans polling"
        );
        // Le curseur quitte le chrome : nouveau délai complet.
        h.mouse(600.0, 600.0, 6 * SEC);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 9 * SEC));
        h.tick(9 * SEC);
        assert!(h.ui.compact_reading);
    }

    #[test]
    fn activity_without_position_reports_the_deadline_and_reshows() {
        let mut h = Idle::new();
        h.sync(Duration::ZERO);
        assert!(!h
            .ctrl
            .on_activity(&mut h.ui, false, false, h.t0 + 2 * SEC, true));
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 5 * SEC));
        h.tick(5 * SEC);
        assert!(h.ui.compact_reading);
        assert!(h
            .ctrl
            .on_activity(&mut h.ui, false, false, h.t0 + 6 * SEC, true));
        assert!(!h.ui.compact_reading);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 9 * SEC));
    }

    #[test]
    fn tick_reports_the_earliest_of_idle_and_tab_hide_deadlines() {
        let mut h = Idle::new();
        h.sync(Duration::ZERO);
        // Onglets révélés puis quittés : le masquage (350 ms) précède l'inactivité.
        h.mouse(600.0, 2.0, SEC);
        assert!(h.ui.compact_tabs_revealed);
        h.mouse(600.0, 500.0, SEC + Duration::from_millis(10));
        let out = h.tick(SEC + Duration::from_millis(20));
        assert_eq!(out.next_deadline, h.ctrl.tabs_hide_deadline());
        let hidden = h.tick(SEC + TABS_HIDE_DELAY + Duration::from_millis(20));
        assert!(!h.ui.compact_tabs_revealed);
        // Une fois masquées, l'inactivité repart (aucune réduction pendant la révélation).
        assert_eq!(hidden.next_deadline, None);
        h.sync(SEC + TABS_HIDE_DELAY + Duration::from_millis(30));
        assert_eq!(
            h.ctrl.idle_deadline(),
            Some(h.t0 + SEC + TABS_HIDE_DELAY + Duration::from_millis(30) + IDLE_COLLAPSE_DELAY)
        );
    }

    /// Survol du chrome à l'échéance (`Held`), puis curseur parti sans mouvement visible.
    fn held_over_chrome() -> Idle {
        let mut h = Idle::new();
        h.sync(Duration::ZERO);
        h.mouse(600.0, 20.0, SEC);
        h.ui.compact_tabs_revealed = false;
        h.sync(SEC);
        assert_eq!(h.tick(5 * SEC).next_deadline, None, "Held : en attente");
        assert!(h.ctrl.needs_idle_tracking());
        h
    }

    #[test]
    fn leaving_the_chrome_towards_the_webview_rearms_without_residual_held() {
        // Windows : WebView2 absorbe `CursorMoved`, winit n'envoie que `CursorLeft`.
        let mut h = held_over_chrome();
        let keeps = h.keeps.clone();
        h.ctrl.on_pointer(
            &mut h.ui,
            CompactPointerInput {
                x: 600.0,
                y: 20.0,
                in_bounds: false,
                compact_active: true,
                classic_tabs_autohide: false,
                pinned: false,
                overlay_open: false,
                hover_keep_rects: &keeps,
                pill_rect: h.pill,
                now: h.t0 + 6 * SEC,
                reduce_motion: true,
            },
        );
        assert_eq!(
            h.ctrl.idle_deadline(),
            Some(h.t0 + 9 * SEC),
            "nouveau délai complet"
        );
        assert!(!h.tick(9 * SEC - Duration::from_millis(1)).dirty);
        assert!(!h.ui.compact_reading);
        h.tick(9 * SEC);
        assert!(h.ui.compact_reading, "page immobile 3 s → pastille");
    }

    #[test]
    fn held_is_released_by_tick_when_the_keep_zone_disappears() {
        // La zone conservée sous le curseur disparaît (disposition changée) sans mouvement.
        let mut h = held_over_chrome();
        h.keeps.clear();
        let out = h.tick(7 * SEC);
        assert_eq!(out.next_deadline, Some(h.t0 + 10 * SEC));
        h.tick(10 * SEC);
        assert!(h.ui.compact_reading);
        // Tant que le curseur reste dans la zone conservée, aucune échéance n'est reposée.
        let mut still_hovering = held_over_chrome();
        assert_eq!(still_hovering.tick(20 * SEC).next_deadline, None);
        assert!(!still_hovering.ui.compact_reading);
    }

    #[test]
    fn split_reader_wheel_keeps_scroll_per_tab_and_counts_as_activity() {
        let mut h = Idle::new();
        h.sync_with(EngineKind::Reader, false, false, Duration::ZERO);
        // Molette sur un panneau Reader voisin (non actif) : seul son état « lecture » change.
        let neighbour = TabId(8);
        assert!(h.ctrl.update_reader_scroll(neighbour, 120.0));
        assert!(h.ctrl.tab_reading(neighbour));
        assert!(!h.ctrl.tab_reading(h.tab));
        h.sync_with(EngineKind::Reader, false, false, 2 * SEC);
        assert!(
            !h.ui.compact_reading,
            "la barre de l'onglet actif reste visible"
        );
        // …mais la molette reste une activité réelle de la fenêtre : échéance reportée.
        h.ctrl
            .on_activity(&mut h.ui, false, false, h.t0 + 2 * SEC, true);
        assert_eq!(h.ctrl.idle_deadline(), Some(h.t0 + 5 * SEC));
        h.tick(5 * SEC);
        assert!(
            h.ui.compact_reading,
            "puis réduction après 3 s d'immobilité"
        );
        assert!(!h.ctrl.tab_reading(h.tab));
    }

    #[test]
    fn raw_motion_gate_admits_at_most_one_sample_per_period() {
        let t0 = Instant::now();
        let sample = Duration::from_millis(IDLE_MONITOR_SAMPLE_MS);
        let mut gate = IdleMotionGate::default();
        assert!(gate.admit(t0));
        // Souris 1000 Hz : les mouvements intermédiaires sont ignorés sans appel système.
        for ms in 1..IDLE_MONITOR_SAMPLE_MS {
            assert!(!gate.admit(t0 + Duration::from_millis(ms)));
        }
        assert!(gate.admit(t0 + sample));
        assert!(!gate.admit(t0 + sample + Duration::from_millis(99)));
        assert!(gate.admit(t0 + 2 * sample + Duration::from_millis(5)));
        // Horloge non monotone (événements réordonnés) : pas de panique, pas d'admission.
        assert!(!gate.admit(t0));
    }

    // ---------- Raccord état replié → déplié → hit-test ----------

    /// Cadre réel du mode Compact macOS pour l'état d'interface courant.
    fn compact_frame(
        browser: &imagine_core::BrowserState,
        ui: &UiState,
        separate_layer: bool,
    ) -> imagine_ui::FrameOutput {
        imagine_ui::build_frame(&imagine_ui::RenderInput {
            browser,
            ui,
            theme: imagine_core::ResolvedTheme::Light,
            chrome_translucent_effective: browser.settings.chrome_translucent,
            platform: imagine_ui::PlatformChrome::MacOs,
            memory: imagine_platform::MemorySnapshot {
                app_bytes: 0,
                web_subprocesses_bytes: 0,
                total_bytes: 0,
                subprocess_count: 0,
                pressure: imagine_core::MemoryPressure::Normal,
                metric_name: "test",
            },
            reader_doc: None,
            pane_reader_docs: &[],
            pane_reader_scrolls: &[],
            width: 1280.0,
            height: 800.0,
            resize_inset: 0.0,
            inline_overlay: false,
            overlay_opaque: false,
            floating_separate_layer: separate_layer,
            native_glass_active: false,
            data: imagine_ui::PageData::default(),
        })
    }

    #[test]
    fn collapsed_compact_reveals_on_top_hover_then_empty_bar_drags_but_tabs_do_not() {
        use imagine_core::{BrowserState, LayoutMode};
        use imagine_ui::UiAction;

        for separate_layer in [false, true] {
            let mut browser = BrowserState::new_with_defaults(0);
            browser.settings.layout = LayoutMode::Compact;
            browser.settings.compact_tabs_pinned = false;
            let first = browser.open_url_in_new_tab("http://example.com", 0);
            let second = browser.open_url_in_new_tab("http://example.org", 1);
            let hit = |f: &imagine_ui::FrameOutput, x: f32, y: f32| {
                f.hit_test_floating(x, y).or_else(|| f.hit_test_main(x, y))
            };
            let ctx = format!("couche séparée={separate_layer}");

            // Replié : aucun onglet cliquable, aucun déplacement de fenêtre sous le curseur.
            let t0 = Instant::now();
            let mut ctrl = CompactController::new(t0);
            let mut ui = UiState::default();
            let collapsed = compact_frame(&browser, &ui, separate_layer);
            assert!(!collapsed.compact_tabs_visible, "{ctx}");
            let probe = hit(&collapsed, 640.0, 20.0);
            assert!(
                !matches!(
                    probe,
                    Some(UiAction::ActivateTab(_) | UiAction::StartWindowDrag)
                ),
                "{ctx} {probe:?}"
            );

            // Survol du bord haut : révélation, puis animation jusqu'à l'état déplié.
            let pointer =
                |ctrl: &mut CompactController, ui: &mut UiState, x, y, now, keeps: &[Rect]| {
                    ctrl.on_pointer(
                        ui,
                        CompactPointerInput {
                            x,
                            y,
                            in_bounds: true,
                            compact_active: true,
                            classic_tabs_autohide: false,
                            pinned: false,
                            overlay_open: false,
                            hover_keep_rects: keeps,
                            pill_rect: sample_pill(),
                            now,
                            reduce_motion: false,
                        },
                    )
                };
            let reveal_at = t0 + Duration::from_millis(10);
            assert!(
                pointer(&mut ctrl, &mut ui, 640.0, 2.0, reveal_at, &[]),
                "{ctx}"
            );
            assert!(ui.compact_tabs_revealed, "{ctx}");
            let mut frames = Vec::new();
            for step in [0u64, 70, 140, 210, 400] {
                let now = reveal_at + Duration::from_millis(step);
                ctrl.tick(&mut ui, true, false, false, &[], now, false);
                frames.push((
                    ui.compact_tabs_anim,
                    compact_frame(&browser, &ui, separate_layer),
                ));
            }
            assert!(
                frames.windows(2).all(|w| w[0].0 <= w[1].0),
                "{ctx} animation monotone"
            );
            assert!((ui.compact_tabs_anim - 1.0).abs() < 1e-4, "{ctx}");

            let (_, open) = frames.last().unwrap();
            assert!(open.compact_tabs_visible, "{ctx}");
            let center = |r: Rect| (r.x + r.width / 2.0, r.y + r.height / 2.0);
            let tab_ids: Vec<TabId> = open.tab_rects.iter().map(|(id, _)| *id).collect();
            assert!(
                tab_ids.contains(&first) && tab_ids.contains(&second),
                "{ctx}"
            );

            // Déplié : viser un onglet l'active, jamais de déplacement de fenêtre.
            for &(id, rc) in &open.tab_rects {
                let (x, y) = center(rc);
                assert_eq!(hit(open, x, y), Some(UiAction::ActivateTab(id)), "{ctx}");
                // Les bords de l'onglet restent des cibles d'onglet (pas de fond de barre).
                for dx in [0.5, rc.width - 0.5] {
                    assert_ne!(
                        hit(open, rc.x + dx, y),
                        Some(UiAction::StartWindowDrag),
                        "{ctx} bord {id:?}"
                    );
                }
            }
            // Fond libre de la barre, entre le « + » et les contrôles de droite : déplacement.
            let hits = || open.floating_hit_boxes.iter().chain(open.hit_boxes.iter());
            let plus = hits().find(|h| h.action == UiAction::NewTab).unwrap().rect;
            let drag_x = plus.x + plus.width + 4.0;
            let next_control = hits()
                .filter(|h| {
                    h.action != UiAction::StartWindowDrag && h.rect.y < 38.0 && h.rect.x >= drag_x
                })
                .map(|h| h.rect.x)
                .fold(1280.0, f32::min);
            assert!(
                next_control > drag_x + 8.0,
                "{ctx} aucun fond libre entre onglets et contrôles"
            );
            for x in [drag_x, (drag_x + next_control) / 2.0, next_control - 2.0] {
                assert_eq!(
                    hit(open, x, 20.0),
                    Some(UiAction::StartWindowDrag),
                    "{ctx} fond libre x={x}"
                );
            }
            let tab_a = open.tab_rects[0].1;

            // Pendant l'animation : un onglet déjà visible reste une cible d'onglet.
            for (anim, f) in frames.iter().filter(|(a, _)| *a > 0.0) {
                if let Some((_, rc)) = f.tab_rects.iter().find(|(t, _)| *t == first) {
                    let visible_y = rc.y + rc.height - 0.5;
                    if visible_y > 0.0 && visible_y < f.tab_bar_rect.y + f.tab_bar_rect.height {
                        let (x, _) = center(*rc);
                        assert_ne!(
                            hit(f, x, visible_y),
                            Some(UiAction::StartWindowDrag),
                            "{ctx} anim={anim}"
                        );
                    }
                }
            }

            // Sortie du survol : après le délai, la barre se replie et le hit-test aussi.
            let keeps = [open.tab_bar_rect];
            let away = reveal_at + Duration::from_millis(500);
            pointer(&mut ctrl, &mut ui, 640.0, 400.0, away, &keeps);
            let hide_at = away + TABS_HIDE_DELAY + Duration::from_millis(1);
            ctrl.tick(&mut ui, true, false, false, &keeps, hide_at, false);
            assert!(!ui.compact_tabs_revealed, "{ctx}");
            ctrl.tick(
                &mut ui,
                true,
                false,
                false,
                &keeps,
                hide_at + ANIM_DURATION,
                false,
            );
            assert!(ui.compact_tabs_anim.abs() < 1e-4, "{ctx}");
            let closed = compact_frame(&browser, &ui, separate_layer);
            assert!(!closed.compact_tabs_visible, "{ctx}");
            let (x, y) = center(tab_a);
            assert_ne!(
                hit(&closed, x, y),
                Some(UiAction::ActivateTab(first)),
                "{ctx} replié"
            );
        }
    }

    #[test]
    fn classic_edge_limits_and_compact_stays_immediate() {
        let ms = Duration::from_millis;
        let pill = sample_pill();
        let at = |classic: bool, y: f32, now: Instant| CompactPointerInput {
            x: 400.0,
            y,
            in_bounds: true,
            compact_active: true,
            classic_tabs_autohide: classic,
            pinned: false,
            overlay_open: false,
            hover_keep_rects: &[],
            pill_rect: pill,
            now,
            reduce_motion: true,
        };
        let t0 = Instant::now();

        // Classique : y=10 arme 70 ms, la marge (14) conserve l'échéance, y=15 l'annule.
        let mut ctrl = CompactController::new(t0);
        let mut ui = UiState::default();
        ctrl.on_pointer(&mut ui, at(true, 13.0, t0));
        assert_eq!(
            ctrl.tick(&mut ui, true, false, false, &[], t0, true)
                .next_deadline,
            None
        );
        ctrl.on_pointer(&mut ui, at(true, 10.0, t0 + ms(10)));
        ctrl.on_pointer(&mut ui, at(true, 14.0, t0 + ms(50)));
        let held = ctrl.tick(&mut ui, true, false, false, &[], t0 + ms(60), true);
        assert_eq!(held.next_deadline, Some(t0 + ms(80)));
        ctrl.on_pointer(&mut ui, at(true, 15.0, t0 + ms(65)));
        let off = ctrl.tick(&mut ui, true, false, false, &[], t0 + ms(80), true);
        assert_eq!(off.next_deadline, None);
        assert!(!ui.compact_tabs_revealed);

        // Mouvement réel (reduce_motion=false) : y=10 puis y=14 sans rectangles. La révélation
        // à 170 ms lance l'animation sans minuterie de masquage, jusqu'à ANIM_DURATION.
        let animated = |y: f32, now: Instant| CompactPointerInput {
            reduce_motion: false,
            ..at(true, y, now)
        };
        let tick = |ctrl: &mut CompactController, ui: &mut UiState, now: Instant| {
            ctrl.tick(ui, true, false, false, &[], now, false)
        };
        ctrl.on_pointer(&mut ui, animated(10.0, t0 + ms(100)));
        ctrl.on_pointer(&mut ui, animated(14.0, t0 + ms(120)));
        let shown = tick(&mut ctrl, &mut ui, t0 + ms(170));
        assert!(ui.compact_tabs_revealed);
        assert!(shown.animating && ui.compact_tabs_anim < 1.0);
        assert_eq!(
            (shown.next_deadline, ctrl.tabs_hide_deadline()),
            (None, None)
        );
        let mid = tick(&mut ctrl, &mut ui, t0 + ms(170) + ANIM_DURATION / 2);
        assert!(mid.animating && ui.compact_tabs_anim > 0.0 && ui.compact_tabs_anim < 1.0);
        assert_eq!((mid.next_deadline, ctrl.tabs_hide_deadline()), (None, None));
        let end = tick(&mut ctrl, &mut ui, t0 + ms(170) + ANIM_DURATION);
        assert!(!end.animating && (ui.compact_tabs_anim - 1.0).abs() < 1e-4);
        assert!(ui.compact_tabs_revealed);
        assert_eq!((end.next_deadline, ctrl.tabs_hide_deadline()), (None, None));

        // Compact : 6 px, révélation immédiate, y=7 hors zone.
        let mut ctrl = CompactController::new(t0);
        let mut ui = UiState::default();
        ctrl.on_pointer(&mut ui, at(false, 7.0, t0));
        assert!(!ui.compact_tabs_revealed);
        ctrl.on_pointer(&mut ui, at(false, 6.0, t0));
        assert!(ui.compact_tabs_revealed);
    }
}
