//! Chrome de fenêtre et overlay (dispatch par OS).

use winit::window::{ResizeDirection, Window};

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
