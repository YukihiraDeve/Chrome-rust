//! Interface GPU native d'Imagine : génère des `DrawList`, des zones de clic
//! et le rectangle de contenu (WebView) à partir de l'état du navigateur.
//! Aucune dépendance fenêtre/GPU : tout est testable unitairement.

mod bookmarks_page;
pub mod customize;
mod draw;
mod extensions_page;
pub mod layout;
mod menu;
pub mod omnibox;
pub mod onboarding;
pub mod pages;
mod settings_page;
mod split_ui;
pub mod state;
pub mod theme;

pub use bookmarks_page::BOOKMARK_MANAGER_ROW_H;
pub use customize::{opacity_from_slider_x, slider_fraction_from_opacity};
pub use layout::{
    apply_detached_pip_drag, apply_pip_drag, build_frame, detached_pip_initial_rect,
    detached_pip_min_size, detached_pip_rect_for_aspect, normalize_pip_aspect, pip_rect,
    pip_rect_for_aspect, resolve_pip_rect, FrameOutput, PageData, RenderInput,
    COMPACT_TOP_EDGE_TRIGGER_H, COMPACT_TOP_SAFE_H, SPLIT_PANE_HEADER_H, SPLIT_PANE_PAD,
};
pub use onboarding::{OnboardingImportSource, OnboardingState, OnboardingStep};
pub use state::{
    BookmarkDragPreview, BookmarkDragSurface, BookmarkPopoverState, ContextMenuItem,
    ContextMenuState, ExtensionsView, HitBox, MainSubmenu, PendingCatalogConsent, PendingPassword,
    PlatformChrome, SettingsSection, SplitDividerDragVisual, UiAction, UiState, DEFAULT_PIP_ASPECT,
};
pub use theme::ThemePalette;

#[cfg(test)]
mod tests;
