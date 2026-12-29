//! Interface GPU native d'Imagine : génère des `DrawList`, des zones de clic
//! et le rectangle de contenu (WebView) à partir de l'état du navigateur.
//! Aucune dépendance fenêtre/GPU : tout est testable unitairement.

mod bookmarks_page;
pub mod components;
pub mod customize;
mod dialog;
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
pub mod tokens;

pub use bookmarks_page::BOOKMARK_MANAGER_ROW_H;
pub use customize::{opacity_from_slider_x, slider_fraction_from_opacity};
pub use draw::counted;
pub use layout::{
    action_tooltip_label, apply_detached_pip_drag, apply_pip_drag, build_frame,
    detached_pip_initial_rect, detached_pip_min_size, detached_pip_rect_for_aspect,
    normalize_pip_aspect, pip_rect, pip_rect_for_aspect, resolve_pip_rect, reveal_scroll,
    FrameOutput, MainMenuScrollPanel, PageData, RenderInput, COMPACT_TOP_EDGE_TRIGGER_H,
    COMPACT_TOP_SAFE_H, SPLIT_PANE_HEADER_H, SPLIT_PANE_PAD,
};
pub use menu::{
    handle_context_menu_key, handle_main_menu_key, main_menu_keyboard_active, MainMenuContext,
    MenuKeyOutcome, MenuNavKey,
};
pub use onboarding::{
    handle_onboarding_key, OnboardingImportSource, OnboardingKeyOutcome, OnboardingNavKey,
    OnboardingState, OnboardingStep,
};
pub use pages::search_key;
pub use state::{
    BookmarkDragPreview, BookmarkDragSurface, BookmarkPopoverState, ContextMenuItem,
    ContextMenuState, ExtensionsView, HitBox, MainMenuFocus, MainSubmenu, MotionSnapshot,
    PendingCatalogConsent, PendingConfirmation, PendingPassword, PlatformChrome, SettingsSection,
    SplitDividerDragVisual, ToastMessage, ToastTone, UiAction, UiState, DEFAULT_PIP_ASPECT,
};
pub use theme::ThemePalette;

#[cfg(test)]
mod tests;
