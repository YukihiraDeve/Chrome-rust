//! Mesure mémoire multi-processus et pression mémoire.

use imagine_core::MemoryPressure;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemorySnapshot {
    pub app_bytes: u64,
    pub web_subprocesses_bytes: u64,
    pub total_bytes: u64,
    pub subprocess_count: usize,
    pub pressure: MemoryPressure,
    pub metric_name: &'static str,
}

/// Échantillonne la mémoire de l'application et de ses sous-processus.
pub fn sample_memory() -> MemorySnapshot {
    let (app_bytes, web_subprocesses_bytes, subprocess_count, metric_name) = platform_sample();
    MemorySnapshot {
        app_bytes,
        web_subprocesses_bytes,
        total_bytes: app_bytes.saturating_add(web_subprocesses_bytes),
        subprocess_count,
        pressure: detect_memory_pressure(),
        metric_name,
    }
}

#[cfg(target_os = "macos")]
fn platform_sample() -> (u64, u64, usize, &'static str) {
    crate::macos::sample()
}

#[cfg(target_os = "windows")]
fn platform_sample() -> (u64, u64, usize, &'static str) {
    crate::windows::sample()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_sample() -> (u64, u64, usize, &'static str) {
    (0, 0, 0, "none")
}

/// Pression mémoire signalée par l'OS.
pub fn detect_memory_pressure() -> MemoryPressure {
    #[cfg(target_os = "macos")]
    {
        crate::macos::pressure()
    }
    #[cfg(target_os = "windows")]
    {
        crate::windows::pressure()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        MemoryPressure::Normal
    }
}
