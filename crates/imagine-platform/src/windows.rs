//! Implémentation Windows (windows-sys).

use imagine_core::MemoryPressure;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::Foundation::{CloseHandle, GlobalFree, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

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

/// Redonne le focus clavier Win32 à la fenêtre parente (retire-le au HWND enfant WebView2).
pub fn focus_chrome(window: &winit::window::Window) {
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(h) = handle.as_raw() else {
        return;
    };
    // SAFETY: le HWND fourni par winit est valide tant que la fenêtre vit ; SetFocus est appelé
    // depuis le thread qui possède la fenêtre (thread UI).
    unsafe {
        SetFocus(h.hwnd.get() as *mut std::ffi::c_void);
    }
}
