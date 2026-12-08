//! Chrome de fenêtre et overlay (dispatch par OS).

use winit::window::Window;

/// Configure la fenêtre principale (barre de titre transparente sur macOS).
pub fn configure_main_window(window: &Window) {
    #[cfg(target_os = "macos")]
    crate::macos::configure_main_window(window);
    #[cfg(not(target_os = "macos"))]
    let _ = window;
}

/// Attache `overlay` au-dessus de `parent` (et de ses vues enfants).
pub fn attach_overlay_window(parent: &Window, overlay: &Window) {
    #[cfg(target_os = "macos")]
    crate::macos::attach_overlay(parent, overlay);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = parent;
        overlay.set_window_level(winit::window::WindowLevel::AlwaysOnTop);
    }
}

/// Détache `overlay` de `parent`.
pub fn detach_overlay_window(parent: &Window, overlay: &Window) {
    #[cfg(target_os = "macos")]
    crate::macos::detach_overlay(parent, overlay);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = parent;
        overlay.set_window_level(winit::window::WindowLevel::Normal);
    }
}

/// Rend le focus clavier à l'interface Imagine (retire-le à la WebView enfant).
pub fn focus_chrome(window: &Window) {
    #[cfg(target_os = "macos")]
    crate::macos::focus_chrome(window);
    #[cfg(target_os = "windows")]
    crate::windows::focus_chrome(window);
    window.focus_window();
}
