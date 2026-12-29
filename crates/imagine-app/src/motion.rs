//! Moteur d'animation zéro-allocation à capacité fixe (16 canaux typés).

use std::time::{Duration, Instant};

use imagine_ui::tokens::{ease_in_out_cubic, ease_out_cubic};
use imagine_ui::MotionSnapshot;

pub(crate) const MAX_TRANSITIONS: usize = 16;

/// Canaux d'animation typés de la fenêtre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum AnimKey {
    MainMenu,
    Omnibox,
    Dialog,
    Toast,
    FindBar,
    PasswordBar,
    PageTransition,
    TabIndicator,
    Toggle(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Curve {
    #[default]
    EaseOutCubic,
    EaseInOutCubic,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Transition {
    key: AnimKey,
    from: f32,
    to: f32,
    current: f32,
    started_at: Instant,
    duration_ms: u32,
    curve: Curve,
    active: bool,
}

/// Tableau fixe sans allocation dynamique par image.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MotionEngine {
    slots: [Option<Transition>; MAX_TRANSITIONS],
}

impl MotionEngine {
    pub(crate) fn start(
        &mut self,
        key: AnimKey,
        from: f32,
        to: f32,
        duration: Duration,
        now: Instant,
        reduced_motion: bool,
    ) {
        self.start_inner(
            key,
            (from, to),
            duration,
            Curve::EaseOutCubic,
            now,
            reduced_motion,
        );
    }

    pub(crate) fn start_ease_in_out(
        &mut self,
        key: AnimKey,
        from: f32,
        to: f32,
        duration: Duration,
        now: Instant,
        reduced_motion: bool,
    ) {
        self.start_inner(
            key,
            (from, to),
            duration,
            Curve::EaseInOutCubic,
            now,
            reduced_motion,
        );
    }

    fn start_inner(
        &mut self,
        key: AnimKey,
        (from, to): (f32, f32),
        duration: Duration,
        curve: Curve,
        now: Instant,
        reduced_motion: bool,
    ) {
        let index = self.allocate_slot(key);
        let duration_ms = duration.as_millis().min(u32::MAX as u128) as u32;
        let instant = reduced_motion || duration_ms == 0 || (from - to).abs() <= 1e-5;
        self.slots[index] = Some(Transition {
            key,
            from: if instant { to } else { from },
            to,
            current: if instant { to } else { from },
            started_at: now,
            duration_ms: if instant { 0 } else { duration_ms },
            curve,
            active: !instant,
        });
    }

    /// Avance toutes les transitions actives ; retourne `true` si une valeur a changé.
    pub(crate) fn step(&mut self, now: Instant, reduced_motion: bool) -> bool {
        let mut dirty = false;
        for transition in self.slots.iter_mut().flatten() {
            if !transition.active {
                continue;
            }
            let duration = Duration::from_millis(u64::from(transition.duration_ms));
            let elapsed = now.saturating_duration_since(transition.started_at);
            if reduced_motion || elapsed >= duration {
                transition.active = false;
                transition.current = transition.to;
                dirty = true;
            } else {
                let raw = elapsed.as_secs_f32() / duration.as_secs_f32();
                let eased = match transition.curve {
                    Curve::EaseOutCubic => ease_out_cubic(raw),
                    Curve::EaseInOutCubic => ease_in_out_cubic(raw),
                };
                transition.current = transition.from + (transition.to - transition.from) * eased;
                dirty = true;
            }
        }
        dirty
    }

    #[cfg(test)]
    pub(crate) fn value(&self, key: AnimKey) -> f32 {
        self.value_or(key, 0.0)
    }

    pub(crate) fn value_or(&self, key: AnimKey, default: f32) -> f32 {
        self.slots
            .iter()
            .flatten()
            .find(|t| t.key == key)
            .map_or(default, |t| t.current)
    }

    pub(crate) fn is_animating(&self) -> bool {
        self.slots.iter().flatten().any(|t| t.active)
    }

    pub(crate) fn cancel(&mut self, key: AnimKey) -> bool {
        let mut removed = false;
        for slot in &mut self.slots {
            if slot.is_some_and(|t| t.key == key) {
                *slot = None;
                removed = true;
            }
        }
        removed
    }

    pub(crate) fn sync_snapshot(&self, snapshot: &mut MotionSnapshot) {
        snapshot.main_menu = self.value_or(AnimKey::MainMenu, 1.0);
        snapshot.omnibox = self.value_or(AnimKey::Omnibox, 1.0);
        snapshot.dialog = self.value_or(AnimKey::Dialog, 1.0);
        snapshot.toast = self.value_or(AnimKey::Toast, 1.0);
        snapshot.find_bar = self.value_or(AnimKey::FindBar, 1.0);
        snapshot.password_bar = self.value_or(AnimKey::PasswordBar, 1.0);
        snapshot.page_transition = self.value_or(AnimKey::PageTransition, 1.0);
        snapshot.tab_indicator = self.value_or(AnimKey::TabIndicator, 1.0);
        snapshot.clear_toggles();
        for transition in self.slots.iter().flatten() {
            if transition.active {
                if let AnimKey::Toggle(tag) = transition.key {
                    snapshot.set_toggle(tag, transition.current);
                }
            }
        }
    }

    fn allocate_slot(&self, key: AnimKey) -> usize {
        if let Some(i) = self
            .slots
            .iter()
            .position(|slot| slot.is_some_and(|t| t.key == key))
        {
            return i;
        }
        if let Some(i) = self.slots.iter().position(Option::is_none) {
            return i;
        }
        // Préfère remplacer une transition déjà terminée avant d'évincer la plus ancienne active.
        if let Some(i) = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| slot.filter(|t| !t.active).map(|t| (i, t.started_at)))
            .min_by_key(|&(_, started)| started)
            .map(|(i, _)| i)
        {
            return i;
        }
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| slot.map(|t| (i, t.started_at)))
            .min_by_key(|&(_, started)| started)
            .map_or(0, |(i, _)| i)
    }
}

#[cfg(test)]
mod tests {
    use imagine_ui::tokens::MotionDuration;

    use super::*;

    #[test]
    fn motion_engine_fits_under_one_kilobyte() {
        let size = std::mem::size_of::<MotionEngine>();
        eprintln!("MotionEngine: {size} octets");
        assert!(size <= 1024, "taille MotionEngine = {size} octets (> 1024)");
    }

    #[test]
    fn transition_advances_eases_and_converges_to_idle() {
        let now = Instant::now();
        let mut engine = MotionEngine::default();
        assert!(!engine.is_animating());

        engine.start(
            AnimKey::MainMenu,
            0.0,
            1.0,
            MotionDuration::NORMAL,
            now,
            false,
        );
        assert!(engine.is_animating());
        assert_eq!(engine.value(AnimKey::MainMenu), 0.0);

        assert!(engine.step(now + MotionDuration::NORMAL / 2, false));
        assert!((engine.value(AnimKey::MainMenu) - 0.875).abs() < 1e-4);
        assert!(engine.is_animating());

        assert!(engine.step(now + MotionDuration::NORMAL, false));
        assert_eq!(engine.value(AnimKey::MainMenu), 1.0);
        assert!(!engine.is_animating());

        // Une fois posée, aucune nouvelle image n'est demandée.
        assert!(!engine.step(now + MotionDuration::NORMAL * 2, false));
    }

    #[test]
    fn reduced_motion_snaps_immediately_at_start_and_in_flight() {
        let now = Instant::now();
        let mut engine = MotionEngine::default();

        engine.start(AnimKey::Omnibox, 0.0, 1.0, MotionDuration::FAST, now, true);
        assert!(!engine.is_animating());
        assert_eq!(engine.value(AnimKey::Omnibox), 1.0);
        assert!(!engine.step(now, true));

        engine.start(
            AnimKey::Dialog,
            0.0,
            1.0,
            MotionDuration::NORMAL,
            now,
            false,
        );
        assert!(engine.is_animating());
        assert!(engine.step(now + Duration::from_millis(20), true));
        assert!(!engine.is_animating());
        assert_eq!(engine.value(AnimKey::Dialog), 1.0);
    }

    #[test]
    fn cancel_and_fixed_capacity_replace_cleanly_without_allocating() {
        let now = Instant::now();
        let mut engine = MotionEngine::default();

        engine.start(AnimKey::Toast, 0.0, 1.0, MotionDuration::FAST, now, false);
        assert!(engine.cancel(AnimKey::Toast));
        assert!(!engine.cancel(AnimKey::Toast));
        assert!(!engine.is_animating());
        assert_eq!(engine.value(AnimKey::Toast), 0.0);

        for i in 0..24_u64 {
            engine.start_ease_in_out(
                AnimKey::Toggle(i),
                0.0,
                1.0,
                MotionDuration::FAST,
                now + Duration::from_millis(i),
                false,
            );
        }
        assert!(engine.is_animating());
        assert_eq!(engine.value(AnimKey::Toggle(23)), 0.0);

        let mut snap = MotionSnapshot::default();
        assert_eq!(snap.tab_indicator, 1.0);
        engine.start_ease_in_out(
            AnimKey::TabIndicator,
            0.0,
            1.0,
            MotionDuration::FAST,
            now,
            false,
        );
        engine.step(now + MotionDuration::FAST / 2, false);
        engine.sync_snapshot(&mut snap);
        assert!((snap.tab_indicator - 0.5).abs() < 1e-4);
        assert_eq!(snap.main_menu, 1.0);

        // Export sans allocation des interrupteurs actifs puis retour au repos.
        let mut toggle_engine = MotionEngine::default();
        toggle_engine.start_ease_in_out(
            AnimKey::Toggle(42),
            0.0,
            1.0,
            MotionDuration::FAST,
            now,
            false,
        );
        toggle_engine.step(now + MotionDuration::FAST / 2, false);
        toggle_engine.sync_snapshot(&mut snap);
        assert!((snap.toggle_value(42, true) - 0.5).abs() < 1e-4);
        toggle_engine.step(now + MotionDuration::FAST, false);
        toggle_engine.sync_snapshot(&mut snap);
        assert_eq!(snap.toggle_value(42, true), 1.0);
        assert_eq!(snap.toggle_value(42, false), 0.0);
        assert!(!toggle_engine.is_animating());
    }
}
