//! Services spécifiques à l'OS : mesure mémoire, pression mémoire, thème système,
//! chrome de fenêtre, fenêtre overlay et glisser-déposer d’URL.

use imagine_core::ResolvedTheme;

mod drag;
pub mod floating;
mod memory;
mod os_vault;
mod spellcheck;
mod window;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::set_fullscreen_frame;

pub use drag::{poll_url_drag_result, start_url_drag, UrlDragOutcome};
pub use floating::{
    bind_owner_floating_overlay, install_cursor_monitor, prefers_reduced_motion,
    prefers_reduced_transparency, set_floating_overlay_hit_regions, set_window_buttons_visible,
    window_native_id, CursorMonitor, FloatingBackdrop, FloatingLayer, FloatingRegion,
};
pub use memory::{detect_memory_pressure, sample_memory, MemorySnapshot};
pub use os_vault::{
    extract_host, os_vault_list_all, os_vault_lookup, os_vault_name, os_vault_save,
    parse_security_output, pick_file_dialog,
};
pub use spellcheck::spellcheck_word;
pub use window::{
    attach_overlay_window, configure_main_window, configure_pip_window, detach_overlay_window,
    focus_chrome, global_cursor_position, resize_direction, set_overlay_clip_regions,
    set_window_frame, set_window_translucent, win_nchittest_resize, WINDOWS_RESIZE_BORDER,
};

/// Thème système courant.
pub fn detect_system_theme() -> ResolvedTheme {
    #[cfg(target_os = "macos")]
    {
        macos::detect_theme()
    }
    #[cfg(target_os = "windows")]
    {
        windows::detect_theme()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        ResolvedTheme::Dark
    }
}

/// Configure le lancement d'Imagine à l'ouverture de session.
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos::set_launch_at_login(enabled)
    }
    #[cfg(target_os = "windows")]
    {
        windows::set_launch_at_login(enabled)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = enabled;
        Ok(())
    }
}

/// Demande à l'OS de proposer Imagine comme navigateur par défaut.
pub fn request_default_browser() -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        macos::request_default_browser()
    }
    #[cfg(target_os = "windows")]
    {
        windows::request_default_browser()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Ok("Sélectionnez Imagine dans les applications par défaut de votre système.".into())
    }
}

/// Texte du presse-papiers (`None` si vide, absent ou non supporté).
pub fn read_clipboard_text() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        macos::read_clipboard_text()
    }
    #[cfg(target_os = "windows")]
    {
        windows::read_clipboard_text()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Écrit du texte dans le presse-papiers ; `false` si non supporté ou en échec.
pub fn write_clipboard_text(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::write_clipboard_text(text)
    }
    #[cfg(target_os = "windows")]
    {
        windows::write_clipboard_text(text)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = text;
        false
    }
}

/// Dossier de téléchargements (repli : `~/Downloads`, puis dossier temporaire).
pub fn downloads_dir() -> std::path::PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(std::env::temp_dir)
}

/// Convertit le thème winit (peut être absent) en `ResolvedTheme`.
pub fn theme_from_winit(t: Option<winit::window::Theme>) -> ResolvedTheme {
    match t {
        Some(winit::window::Theme::Light) => ResolvedTheme::Light,
        Some(winit::window::Theme::Dark) | None => ResolvedTheme::Dark,
    }
}

/// Format lisible en français : « 0 o », « 512 Ko », « 42,3 Mo », « 1.25 Go ».
pub fn format_bytes(bytes: u64) -> String {
    const KO: f64 = 1024.0;
    const MO: f64 = KO * 1024.0;
    const GO: f64 = MO * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} o")
    } else if b < MO {
        format!("{} Ko", (b / KO).round() as u64)
    } else if b < GO {
        format!("{:.1} Mo", b / MO).replace('.', ",")
    } else {
        format!("{:.2} Go", b / GO).replace('.', ",")
    }
}

/// Horodatage UNIX en millisecondes.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes() {
        assert_eq!(format_bytes(0), "0 o");
        assert_eq!(format_bytes(512 * 1024), "512 Ko");
        assert_eq!(format_bytes((42.3 * 1024.0 * 1024.0) as u64), "42,3 Mo");
        assert_eq!(
            format_bytes((1.25 * 1024.0 * 1024.0 * 1024.0) as u64),
            "1,25 Go"
        );
    }

    #[test]
    fn theme_and_time() {
        assert_eq!(
            theme_from_winit(Some(winit::window::Theme::Light)),
            ResolvedTheme::Light
        );
        assert_eq!(theme_from_winit(None), ResolvedTheme::Dark);
        let _ = detect_system_theme();
        assert!(now_ms() > 1_600_000_000_000);
    }

    #[test]
    fn downloads_dir_is_non_empty() {
        assert!(!downloads_dir().as_os_str().is_empty());
    }

    #[test]
    fn memory_sample() {
        let s = sample_memory();
        assert_eq!(s.total_bytes, s.app_bytes + s.web_subprocesses_bytes);
        #[cfg(target_os = "macos")]
        {
            assert!(s.app_bytes > 0);
            assert_eq!(s.metric_name, "phys_footprint");
            eprintln!("sample_memory = {s:?} ({})", format_bytes(s.total_bytes));
        }
        let _ = detect_memory_pressure();
    }
}
