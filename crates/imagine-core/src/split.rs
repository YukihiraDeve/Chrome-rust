//! Géométrie de la vue partagée en coordonnées logiques.

use crate::types::SplitLayout;

pub const SPLIT_GUTTER: f32 = 8.0;
pub const SPLIT_MIN_PANE_W: f32 = 240.0;
pub const SPLIT_MIN_PANE_H: f32 = 160.0;
pub const SPLIT_SNAP_EPSILON: f32 = 0.025;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDividerKind {
    Vertical,
    Horizontal,
    Cross,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitDivider {
    pub index: usize,
    pub kind: SplitDividerKind,
    pub rect: SplitRect,
    pub ratios: (u8, u8),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SplitGeometry {
    pub panes: Vec<SplitRect>,
    pub dividers: Vec<SplitDivider>,
}

pub fn equalize_ratios(layout: SplitLayout) -> (f32, f32) {
    match layout {
        SplitLayout::ThreeColumns => (1.0 / 3.0, 2.0 / 3.0),
        _ => (0.5, 0.5),
    }
}

pub fn snap_ratio(raw: f32) -> (f32, bool) {
    for target in [1.0 / 3.0, 0.5, 2.0 / 3.0] {
        if raw >= target - SPLIT_SNAP_EPSILON && raw <= target + SPLIT_SNAP_EPSILON {
            return (target, true);
        }
    }
    (raw, false)
}

// Les ratios portent sur l'espace disponible pour les pages, séparateurs déduits.
#[derive(Clone, Copy)]
struct Axis {
    available: f32,
    gutter: f32,
    min_ratio: f32,
}

impl Axis {
    fn new(length: f32, count: u8, min_size: f32) -> Self {
        let length = length.max(0.0);
        let count = f32::from(count);
        let gutter = SPLIT_GUTTER.min(length / count);
        let available = length - gutter * (count - 1.0);
        let min_ratio = (min_size / available).min(1.0 / count);
        Self {
            available,
            gutter,
            min_ratio,
        }
    }

    fn pane(self, index: u8, start: f32, end: f32) -> (f32, f32) {
        (
            self.divider_start(index, start),
            (end - start) * self.available,
        )
    }

    fn divider_start(self, index: u8, ratio: f32) -> f32 {
        ratio * self.available + f32::from(index) * self.gutter
    }

    fn cursor_ratio(self, index: u8, cursor: f32, fallback: f32) -> f32 {
        if self.available > 0.0 && cursor.is_finite() {
            (cursor - (f32::from(index) + 0.5) * self.gutter) / self.available
        } else {
            fallback
        }
    }
}

fn split_axes(layout: SplitLayout, content: SplitRect) -> (Axis, Axis) {
    let columns = if layout == SplitLayout::ThreeColumns {
        3
    } else {
        2
    };
    (
        Axis::new(content.width, columns, SPLIT_MIN_PANE_W),
        Axis::new(content.height, 2, SPLIT_MIN_PANE_H),
    )
}

fn clamp_ratio(ratio: f32, fallback: f32, min: f32, max: f32) -> f32 {
    let ratio = if ratio.is_nan() { fallback } else { ratio };
    ratio.clamp(min, max.max(min))
}

pub fn clamp_ratios(
    layout: SplitLayout,
    content: SplitRect,
    primary: f32,
    secondary: f32,
) -> (f32, f32) {
    let (x, y) = split_axes(layout, content);
    let (default_p, default_s) = equalize_ratios(layout);
    let by_axis = |value, axis: Axis| clamp_ratio(value, 0.5, axis.min_ratio, 1.0 - axis.min_ratio);
    match layout {
        SplitLayout::Single => (
            clamp_ratio(primary, default_p, 0.0, 1.0),
            clamp_ratio(secondary, default_s, 0.0, 1.0),
        ),
        SplitLayout::TwoColumns => (
            by_axis(primary, x),
            clamp_ratio(secondary, default_s, 0.0, 1.0),
        ),
        SplitLayout::TwoRows => (
            by_axis(primary, y),
            clamp_ratio(secondary, default_s, 0.0, 1.0),
        ),
        SplitLayout::OnePlusTwo | SplitLayout::GridFour => {
            (by_axis(primary, x), by_axis(secondary, y))
        }
        SplitLayout::ThreeColumns => {
            let min = x.min_ratio;
            let max = 1.0 - min;
            let p = clamp_ratio(primary, default_p, min, max - min);
            let s = clamp_ratio(secondary, default_s, (p + min).min(max), max);
            (p, s)
        }
    }
}

fn percentages(ratio: f32) -> (u8, u8) {
    let first = (ratio * 100.0).round() as u8;
    (first, 100 - first)
}

pub fn compute_split_geometry(
    content: SplitRect,
    layout: SplitLayout,
    primary_ratio: f32,
    secondary_ratio: f32,
) -> SplitGeometry {
    use SplitDividerKind::{Cross, Horizontal, Vertical};
    use SplitLayout::{GridFour, OnePlusTwo, Single, ThreeColumns, TwoColumns, TwoRows};

    if layout == Single {
        return SplitGeometry {
            panes: vec![content],
            dividers: Vec::new(),
        };
    }

    let (x, y) = split_axes(layout, content);
    let (p, s) = clamp_ratios(layout, content, primary_ratio, secondary_ratio);
    let rect = |(x, width), (y, height)| SplitRect {
        x: content.x + x,
        y: content.y + y,
        width,
        height,
    };
    let full_x = (0.0, content.width.max(0.0));
    let full_y = (0.0, content.height.max(0.0));
    let vertical = |index, ratio| SplitDivider {
        index: usize::from(index),
        kind: Vertical,
        rect: rect((x.divider_start(index, ratio), x.gutter), full_y),
        ratios: percentages(ratio),
    };
    let horizontal = |index, ratio, span| SplitDivider {
        index,
        kind: Horizontal,
        rect: rect(span, (y.divider_start(0, ratio), y.gutter)),
        ratios: percentages(ratio),
    };

    let (panes, dividers) = match layout {
        Single => unreachable!(),
        TwoColumns => (
            vec![
                rect(x.pane(0, 0.0, p), full_y),
                rect(x.pane(1, p, 1.0), full_y),
            ],
            vec![vertical(0, p)],
        ),
        TwoRows => (
            vec![
                rect(full_x, y.pane(0, 0.0, p)),
                rect(full_x, y.pane(1, p, 1.0)),
            ],
            vec![horizontal(0, p, full_x)],
        ),
        ThreeColumns => (
            vec![
                rect(x.pane(0, 0.0, p), full_y),
                rect(x.pane(1, p, s), full_y),
                rect(x.pane(2, s, 1.0), full_y),
            ],
            vec![vertical(0, p), vertical(1, s)],
        ),
        OnePlusTwo | GridFour => {
            let left = x.pane(0, 0.0, p);
            let right = x.pane(1, p, 1.0);
            let top = y.pane(0, 0.0, s);
            let bottom = y.pane(1, s, 1.0);
            let mut dividers = vec![vertical(0, p)];
            if layout == OnePlusTwo {
                dividers.push(horizontal(1, s, right));
                (
                    vec![rect(left, full_y), rect(right, top), rect(right, bottom)],
                    dividers,
                )
            } else {
                dividers.push(horizontal(1, s, full_x));
                let center_x = x.divider_start(0, p) + x.gutter / 2.0;
                let center_y = y.divider_start(0, s) + y.gutter / 2.0;
                dividers.push(SplitDivider {
                    index: 2,
                    kind: Cross,
                    rect: rect((center_x - 12.0, 24.0), (center_y - 12.0, 24.0)),
                    ratios: percentages(p),
                });
                (
                    vec![
                        rect(left, top),
                        rect(right, top),
                        rect(left, bottom),
                        rect(right, bottom),
                    ],
                    dividers,
                )
            }
        }
    };
    SplitGeometry { panes, dividers }
}

fn drag_ratio(raw: f32, min: f32, max: f32) -> (f32, bool) {
    let max = max.max(min);
    let (snapped, attached) = snap_ratio(raw);
    if attached && (min..=max).contains(&snapped) {
        (snapped, true)
    } else {
        (raw.clamp(min, max), false)
    }
}

/// Déplace le séparateur indiqué. La poignée centrale déplace les deux axes
/// et affiche les pourcentages de l'axe horizontal (gauche/droite).
pub fn apply_divider_drag(
    layout: SplitLayout,
    divider_index: usize,
    content: SplitRect,
    cursor_x: f32,
    cursor_y: f32,
    primary: f32,
    secondary: f32,
) -> (f32, f32, (u8, u8), bool) {
    use SplitLayout::{GridFour, OnePlusTwo, ThreeColumns, TwoColumns, TwoRows};

    let (x, y) = split_axes(layout, content);
    let (mut p, mut s) = clamp_ratios(layout, content, primary, secondary);
    let raw_x = |index, fallback| x.cursor_ratio(index, cursor_x - content.x, fallback);
    let raw_y = |fallback| y.cursor_ratio(0, cursor_y - content.y, fallback);
    let mut snapped = false;
    let displayed = match (layout, divider_index) {
        (TwoColumns | OnePlusTwo | GridFour, 0) => {
            (p, snapped) = drag_ratio(raw_x(0, p), x.min_ratio, 1.0 - x.min_ratio);
            p
        }
        (TwoRows, 0) => {
            (p, snapped) = drag_ratio(raw_y(p), y.min_ratio, 1.0 - y.min_ratio);
            p
        }
        (ThreeColumns, 0) => {
            (p, snapped) = drag_ratio(raw_x(0, p), x.min_ratio, s - x.min_ratio);
            p
        }
        (ThreeColumns, 1) => {
            let max = 1.0 - x.min_ratio;
            (s, snapped) = drag_ratio(raw_x(1, s), (p + x.min_ratio).min(max), max);
            s
        }
        (OnePlusTwo | GridFour, 1) => {
            (s, snapped) = drag_ratio(raw_y(s), y.min_ratio, 1.0 - y.min_ratio);
            s
        }
        (GridFour, 2) => {
            let y_snapped;
            (p, snapped) = drag_ratio(raw_x(0, p), x.min_ratio, 1.0 - x.min_ratio);
            (s, y_snapped) = drag_ratio(raw_y(s), y.min_ratio, 1.0 - y.min_ratio);
            snapped |= y_snapped;
            p
        }
        _ => {
            // Un index inconnu laisse les ratios valides inchangés.
            p
        }
    };
    (p, s, percentages(displayed), snapped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use SplitDividerKind::{Cross, Horizontal, Vertical};
    use SplitLayout::{GridFour, OnePlusTwo, Single, ThreeColumns, TwoColumns, TwoRows};

    const CONTENT: SplitRect = rect(10.0, 20.0, 1008.0, 608.0);

    const fn rect(x: f32, y: f32, width: f32, height: f32) -> SplitRect {
        SplitRect {
            x,
            y,
            width,
            height,
        }
    }

    fn divider(
        index: usize,
        kind: SplitDividerKind,
        rect: SplitRect,
        ratios: (u8, u8),
    ) -> SplitDivider {
        SplitDivider {
            index,
            kind,
            rect,
            ratios,
        }
    }

    fn near(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
    }

    #[test]
    fn single_uses_the_entire_content() {
        let geometry = compute_split_geometry(CONTENT, Single, 0.2, 0.7);
        assert_eq!(geometry.panes, [CONTENT]);
        assert!(geometry.dividers.is_empty());
    }

    #[test]
    fn two_columns_and_two_rows_fill_the_content() {
        let columns = compute_split_geometry(CONTENT, TwoColumns, 0.5, 0.5);
        assert_eq!(
            columns.panes,
            [
                rect(10.0, 20.0, 500.0, 608.0),
                rect(518.0, 20.0, 500.0, 608.0)
            ]
        );
        assert_eq!(
            columns.dividers,
            [divider(
                0,
                Vertical,
                rect(510.0, 20.0, 8.0, 608.0),
                (50, 50)
            )]
        );

        let rows = compute_split_geometry(CONTENT, TwoRows, 0.5, 0.5);
        assert_eq!(
            rows.panes,
            [
                rect(10.0, 20.0, 1008.0, 300.0),
                rect(10.0, 328.0, 1008.0, 300.0)
            ]
        );
        assert_eq!(
            rows.dividers,
            [divider(
                0,
                Horizontal,
                rect(10.0, 320.0, 1008.0, 8.0),
                (50, 50)
            )]
        );
    }

    #[test]
    fn three_columns_use_two_cumulative_ratios() {
        let content = rect(10.0, 20.0, 1216.0, 500.0);
        let (p, s) = equalize_ratios(ThreeColumns);
        let geometry = compute_split_geometry(content, ThreeColumns, p, s);
        for (index, pane) in geometry.panes.iter().enumerate() {
            near(pane.x, 10.0 + 408.0 * index as f32);
            near(pane.width, 400.0);
            assert_eq!((pane.y, pane.height), (20.0, 500.0));
        }
        assert_eq!(geometry.panes.len(), 3);
        assert_eq!(
            geometry.dividers,
            [
                divider(0, Vertical, rect(410.0, 20.0, 8.0, 500.0), (33, 67)),
                divider(1, Vertical, rect(818.0, 20.0, 8.0, 500.0), (67, 33)),
            ],
        );
    }

    #[test]
    fn one_plus_two_divides_only_the_right_column_horizontally() {
        let geometry = compute_split_geometry(CONTENT, OnePlusTwo, 0.5, 0.5);
        assert_eq!(
            geometry.panes,
            [
                rect(10.0, 20.0, 500.0, 608.0),
                rect(518.0, 20.0, 500.0, 300.0),
                rect(518.0, 328.0, 500.0, 300.0)
            ],
        );
        assert_eq!(
            geometry.dividers,
            [
                divider(0, Vertical, rect(510.0, 20.0, 8.0, 608.0), (50, 50)),
                divider(1, Horizontal, rect(518.0, 320.0, 500.0, 8.0), (50, 50)),
            ],
        );
    }

    #[test]
    fn grid_has_row_major_panes_and_a_centered_cross() {
        let geometry = compute_split_geometry(CONTENT, GridFour, 0.5, 0.5);
        assert_eq!(
            geometry.panes,
            [
                rect(10.0, 20.0, 500.0, 300.0),
                rect(518.0, 20.0, 500.0, 300.0),
                rect(10.0, 328.0, 500.0, 300.0),
                rect(518.0, 328.0, 500.0, 300.0),
            ],
        );
        assert_eq!(
            geometry.dividers,
            [
                divider(0, Vertical, rect(510.0, 20.0, 8.0, 608.0), (50, 50)),
                divider(1, Horizontal, rect(10.0, 320.0, 1008.0, 8.0), (50, 50)),
                divider(2, Cross, rect(502.0, 312.0, 24.0, 24.0), (50, 50)),
            ],
        );
    }

    #[test]
    fn clamping_preserves_minimum_sizes_and_shrinks_them_in_small_windows() {
        for layout in [TwoColumns, TwoRows, ThreeColumns, OnePlusTwo, GridFour] {
            for (p, s) in [(0.01, 0.99), (0.99, 0.01), (f32::NAN, f32::NAN)] {
                let content = rect(0.0, 0.0, 1216.0, 608.0);
                let geometry = compute_split_geometry(content, layout, p, s);
                for pane in geometry.panes {
                    assert!(
                        pane.width >= SPLIT_MIN_PANE_W - 0.0001,
                        "{layout:?}: {pane:?}"
                    );
                    assert!(
                        pane.height >= SPLIT_MIN_PANE_H - 0.0001,
                        "{layout:?}: {pane:?}"
                    );
                }
            }
            for (width, height) in [(320.0, 210.0), (7.0, 4.0), (0.0, 0.0)] {
                let geometry =
                    compute_split_geometry(rect(0.0, 0.0, width, height), layout, 1.0, 0.0);
                for pane in geometry.panes {
                    assert!(pane.width >= 0.0 && pane.height >= 0.0);
                    assert!(pane.x + pane.width <= width + 0.0001);
                    assert!(pane.y + pane.height <= height + 0.0001);
                    if width > 0.0 && height > 0.0 {
                        assert!(pane.width > 0.0 && pane.height > 0.0);
                    }
                }
            }
        }
    }

    #[test]
    fn snapping_uses_thirds_and_half_including_the_threshold() {
        for target in [1.0 / 3.0, 0.5, 2.0 / 3.0] {
            for direction in [-1.0, 1.0] {
                assert_eq!(
                    snap_ratio(target + direction * SPLIT_SNAP_EPSILON),
                    (target, true)
                );
                let outside = target + direction * (SPLIT_SNAP_EPSILON + 0.001);
                assert_eq!(snap_ratio(outside), (outside, false));
            }
        }
    }

    #[test]
    fn divider_drag_applies_snapping_clamps_and_returns_complementary_percentages() {
        let drag = |layout, index, x, y| apply_divider_drag(layout, index, CONTENT, x, y, 0.5, 0.5);
        assert_eq!(
            drag(TwoColumns, 0, 344.0, 0.0),
            (1.0 / 3.0, 0.5, (33, 67), true)
        );
        assert_eq!(
            drag(TwoColumns, 0, 634.0, 0.0),
            (0.62, 0.5, (62, 38), false)
        );
        assert_eq!(
            apply_divider_drag(TwoColumns, 0, CONTENT, 634.0, 0.0, 0.5, 0.7),
            (0.62, 0.7, (62, 38), false)
        );
        assert_eq!(
            drag(TwoRows, 0, 0.0, -100.0),
            (160.0 / 600.0, 0.5, (27, 73), false)
        );
        assert_eq!(
            drag(OnePlusTwo, 1, 0.0, 354.0),
            (0.5, 0.55, (55, 45), false)
        );
        assert_eq!(
            drag(GridFour, 2, 504.0, 424.0),
            (0.5, 2.0 / 3.0, (50, 50), true)
        );
        assert_eq!(drag(GridFour, 7, 0.0, 0.0), (0.5, 0.5, (50, 50), false));

        let narrow = rect(0.0, 0.0, 608.0, 608.0);
        assert_eq!(
            apply_divider_drag(TwoColumns, 0, narrow, 204.0, 0.0, 0.5, 0.5),
            (0.4, 0.5, (40, 60), false),
        );
    }

    #[test]
    fn dragging_a_three_column_divider_leaves_its_neighbor_in_place() {
        let content = rect(10.0, 20.0, 1216.0, 608.0);
        let (p, s) = equalize_ratios(ThreeColumns);
        let (new_p, new_s, ratios, snapped) =
            apply_divider_drag(ThreeColumns, 0, content, 614.0, 0.0, p, s);
        near(new_p, s - 0.2);
        assert_eq!((new_s, ratios, snapped), (s, (47, 53), false));
        assert_eq!(
            apply_divider_drag(ThreeColumns, 1, content, 838.0, 0.0, p, 0.7),
            (p, s, (67, 33), true),
        );
    }
}
