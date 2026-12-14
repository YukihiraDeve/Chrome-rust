//! Logique métier pure d'Imagine : aucune dépendance OS/GPU.

pub mod catalog;
pub mod extensions;
pub mod input;
pub mod memory;
pub mod password_site;
pub mod sensitive_page;
pub mod split;
pub mod state;
pub mod types;
pub mod webextensions;

pub use input::{
    classify_input, classify_input_with_engine, extract_monogram, extract_origin,
    split_display_url, DisplayUrl, InputIntent,
};
pub use memory::{
    evaluate_memory_policy, evaluate_memory_policy_with_visible, soft_budget_release_candidate,
    soft_memory_budget_exceeded, MemoryAction, MemoryPolicy, MemoryPressure, SOFT_MEMORY_SETTLE_MS,
};
pub use split::{
    apply_divider_drag, clamp_ratios, compute_split_geometry, equalize_ratios, snap_ratio,
    SplitDivider, SplitDividerKind, SplitGeometry, SplitRect, SPLIT_GUTTER, SPLIT_MIN_PANE_H,
    SPLIT_MIN_PANE_W, SPLIT_SNAP_EPSILON,
};
pub use state::{
    AppSettings, BrowserState, DEFAULT_CHROME_OPACITY, MAX_CHROME_OPACITY, MIN_CHROME_OPACITY,
};
pub use types::*;
