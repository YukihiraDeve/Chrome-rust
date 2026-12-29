//! Implémentation Windows (Win32).

use std::collections::HashMap;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

use imagine_core::{MemoryPressure, ResolvedTheme};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE,
    DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWM_SYSTEMBACKDROP_TYPE,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CombineRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject, ScreenToClient,
    SetWindowRgn, HRGN, RGN_ERROR, RGN_OR,
};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::Shell::{
    DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetCursorPos, GetWindowLongPtrW, IsWindow, IsWindowVisible, IsZoomed,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, GWLP_HWNDPARENT,
    GWL_EXSTYLE, GWL_STYLE, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCLIENT, HTLEFT, HTRIGHT,
    HTTOP, HTTOPLEFT, HTTOPRIGHT, HTTRANSPARENT, SPI_GETCLIENTAREAANIMATION, STYLESTRUCT,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_SHOWNOACTIVATE, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_NCDESTROY,
    WM_NCHITTEST, WM_STYLECHANGING, WM_WINDOWPOSCHANGED, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_SYSMENU, WS_THICKFRAME,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GlobalFree, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_DWORD,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use winit::window::{ResizeDirection, Window};

use crate::floating::FloatingRegion;
use crate::window::{win_nchittest_resize, WINDOWS_RESIZE_BORDER};

pub fn spellcheck_word(word: &str, max_suggestions: usize) -> Option<Vec<String>> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE};
    use windows::Win32::Globalization::{
        GetUserDefaultLocaleName, ISpellCheckerFactory, SpellCheckerFactory,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };

    struct ComGuard;
    impl Drop for ComGuard {
        fn drop(&mut self) {
            // SAFETY: chaque garde correspond à une initialisation COM réussie sur ce thread.
            unsafe { CoUninitialize() };
        }
    }

    // SAFETY: les chaînes transmises à COM sont terminées par NUL et les pointeurs de
    // sortie sont valides. Les interfaces sont relâchées avant l'appartement COM.
    unsafe {
        let status = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _com = if status.is_ok() {
            Some(ComGuard)
        } else if status == RPC_E_CHANGED_MODE {
            None
        } else {
            return None;
        };
        let factory: ISpellCheckerFactory =
            CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let word_utf16: Vec<_> = word.encode_utf16().chain([0]).collect();
        let text = PCWSTR(word_utf16.as_ptr());
        let mut user_locale = [0; 85];
        let locale_len = GetUserDefaultLocaleName(&mut user_locale) as usize;
        let mut languages = vec!["fr-FR".to_owned(), "fr".to_owned()];
        if locale_len > 1 {
            languages.push(String::from_utf16_lossy(&user_locale[..locale_len - 1]));
        }
        languages.push("en-US".to_owned());
        let mut seen_languages = std::collections::HashSet::new();
        let mut checkers = Vec::new();
        for language in languages {
            if !seen_languages.insert(language.to_ascii_lowercase()) {
                continue;
            }
            let lang: Vec<_> = language.encode_utf16().chain([0]).collect();
            let lang = PCWSTR(lang.as_ptr());
            if !factory
                .IsSupported(lang)
                .is_ok_and(|supported| supported.as_bool())
            {
                continue;
            }
            let Ok(checker) = factory.CreateSpellChecker(lang) else {
                continue;
            };
            let Ok(errors) = checker.Check(text) else {
                continue;
            };
            let mut error = None;
            let status = errors.Next(&mut error);
            if status == S_FALSE || (status.is_ok() && error.is_none()) {
                return None;
            }
            if status.is_ok() {
                checkers.push(checker);
            }
        }
        if checkers.is_empty() {
            return None;
        }
        let mut suggestions = Vec::new();
        for checker in checkers {
            if suggestions.len() == max_suggestions {
                break;
            }
            let Ok(guesses) = checker.Suggest(text) else {
                continue;
            };
            while suggestions.len() < max_suggestions {
                let mut next = [PWSTR::null()];
                let status = guesses.Next(&mut next, None);
                let guess = next[0];
                if guess.is_null() {
                    break;
                }
                let candidate = guess.to_string();
                CoTaskMemFree(Some(guess.0.cast()));
                if status != windows::Win32::Foundation::S_OK {
                    break;
                }
                if let Ok(candidate) = candidate {
                    crate::spellcheck::push_suggestion(&mut suggestions, candidate, word);
                }
            }
        }
        Some(suggestions)
    }
}

const FRAME_SUBCLASS_ID: usize = 0x494D_4652; // "IMFR"
const OVERLAY_PASSTHROUGH_SUBCLASS_ID: usize = 0x494D_4F50; // "IMOP"

fn floating_overlays() -> &'static Mutex<HashMap<isize, isize>> {
    static MAP: OnceLock<Mutex<HashMap<isize, isize>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sync_bound_floating_overlay(main_hwnd: HWND, overlay_hwnd: HWND) {
    // SAFETY: `IsWindow` vérifie la validité du HWND overlay avant de le déplacer.
    unsafe {
        if !IsWindow(Some(overlay_hwnd)).as_bool() {
            return;
        }
        let mut origin = POINT { x: 0, y: 0 };
        if !ClientToScreen(main_hwnd, &mut origin).as_bool() {
            return;
        }
        let _ = SetWindowPos(
            overlay_hwnd,
            None,
            origin.x,
            origin.y,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
        );
    }
}

pub fn prefers_reduced_motion() -> bool {
    let mut enabled: i32 = 1;
    // SAFETY: `SPI_GETCLIENTAREAANIMATION` attend un pointeur vers un BOOL (i32) accessible en écriture.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut i32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    ok && enabled == 0
}

pub fn prefers_reduced_transparency() -> bool {
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: chemins UTF-16 terminés par NUL et buffer de taille DWORD.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").0,
            w!("EnableTransparency").0,
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    status == ERROR_SUCCESS && size == size_of::<u32>() as u32 && value == 0
}

pub fn detect_theme() -> ResolvedTheme {
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: chemins UTF-16 terminés par NUL et buffer de taille DWORD.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize").0,
            w!("AppsUseLightTheme").0,
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    if status == ERROR_SUCCESS && size == size_of::<u32>() as u32 && value == 0 {
        ResolvedTheme::Dark
    } else {
        ResolvedTheme::Light
    }
}

pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    let key = w!(r"Software\Microsoft\Windows\CurrentVersion\Run").0;
    let name = w!("Imagine").0;
    let status = if enabled {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let command: Vec<u16> = std::iter::once(b'"' as u16)
            .chain(exe.as_os_str().encode_wide())
            .chain([b'"' as u16, 0])
            .collect();
        // SAFETY: la commande UTF-16 est entre guillemets et terminée par NUL.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key,
                name,
                REG_SZ,
                command.as_ptr().cast(),
                size_of_val(command.as_slice()) as u32,
            )
        }
    } else {
        // SAFETY: noms UTF-16 terminés par NUL et handle prédéfini.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name) }
    };
    if status == ERROR_SUCCESS
        || (!enabled && matches!(status, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND))
    {
        Ok(())
    } else {
        Err(format!(
            "Impossible de modifier le lancement à l’ouverture de session : {}",
            std::io::Error::from_raw_os_error(status as i32)
        ))
    }
}

fn write_default_browser_registration(exe: &Path, mut write: impl FnMut(&str, &str, &[u16])) {
    const CLIENT: &str = r"Software\Clients\StartMenuInternet\Imagine";
    const CAPABILITIES: &str = r"Software\Clients\StartMenuInternet\Imagine\Capabilities";
    const URL_ASSOCIATIONS: &str =
        r"Software\Clients\StartMenuInternet\Imagine\Capabilities\URLAssociations";
    const FILE_ASSOCIATIONS: &str =
        r"Software\Clients\StartMenuInternet\Imagine\Capabilities\FileAssociations";
    const DESCRIPTION: &str = "Imagine, navigateur web";
    const PROG_ID: &str = "ImagineHTML";

    let command: Vec<u16> = std::iter::once(u16::from(b'"'))
        .chain(exe.as_os_str().encode_wide())
        .chain(r#"" --url "%1""#.encode_utf16())
        .chain(std::iter::once(0))
        .collect();
    write(
        r"Software\Clients\StartMenuInternet\Imagine\shell\open\command",
        "",
        &command,
    );
    write(
        r"Software\Classes\ImagineHTML\shell\open\command",
        "",
        &command,
    );

    for (key, name, value) in [
        (CLIENT, "", "Imagine"),
        (CLIENT, "Description", DESCRIPTION),
        (CAPABILITIES, "ApplicationName", "Imagine"),
        (CAPABILITIES, "ApplicationDescription", DESCRIPTION),
        (URL_ASSOCIATIONS, "http", PROG_ID),
        (URL_ASSOCIATIONS, "https", PROG_ID),
        (FILE_ASSOCIATIONS, ".htm", PROG_ID),
        (FILE_ASSOCIATIONS, ".html", PROG_ID),
        (r"Software\RegisteredApplications", "Imagine", CAPABILITIES),
    ] {
        let value: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        write(key, name, &value);
    }
}

fn set_default_browser_registry_value(key: &str, name: &str, value: &[u16]) {
    let key_utf16: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
    let name_utf16: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: clé, nom et valeur UTF-16 terminés par NUL. La taille est exprimée en octets.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key_utf16.as_ptr(),
            name_utf16.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            size_of_val(value) as u32,
        )
    };
    if status != ERROR_SUCCESS {
        let error = std::io::Error::from_raw_os_error(status as i32);
        tracing::warn!(key, name, %error, "enregistrement d’Imagine dans le registre utilisateur");
    }
}

pub fn request_default_browser() -> Result<String, String> {
    match std::env::current_exe() {
        Ok(exe) => write_default_browser_registration(&exe, set_default_browser_registry_value),
        Err(e) => tracing::warn!("emplacement d’Imagine pour l’enregistrement dans Windows : {e}"),
    }
    // SAFETY: URI et verbe UTF-16 statiques. Aucun exécutable de console n'est lancé.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:defaultapps"),
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let status = result.0 as isize;
    if status <= 32 {
        return Err(format!(
            "Impossible d’ouvrir les Applications par défaut de Windows ({status})."
        ));
    }
    Ok("Sélectionnez Imagine dans les Applications par défaut de Windows.".into())
}

pub fn global_cursor_position() -> Option<(f64, f64)> {
    let mut point = POINT::default();
    // SAFETY: `point` est une structure Win32 valide et accessible en écriture.
    unsafe { GetCursorPos(&mut point) }.ok()?;
    Some((f64::from(point.x), f64::from(point.y)))
}

pub fn configure_main_window(window: &Window) {
    let Some(hwnd) = window_hwnd(window) else {
        return;
    };
    // SAFETY: HWND winit valide, sur le thread UI qui a créé la fenêtre.
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(frame_subclass_proc), FRAME_SUBCLASS_ID, 0);
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_SYSMENU.0 as isize));
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

pub fn configure_pip_window(window: &Window) {
    let Some(hwnd) = window_hwnd(window) else {
        return;
    };
    let preference = DWMWCP_ROUND;
    // SAFETY: HWND winit valide sur le thread UI ; attribut ignoré sur Windows 10.
    // Ne définit jamais GWLP_HWNDPARENT afin que la réduction du navigateur ne masque pas la vidéo.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            std::ptr::from_ref(&preference).cast(),
            std::mem::size_of_val(&preference) as u32,
        );
    }
}

pub fn set_window_frame(window: &Window, x: f64, y: f64, width: f64, height: f64) {
    let Some(hwnd) = window_hwnd(window) else {
        return;
    };
    // SAFETY: HWND winit valide sur le thread UI ; position et taille appliquées atomiquement.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            x.round() as i32,
            y.round() as i32,
            width.max(1.0).round() as i32,
            height.max(1.0).round() as i32,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Rend l'overlay transparent (ou non) au test de clic de la souris.
///
/// Passe par une sous-classe plutôt que par `Window::set_cursor_hittest` : winit
/// ajouterait `WS_EX_LAYERED`, incompatible avec la composition DirectComposition
/// (`with_no_redirection_bitmap`).
pub fn set_overlay_click_through(overlay: &Window, click_through: bool) {
    let Some(hwnd) = window_hwnd(overlay) else {
        return;
    };
    // SAFETY: HWND winit valide, sur le thread UI qui a créé la fenêtre. Réinstaller ou
    // retirer deux fois la même paire procédure/ID est sans effet.
    unsafe {
        if click_through {
            let _ = SetWindowSubclass(
                hwnd,
                Some(overlay_passthrough_subclass_proc),
                OVERLAY_PASSTHROUGH_SUBCLASS_ID,
                0,
            );
        } else {
            let _ = RemoveWindowSubclass(
                hwnd,
                Some(overlay_passthrough_subclass_proc),
                OVERLAY_PASSTHROUGH_SUBCLASS_ID,
            );
        }
    }
}

unsafe extern "system" fn overlay_passthrough_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid: usize,
    _ref_data: usize,
) -> LRESULT {
    if msg == WM_NCHITTEST {
        return LRESULT(HTTRANSPARENT as isize);
    }
    // SAFETY: les appels de sous-classement utilisent la fenêtre et l'ID fournis au callback.
    unsafe {
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(overlay_passthrough_subclass_proc), uid);
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

unsafe extern "system" fn frame_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid: usize,
    _ref_data: usize,
) -> LRESULT {
    // SAFETY: pour WM_STYLECHANGING, Win32 fournit un STYLESTRUCT modifiable.
    // Les appels de sous-classement utilisent la fenêtre et l'ID fournis au callback.
    unsafe {
        if msg == WM_STYLECHANGING && wparam.0 as i32 == GWL_STYLE.0 && lparam.0 != 0 {
            // Winit réapplique les styles lors des changements d'état de la fenêtre.
            (*(lparam.0 as *mut STYLESTRUCT)).styleNew &= !WS_SYSMENU.0;
        }
        if msg == WM_NCHITTEST {
            if let Some(hit) = frame_resize_hit(hwnd, lparam) {
                return hit;
            }
        }
        if msg == WM_WINDOWPOSCHANGED {
            let bound = floating_overlays()
                .lock()
                .ok()
                .and_then(|map| map.get(&(hwnd.0 as isize)).copied());
            if let Some(overlay_raw) = bound {
                sync_bound_floating_overlay(hwnd, HWND(overlay_raw as _));
            }
        }
        if msg == WM_NCDESTROY {
            if let Ok(mut map) = floating_overlays().lock() {
                map.remove(&(hwnd.0 as isize));
            }
            let _ = RemoveWindowSubclass(hwnd, Some(frame_subclass_proc), uid);
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

fn frame_resize_hit(hwnd: HWND, lparam: LPARAM) -> Option<LRESULT> {
    let mut point = POINT {
        x: i32::from(lparam.0 as i16),
        y: i32::from((lparam.0 >> 16) as i16),
    };
    let mut rect = RECT::default();
    // SAFETY: HWND du callback et structures Win32 locales accessibles en écriture.
    let dpi = unsafe {
        // Winit retire WS_THICKFRAME quand la fenêtre passe en plein écran.
        if IsZoomed(hwnd).as_bool()
            || GetWindowLongPtrW(hwnd, GWL_STYLE) & WS_THICKFRAME.0 as isize == 0
        {
            return None;
        }
        if !ScreenToClient(hwnd, &mut point).as_bool() {
            return None;
        }
        GetClientRect(hwnd, &mut rect).ok()?;
        GetDpiForWindow(hwnd.0)
    };
    if !(rect.left..rect.right).contains(&point.x) || !(rect.top..rect.bottom).contains(&point.y) {
        return None;
    }

    let scale = f64::from(if dpi == 0 { 96 } else { dpi }) / 96.0;
    let hit = win_nchittest_resize(
        f64::from(point.x - rect.left) / scale,
        f64::from(point.y - rect.top) / scale,
        f64::from(rect.right - rect.left) / scale,
        f64::from(rect.bottom - rect.top) / scale,
        WINDOWS_RESIZE_BORDER,
        16.0,
        138.0,
    );
    Some(LRESULT(match hit {
        Some(ResizeDirection::West) => HTLEFT,
        Some(ResizeDirection::East) => HTRIGHT,
        Some(ResizeDirection::North) => HTTOP,
        Some(ResizeDirection::South) => HTBOTTOM,
        Some(ResizeDirection::NorthWest) => HTTOPLEFT,
        Some(ResizeDirection::NorthEast) => HTTOPRIGHT,
        Some(ResizeDirection::SouthWest) => HTBOTTOMLEFT,
        Some(ResizeDirection::SouthEast) => HTBOTTOMRIGHT,
        None => HTCLIENT,
    } as isize))
}

/// L'ombre des fenêtres sans décorations décale la zone cliente de winit
/// d'un pixel dans WM_NCCALCSIZE. La retirer avant de passer en plein écran.
/// À la sortie, le fond et ses marges sont réappliqués selon les réglages.
pub fn set_fullscreen_frame(window: &Window, active: bool) {
    use winit::platform::windows::{Color, CornerPreference, WindowExtWindows};
    window.set_undecorated_shadow(!active);
    window.set_border_color((!active).then_some(Color::SYSTEM_DEFAULT));
    window.set_corner_preference(if active {
        CornerPreference::DoNotRound
    } else {
        CornerPreference::Default
    });
    if active {
        if let Some(hwnd) = window_hwnd(window) {
            // SAFETY: fenêtre principale valide sur le thread UI, marges nulles.
            unsafe {
                let backdrop = DWMSBT_NONE;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    std::ptr::from_ref(&backdrop).cast(),
                    std::mem::size_of_val(&backdrop) as u32,
                );
                let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS::default());
            }
        }
    }
}

pub fn set_window_translucent(window: &Window, enabled: bool, dark: bool) -> bool {
    let Some(hwnd) = window_hwnd(window) else {
        return false;
    };
    let dark = i32::from(dark);
    let glass = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };
    let shadow = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 1,
        cyBottomHeight: 0,
    };
    // SAFETY: handle winit valide, valeurs de la taille attendue par chaque attribut.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            std::ptr::from_ref(&dark).cast(),
            std::mem::size_of_val(&dark) as u32,
        );
        let set_backdrop = |backdrop: DWM_SYSTEMBACKDROP_TYPE| {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                std::ptr::from_ref(&backdrop).cast(),
                std::mem::size_of_val(&backdrop) as u32,
            )
        };
        if enabled && DwmExtendFrameIntoClientArea(hwnd, &glass).is_ok() {
            let backdrops = match std::env::var("IMAGINE_WIN_BACKDROP").as_deref() {
                Ok("mica_alt") => [
                    DWMSBT_TABBEDWINDOW,
                    DWMSBT_TRANSIENTWINDOW,
                    DWMSBT_MAINWINDOW,
                ],
                Ok("mica") => [
                    DWMSBT_MAINWINDOW,
                    DWMSBT_TRANSIENTWINDOW,
                    DWMSBT_TABBEDWINDOW,
                ],
                _ => [
                    DWMSBT_TRANSIENTWINDOW,
                    DWMSBT_TABBEDWINDOW,
                    DWMSBT_MAINWINDOW,
                ],
            };
            if backdrops
                .into_iter()
                .any(|backdrop| set_backdrop(backdrop).is_ok())
            {
                return true;
            }
        }
        let _ = set_backdrop(DWMSBT_NONE);
        let _ = DwmExtendFrameIntoClientArea(hwnd, &shadow);
    }
    false
}

/// Mémoire privée (ou working set à défaut) d'un handle de processus.
fn private_bytes(h: HANDLE) -> u64 {
    // SAFETY: struct zéro-initialisée puis `cb` renseigné ; `h` est un handle valide.
    unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(
            h,
            (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            c.cb,
        );
        if ok == 0 {
            0
        } else if c.PrivateUsage != 0 {
            c.PrivateUsage as u64
        } else {
            c.WorkingSetSize as u64
        }
    }
}

/// Liste `(pid, ppid)` de tous les processus.
fn process_list() -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    // SAFETY: snapshot système ; l'entrée a `dwSize` renseigné ; handle fermé en fin.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            out.push((e.th32ProcessID, e.th32ParentProcessID));
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

pub fn sample() -> (u64, u64, usize, &'static str) {
    // SAFETY: pseudo-handle du processus courant.
    let (app, me) = unsafe { (private_bytes(GetCurrentProcess()), GetCurrentProcessId()) };
    let list = process_list();
    // Fixpoint : descendants de `me`.
    let mut desc: Vec<u32> = Vec::new();
    loop {
        let before = desc.len();
        for &(pid, ppid) in &list {
            if pid != me && pid != 0 && (ppid == me || desc.contains(&ppid)) && !desc.contains(&pid)
            {
                desc.push(pid);
            }
        }
        if desc.len() == before {
            break;
        }
    }
    let mut total = 0u64;
    let mut count = 0usize;
    for pid in desc {
        // SAFETY: handle fermé immédiatement après lecture.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                continue;
            }
            total = total.saturating_add(private_bytes(h));
            count += 1;
            CloseHandle(h);
        }
    }
    (app, total, count, "PrivateUsage")
}

pub fn pressure() -> MemoryPressure {
    // SAFETY: struct zéro-initialisée avec `dwLength` renseigné.
    let load = unsafe {
        let mut s: MEMORYSTATUSEX = std::mem::zeroed();
        s.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut s) != 0 {
            s.dwMemoryLoad
        } else {
            0
        }
    };
    if load >= 93 {
        MemoryPressure::Critical
    } else if load >= 85 {
        MemoryPressure::Warning
    } else {
        MemoryPressure::Normal
    }
}

const CF_UNICODETEXT: u32 = 13;

pub fn read_clipboard_text() -> Option<String> {
    // SAFETY: protocole Win32 du presse-papiers ; chaque ressource ouverte est libérée.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return None;
        }
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle.is_null() {
            CloseClipboard();
            return None;
        }
        let ptr = GlobalLock(handle).cast::<u16>().cast_const();
        if ptr.is_null() {
            CloseClipboard();
            return None;
        }
        let mut len = 0usize;
        while len < 1_000_000 && *ptr.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        GlobalUnlock(handle);
        CloseClipboard();
        (!s.is_empty()).then_some(s)
    }
}

pub fn write_clipboard_text(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    // SAFETY: protocole Win32 ; le bloc n'est libéré que si le presse-papiers n'en prend pas la propriété.
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let dst = GlobalLock(hmem).cast::<u16>();
        if dst.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        GlobalUnlock(hmem);
        let ok = !SetClipboardData(CF_UNICODETEXT, hmem).is_null();
        if !ok {
            GlobalFree(hmem);
        }
        CloseClipboard();
        ok
    }
}

fn window_hwnd(window: &Window) -> Option<HWND> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as _)),
        _ => None,
    }
}

pub fn window_native_id(window: &Window) -> usize {
    window_hwnd(window).map_or(0, |hwnd| hwnd.0 as usize)
}

pub fn bind_owner_floating_overlay(main: &Window, overlay: Option<&Window>) {
    let Some(main_hwnd) = window_hwnd(main) else {
        return;
    };
    let overlay_hwnd = overlay.and_then(window_hwnd);
    if let Ok(mut map) = floating_overlays().lock() {
        match overlay_hwnd {
            Some(hwnd) => {
                map.insert(main_hwnd.0 as isize, hwnd.0 as isize);
            }
            None => {
                map.remove(&(main_hwnd.0 as isize));
            }
        }
    }
    if let Some(hwnd) = overlay_hwnd {
        sync_bound_floating_overlay(main_hwnd, hwnd);
    }
}

pub fn set_floating_overlay_hit_regions(overlay: &Window, regions: &[FloatingRegion], scale: f32) {
    let Some(hwnd) = window_hwnd(overlay) else {
        return;
    };
    let scale = if scale.is_finite() && scale > 0.0 {
        f64::from(scale)
    } else {
        1.0
    };
    let to_physical = |value: f64| (value * scale).round() as i32;
    // SAFETY: le HWND appartient à l'overlay. Les régions GDI restent à notre charge jusqu'à ce
    // que `SetWindowRgn` réussisse et transfère la propriété à Windows.
    unsafe {
        let mut combined = HRGN::default();
        for region in regions {
            if region.width <= 0.0 || region.height <= 0.0 {
                continue;
            }
            let x = f64::from(region.x);
            let y = f64::from(region.y);
            let x1 = to_physical(x);
            let y1 = to_physical(y);
            let x2 = to_physical(x + f64::from(region.width));
            let y2 = to_physical(y + f64::from(region.height));
            if x2 <= x1 || y2 <= y1 {
                continue;
            }
            let max_dim = (x2 - x1).min(y2 - y1).max(0);
            let diameter = to_physical(f64::from(region.radius.max(0.0)) * 2.0).clamp(0, max_dim);
            let next = if diameter > 0 {
                // `CreateRoundRectRgn` exclut les bords droit et bas d'un pixel supplémentaire
                // par rapport à `CreateRectRgn` (contrat GDI Win32).
                CreateRoundRectRgn(x1, y1, x2 + 1, y2 + 1, diameter, diameter)
            } else {
                CreateRectRgn(x1, y1, x2, y2)
            };
            if next.is_invalid() {
                if !combined.is_invalid() {
                    let _ = DeleteObject(combined.into());
                }
                return;
            }
            if combined.is_invalid() {
                combined = next;
            } else {
                let result = CombineRgn(Some(combined), Some(combined), Some(next), RGN_OR);
                let _ = DeleteObject(next.into());
                if result == RGN_ERROR {
                    let _ = DeleteObject(combined.into());
                    return;
                }
            }
        }
        if combined.is_invalid() {
            combined = CreateRectRgn(0, 0, 0, 0);
            if combined.is_invalid() {
                return;
            }
        }
        if SetWindowRgn(hwnd, Some(combined), true) == 0 {
            let _ = DeleteObject(combined.into());
        }
    }
}

pub fn attach_overlay(parent: &Window, overlay: &Window) {
    let (Some(owner), Some(hwnd)) = (window_hwnd(parent), window_hwnd(overlay)) else {
        return;
    };
    // SAFETY: les HWND sont valides tant que les fenêtres vivent. L’appel est fait sur le thread UI.
    unsafe {
        // Le shell retire le bouton de la barre des tâches lors du masquage, avec l’ancien style.
        let was_visible = IsWindowVisible(hwnd).as_bool();
        if was_visible {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let style = (style | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) & !WS_EX_APPWINDOW.0;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style as _);
        SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, owner.0 as _);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        if was_visible {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

pub fn detach_overlay(_parent: &Window, _overlay: &Window) {
    // Win32 supprime le lien de propriété à la destruction du HWND de l’overlay.
}

pub fn set_overlay_clip_regions(
    overlay: &Window,
    panels: &[(f32, f32, f32, f32, f32)],
    scale: f64,
) {
    let Some(hwnd) = window_hwnd(overlay) else {
        return;
    };
    let to_physical = |value: f64| (value * scale).round() as i32;
    // SAFETY: le HWND appartient à l’overlay. Les régions créées restent à notre charge
    // jusqu’à ce que SetWindowRgn réussisse et que Windows prenne la propriété de la région finale.
    unsafe {
        if panels.is_empty() {
            SetWindowRgn(hwnd, None, true);
            return;
        }

        let mut region = HRGN::default();
        for &(x, y, width, height, radius) in panels {
            let (x, y) = (f64::from(x), f64::from(y));
            let x1 = to_physical(x);
            let y1 = to_physical(y);
            let x2 = to_physical(x + f64::from(width));
            let y2 = to_physical(y + f64::from(height));
            let diameter = to_physical(f64::from(radius.max(0.0)) * 2.0);
            let next = if diameter > 0 {
                CreateRoundRectRgn(x1, y1, x2 + 1, y2 + 1, diameter, diameter)
            } else {
                CreateRectRgn(x1, y1, x2, y2)
            };
            if next.is_invalid() {
                if !region.is_invalid() {
                    let _ = DeleteObject(region.into());
                }
                return;
            }
            if region.is_invalid() {
                region = next;
            } else {
                let result = CombineRgn(Some(region), Some(region), Some(next), RGN_OR);
                let _ = DeleteObject(next.into());
                if result == RGN_ERROR {
                    let _ = DeleteObject(region.into());
                    return;
                }
            }
        }
        if SetWindowRgn(hwnd, Some(region), true) == 0 {
            let _ = DeleteObject(region.into());
        }
    }
}

/// Redonne le focus clavier Win32 à la fenêtre parente (retire-le au HWND enfant WebView2).
pub fn focus_chrome(window: &Window) {
    let Some(hwnd) = window_hwnd(window) else {
        return;
    };
    // SAFETY: le HWND fourni par winit est valide tant que la fenêtre vit ; SetFocus est appelé
    // depuis le thread qui possède la fenêtre (thread UI).
    unsafe {
        SetFocus(hwnd.0);
    }
}

pub fn open_file(path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if path.trim().is_empty() || !p.exists() {
        return Err("Fichier introuvable".into());
    }
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` est une chaîne UTF-16 terminée par NUL ; `ShellExecuteW` lance l'action par défaut.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            windows::core::PCWSTR(wide.as_ptr()),
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        return Err("Impossible d’ouvrir le fichier".into());
    }
    Ok(())
}

pub fn reveal_in_folder(path: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let p = Path::new(path);
    if path.trim().is_empty() {
        return Err("Chemin introuvable".into());
    }
    if p.exists() {
        // `raw_arg` : `arg` entourerait tout l'argument de guillemets dès qu'il contient un
        // espace, forme que l'Explorateur ne comprend pas.
        if let Some(raw) = crate::format_explorer_select_arg(path) {
            std::process::Command::new("explorer.exe")
                .raw_arg(raw)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("Impossible d’afficher le dossier : {e}"))?;
            return Ok(());
        }
    }
    let Some(parent) = p.parent().filter(|d| d.exists()) else {
        return Err("Dossier introuvable".into());
    };
    let wide: Vec<u16> = parent.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` est une chaîne UTF-16 terminée par NUL vers un dossier existant.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            windows::core::PCWSTR(wide.as_ptr()),
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        return Err("Impossible d’afficher le dossier".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_browser_registration_records_associations_and_quoted_executable() {
        let mut entries = std::collections::BTreeMap::new();
        write_default_browser_registration(
            Path::new(r"C:\Applications web\Imaginé.exe"),
            |key, name, value| {
                let value = String::from_utf16(value.strip_suffix(&[0]).unwrap()).unwrap();
                assert!(entries
                    .insert((key.to_owned(), name.to_owned()), value)
                    .is_none());
            },
        );
        let get = |key: &str, name: &str| entries[&(key.to_owned(), name.to_owned())].as_str();
        let capabilities = get(r"Software\RegisteredApplications", "Imagine");
        assert_eq!(
            capabilities,
            r"Software\Clients\StartMenuInternet\Imagine\Capabilities"
        );
        assert_eq!(get(capabilities, "ApplicationName"), "Imagine");
        assert!(!get(capabilities, "ApplicationDescription").is_empty());
        for protocol in ["http", "https"] {
            assert_eq!(
                get(&format!(r"{capabilities}\URLAssociations"), protocol),
                "ImagineHTML"
            );
        }
        for extension in [".htm", ".html"] {
            assert_eq!(
                get(&format!(r"{capabilities}\FileAssociations"), extension),
                "ImagineHTML"
            );
        }
        for key in [
            r"Software\Clients\StartMenuInternet\Imagine\shell\open\command",
            r"Software\Classes\ImagineHTML\shell\open\command",
        ] {
            assert_eq!(
                get(key, ""),
                r#""C:\Applications web\Imaginé.exe" --url "%1""#
            );
        }
    }
}
