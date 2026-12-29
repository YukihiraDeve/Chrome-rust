//! Transitions de géométrie des panneaux de la Vue Partagée.

use std::time::{Duration, Instant};

use imagine_core::TabId;
use imagine_engine::Rect;
use imagine_ui::tokens::{ease_out_cubic, MotionDuration};
use imagine_ui::UiState;

pub(crate) const ANIM_DURATION: Duration = MotionDuration::NORMAL;

#[derive(Default)]
pub(crate) struct SplitAnimator {
    started: Option<Instant>,
    panes: Vec<(TabId, Rect, Rect)>,
}

impl SplitAnimator {
    pub(crate) fn start(
        &mut self,
        from: &[(TabId, Rect)],
        to: &[(TabId, Rect)],
        fallback_spawn: Option<Rect>,
        now: Instant,
        reduce_motion: bool,
    ) {
        self.panes.clear();
        if !reduce_motion {
            self.panes
                .extend(to.iter().copied().map(|(tab, destination)| {
                    let origin = from.iter().find(|&&(id, _)| id == tab).map_or_else(
                        || {
                            fallback_spawn.unwrap_or_else(|| Rect {
                                y: destination.y + destination.height.min(20.0),
                                height: (destination.height - 20.0).max(0.0),
                                ..destination
                            })
                        },
                        |&(_, rect)| rect,
                    );
                    (tab, origin, destination)
                }));
        }
        self.started = self
            .panes
            .iter()
            .any(|&(_, from, to)| from != to)
            .then_some(now);
    }

    pub(crate) fn is_animating(&self) -> bool {
        self.started.is_some()
    }

    pub(crate) fn step(
        &mut self,
        ui: &mut UiState,
        now: Instant,
        reduce_motion: bool,
    ) -> (bool, bool) {
        if let Some(started) = self.started.filter(|_| !reduce_motion) {
            let elapsed = now.saturating_duration_since(started);
            if elapsed < ANIM_DURATION {
                let t = elapsed.as_secs_f32() / ANIM_DURATION.as_secs_f32();
                let eased = ease_out_cubic(t);
                ui.split_animated_panes.clear();
                for &(tab, from, to) in &self.panes {
                    ui.split_animated_panes
                        .insert(tab, interpolate(from, to, eased));
                }
                return (true, true);
            }
        }
        (self.cancel(ui), false)
    }

    pub(crate) fn cancel(&mut self, ui: &mut UiState) -> bool {
        self.started = None;
        self.panes.clear();
        let dirty = !ui.split_animated_panes.is_empty();
        ui.split_animated_panes.clear();
        dirty
    }
}

fn interpolate(from: Rect, to: Rect, t: f32) -> Rect {
    let lerp = |a, b| a + (b - a) * t;
    Rect {
        x: lerp(from.x, to.x),
        y: lerp(from.y, to.y),
        width: lerp(from.width, to.width),
        height: lerp(from.height, to.height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAB: TabId = TabId(1);
    const FROM: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 200.0,
        height: 100.0,
    };
    const TO: Rect = Rect {
        x: 80.0,
        y: 40.0,
        width: 120.0,
        height: 60.0,
    };

    #[test]
    fn halfway_uses_cubic_ease_out_for_each_coordinate_and_spawn() {
        let now = Instant::now();
        let mut animator = SplitAnimator::default();
        let mut ui = UiState::default();
        animator.start(
            &[(TAB, FROM)],
            &[(TAB, TO), (TabId(2), TO)],
            Some(FROM),
            now,
            false,
        );
        assert_eq!(
            animator.step(&mut ui, now + ANIM_DURATION / 2, false),
            (true, true)
        );
        let halfway = Rect {
            x: 70.0,
            y: 35.0,
            width: 130.0,
            height: 65.0,
        };
        assert_eq!(ui.split_animated_panes[&TAB], halfway);
        assert_eq!(ui.split_animated_panes[&TabId(2)], halfway);
    }

    #[test]
    fn completion_clears_the_overrides_and_stops_requesting_frames() {
        let now = Instant::now();
        let mut animator = SplitAnimator::default();
        let mut ui = UiState::default();
        animator.start(&[(TAB, FROM)], &[(TAB, TO)], None, now, false);
        animator.step(&mut ui, now, false);
        assert_eq!(
            animator.step(&mut ui, now + ANIM_DURATION, false),
            (true, false)
        );
        assert!(ui.split_animated_panes.is_empty());
        assert!(!animator.is_animating());
        assert_eq!(
            animator.step(&mut ui, now + ANIM_DURATION, false),
            (false, false)
        );
    }

    #[test]
    fn reduced_motion_snaps_at_start_and_during_an_animation() {
        let now = Instant::now();
        let mut animator = SplitAnimator::default();
        let mut ui = UiState::default();
        animator.start(&[(TAB, FROM)], &[(TAB, TO)], None, now, true);
        assert!(!animator.is_animating());
        assert_eq!(animator.step(&mut ui, now, true), (false, false));
        animator.start(&[(TAB, FROM)], &[(TAB, TO)], None, now, false);
        animator.step(&mut ui, now, false);
        assert_eq!(animator.step(&mut ui, now, true), (true, false));
        assert!(ui.split_animated_panes.is_empty());
    }
}
