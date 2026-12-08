//! Interface GPU native d'Imagine : génère des `DrawList`, des zones de clic
//! et le rectangle de contenu (WebView) à partir de l'état du navigateur.
//! Aucune dépendance fenêtre/GPU : tout est testable unitairement.

mod draw;
pub mod layout;
pub mod omnibox;
pub mod pages;
pub mod state;
pub mod theme;

pub use layout::{build_frame, FrameOutput, PageData, RenderInput};
pub use state::{ContextMenuItem, ContextMenuState, HitBox, PendingPassword, PlatformChrome, UiAction, UiState};
pub use theme::ThemePalette;

#[cfg(test)]
mod tests;
