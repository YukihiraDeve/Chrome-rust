//! Chrome de fenêtre et overlay (dispatch par OS).

use winit::window::{ResizeDirection, Window};

pub const WINDOWS_RESIZE_BORDER: f64 = 6.0;
// Hauteur des boutons dans la barre d'onglets Windows (imagine-ui).
const WINDOWS_CAPTION_HEIGHT: f64 = 38.0;

/// Position du pointeur depuis le coin supérieur gauche de l'écran principal.
/// L'unité est le point AppKit sur macOS et le pixel physique sur Windows.
pub fn global_cursor_position() -> Option<(f64, f64)> {
    #[cfg(target_os = "macos")]
    {
        crate::macos::global_cursor_position()
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows::global_cursor_position()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Détecte le coin ou le bord de redimensionnement à la position du pointeur.
/// Si des zones se chevauchent, privilégie les côtés les plus proches.
pub fn resize_direction(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    edge: f32,
    corner: f32,
) -> Option<ResizeDirection> {
    if width <= 0.0
        || height <= 0.0
        || edge <= 0.0
        || !(0.0..=width).contains(&x)
        || !(0.0..=height).contains(&y)
    {
        return None;
    }

    use ResizeDirection::*;

    let right = width - x;
    let bottom = height - y;
    let horizontal = x.min(right);
    let vertical = y.min(bottom);
    let west = x <= right;
    let north = y <= bottom;

    if horizontal <= corner && vertical <= corner {
        return Some(match (west, north) {
            (true, true) => NorthWest,
            (false, true) => NorthEast,
            (true, false) => SouthWest,
            (false, false) => SouthEast,
        });
    }
    if vertical <= horizontal && vertical <= edge {
        return Some(if north { North } else { South });
    }
    if horizontal <= edge {
        return Some(if west { West } else { East });
    }
    None
}

/// Détecte les bords exposés et les coins en L du cadre Windows, en pixels logiques.
pub fn win_nchittest_resize(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    border: f64,
    corner: f64,
    top_exclude_right: f64,
) -> Option<ResizeDirection> {
    use ResizeDirection::*;

    if !(0.0..width).contains(&x) || !(0.0..height).contains(&y) {
        return None;
    }

    let right_corner_top = if top_exclude_right > 0.0 {
        WINDOWS_CAPTION_HEIGHT
    } else {
        0.0
    };
    if x >= width - top_exclude_right && y < right_corner_top {
        return None;
    }

    let on_left = x < border;
    let on_right = x >= width - border;
    let on_top = y < border && x < width - top_exclude_right;
    let on_bottom = y >= height - border;
    let near_left = x < corner;
    let near_right = x >= width - corner;
    let near_bottom = y >= height - corner;

    if (on_top && near_left) || (on_left && y < corner) {
        Some(NorthWest)
    } else if (on_top && near_right) || (on_right && y < right_corner_top + corner) {
        // La prise droite commence sous les boutons quand ils occupent le coin.
        Some(NorthEast)
    } else if (on_bottom && near_left) || (on_left && near_bottom) {
        Some(SouthWest)
    } else if (on_bottom && near_right) || (on_right && near_bottom) {
        Some(SouthEast)
    } else if on_left {
        Some(West)
    } else if on_right {
        Some(East)
    } else if on_top {
        Some(North)
    } else if on_bottom {
        Some(South)
    } else {
        None
    }
}

/// Configure la barre de titre de la fenêtre principale.
pub fn configure_main_window(window: &Window) {
    #[cfg(target_os = "macos")]
    crate::macos::configure_main_window(window);
    #[cfg(target_os = "windows")]
    crate::windows::configure_main_window(window);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = window;
}

/// Configure le fond translucide natif et indique s'il est actif.
pub fn set_window_translucent(window: &Window, enabled: bool, dark: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::macos::set_window_translucent(window, enabled, dark)
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows::set_window_translucent(window, enabled, dark)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (window, enabled, dark);
        false
    }
}

/// Attache `overlay` au-dessus de `parent` (et de ses vues enfants).
pub fn attach_overlay_window(parent: &Window, overlay: &Window) {
    #[cfg(target_os = "macos")]
    crate::macos::attach_overlay(parent, overlay);
    #[cfg(target_os = "windows")]
    crate::windows::attach_overlay(parent, overlay);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = parent;
        overlay.set_window_level(winit::window::WindowLevel::AlwaysOnTop);
    }
}

/// Détache `overlay` de `parent`.
pub fn detach_overlay_window(parent: &Window, overlay: &Window) {
    #[cfg(target_os = "macos")]
    crate::macos::detach_overlay(parent, overlay);
    #[cfg(target_os = "windows")]
    crate::windows::detach_overlay(parent, overlay);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = parent;
        overlay.set_window_level(winit::window::WindowLevel::Normal);
    }
}

/// Limite un overlay opaque Windows à l’union des panneaux aux coins arrondis.
/// Chaque tuple `(x, y, largeur, hauteur, rayon)` est exprimé en coordonnées logiques
/// locales à l’overlay. Une liste vide retire le découpage.
pub fn set_overlay_clip_regions(
    overlay: &Window,
    panels: &[(f32, f32, f32, f32, f32)],
    scale: f64,
) {
    #[cfg(target_os = "windows")]
    crate::windows::set_overlay_clip_regions(overlay, panels, scale);
    #[cfg(not(target_os = "windows"))]
    let _ = (overlay, panels, scale);
}

/// Rend le focus clavier à l'interface Imagine (retire-le à la WebView enfant).
pub fn focus_chrome(window: &Window) {
    #[cfg(target_os = "macos")]
    crate::macos::focus_chrome(window);
    #[cfg(target_os = "windows")]
    crate::windows::focus_chrome(window);
    window.focus_window();
}

#[cfg(test)]
mod tests {
    use super::*;
    use ResizeDirection::*;

    #[test]
    fn windows_resize_uses_only_exposed_edges_and_l_shaped_corners() {
        let hit = |x, y, exclude| {
            win_nchittest_resize(x, y, 800.0, 600.0, WINDOWS_RESIZE_BORDER, 16.0, exclude)
        };
        for ((x, y), expected) in [
            ((2.0, 300.0), Some(West)),
            ((798.0, 300.0), Some(East)),
            ((400.0, 2.0), Some(North)),
            ((400.0, 598.0), Some(South)),
            ((9.0, 2.0), Some(NorthWest)),
            ((2.0, 9.0), Some(NorthWest)),
            ((798.0, WINDOWS_CAPTION_HEIGHT + 9.0), Some(NorthEast)),
            ((9.0, 598.0), Some(SouthWest)),
            ((2.0, 591.0), Some(SouthWest)),
            ((791.0, 598.0), Some(SouthEast)),
            ((798.0, 591.0), Some(SouthEast)),
            ((400.0, 300.0), None),
            ((9.0, 9.0), None),
            ((791.0, 591.0), None),
            ((-1.0, 300.0), None),
        ] {
            assert_eq!(hit(x, y, 138.0), expected, "({x}, {y})");
        }
        assert_eq!(hit(791.0, 2.0, 0.0), Some(NorthEast));
        assert_eq!(hit(798.0, 9.0, 0.0), Some(NorthEast));
    }

    #[test]
    fn windows_caption_buttons_keep_their_full_hit_area() {
        let hit = |x, y| {
            win_nchittest_resize(x, y, 800.0, 600.0, WINDOWS_RESIZE_BORDER, 16.0, 138.0)
        };
        for (x, y) in [(662.0, 0.0), (700.0, 2.0), (798.0, 2.0), (799.0, 37.0)] {
            assert_eq!(hit(x, y), None, "({x}, {y})");
        }
        assert_eq!(hit(661.0, 2.0), Some(North));
        assert_eq!(hit(799.0, WINDOWS_CAPTION_HEIGHT), Some(NorthEast));
        assert_eq!(hit(799.0, WINDOWS_CAPTION_HEIGHT + 16.0), Some(East));
    }

    #[test]
    fn detects_corners_edges_and_interior() {
        let cases = [
            ((10.0, 10.0), Some(NorthWest)),
            ((90.0, 10.0), Some(NorthEast)),
            ((10.0, 70.0), Some(SouthWest)),
            ((90.0, 70.0), Some(SouthEast)),
            ((50.0, 4.0), Some(North)),
            ((50.0, 76.0), Some(South)),
            ((4.0, 40.0), Some(West)),
            ((96.0, 40.0), Some(East)),
            ((50.0, 40.0), None),
            ((-1.0, 40.0), None),
        ];
        for ((x, y), expected) in cases {
            assert_eq!(resize_direction(x, y, 100.0, 80.0, 4.0, 10.0), expected);
        }
    }

    #[test]
    fn rejects_empty_dimensions_and_resolves_overlapping_zones() {
        assert_eq!(resize_direction(0.0, 0.0, 0.0, 80.0, 4.0, 10.0), None);
        assert_eq!(resize_direction(0.0, 0.0, 100.0, 0.0, 4.0, 10.0), None);
        assert_eq!(resize_direction(0.0, 0.0, 100.0, 80.0, 0.0, 10.0), None);
        assert_eq!(
            resize_direction(5.0, 5.0, 6.0, 6.0, 4.0, 10.0),
            Some(SouthEast)
        );
        assert_eq!(
            resize_direction(5.0, 40.0, 6.0, 80.0, 4.0, 10.0),
            Some(East)
        );
    }
}
