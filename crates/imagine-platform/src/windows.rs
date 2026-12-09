//! Implémentation Windows (Win32).

use imagine_core::MemoryPressure;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE,
    DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWM_SYSTEMBACKDROP_TYPE,
};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRoundRectRgn, DeleteObject, SetWindowRgn, HRGN, RGN_ERROR, RGN_OR,
};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowLongPtrW, IsWindowVisible, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWLP_HWNDPARENT, GWL_EXSTYLE, GWL_STYLE, STYLESTRUCT, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WM_NCDESTROY,
    WM_STYLECHANGING, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_SYSMENU,
};
use windows_sys::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, INVALID_HANDLE_VALUE};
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
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use winit::window::Window;

const FRAME_SUBCLASS_ID: usize = 0x494D_4652; // "IMFR"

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
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(frame_subclass_proc), uid);
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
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
            let diameter = to_physical(f64::from(radius.max(0.0)) * 2.0);
            let next = CreateRoundRectRgn(
                to_physical(x),
                to_physical(y),
                to_physical(x + f64::from(width)),
                to_physical(y + f64::from(height)),
                diameter,
                diameter,
            );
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
