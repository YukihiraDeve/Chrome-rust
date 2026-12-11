//! Logique métier pure d'Imagine : aucune dépendance OS/GPU.

pub mod input;
pub mod memory;
pub mod password_site;
pub mod state;
pub mod types;

pub use input::{
    classify_input, classify_input_with_engine, extract_monogram, extract_origin, split_display_url,
    DisplayUrl, InputIntent,
};
pub use memory::{evaluate_memory_policy, MemoryAction, MemoryPolicy, MemoryPressure};
pub use state::{AppSettings, BrowserState};
pub use types::*;
