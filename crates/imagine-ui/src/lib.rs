//! Interface GPU native d'Imagine : génère des `DrawList`, des zones de clic
//! et le rectangle de contenu (WebView) à partir de l'état du navigateur.
//! Aucune dépendance fenêtre/GPU : tout est testable unitairement.

mod bookmarks_page;
pub mod customize;
mod draw;
pub mod layout;
mod menu;
pub mod omnibox;
pub mod onboarding;
pub mod pages;
mod settings_page;
pub mod state;
pub mod theme;

pub use bookmarks_page::BOOKMARK_MANAGER_ROW_H;
pub use layout::{
    apply_pip_drag, build_frame, normalize_pip_aspect, pip_rect, pip_rect_for_aspect, resolve_pip_rect,
    FrameOutput, PageData, RenderInput, COMPACT_TOP_EDGE_TRIGGER_H, COMPACT_TOP_SAFE_H,
};
pub use onboarding::{OnboardingImportSource, OnboardingState, OnboardingStep};
pub use state::{
    BookmarkDragPreview, BookmarkDragSurface, BookmarkPopoverState, ContextMenuItem, ContextMenuState, HitBox, MainSubmenu, PendingPassword,
    PlatformChrome, SettingsSection, UiAction, UiState, DEFAULT_PIP_ASPECT,
};
pub use theme::ThemePalette;

#[cfg(test)]
mod tests;
