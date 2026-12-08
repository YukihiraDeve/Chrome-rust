//! Implémentation Windows (windows-sys).

use imagine_core::MemoryPressure;
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub fn sample() -> (u64, u64, usize, &'static str) {
    // SAFETY: struct zéro-initialisée puis `cb` renseigné ; pseudo-handle du processus courant.
    let private = unsafe {
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            c.cb,
        );
        if ok != 0 {
            c.PrivateUsage as u64
        } else {
            0
        }
    };
    // Les sous-processus WebView2 ne sont pas énumérés ici (à enrichir ultérieurement).
    (private, 0, 0, "PrivateUsage")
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

/// Lecture du presse-papiers non implémentée sous Windows pour l'instant.
pub fn read_clipboard_text() -> Option<String> {
    None
}
