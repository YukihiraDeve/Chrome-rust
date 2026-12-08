//! Palettes Clair / Sombre relevées sur les maquettes.

use imagine_core::ResolvedTheme;
use imagine_gpu::Color;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemePalette {
    pub chrome_bg: Color,
    pub toolbar_bg: Color,
    pub content_bg: Color,
    pub surface: Color,
    pub surface_alt: Color,
    pub surface_hover: Color,
    pub overlay_bg: Color,
    pub overlay_selected: Color,
    pub border: Color,
    pub border_strong: Color,
    pub accent: Color,
    pub accent_bright: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub badge_bg: Color,
    pub shadow: Color,
    pub on_accent: Color,
}

impl ThemePalette {
    pub fn for_theme(theme: ResolvedTheme) -> Self {
        let h = Color::from_hex;
        match theme {
            ResolvedTheme::Dark => Self {
                chrome_bg: h(0x0F0F11),
                toolbar_bg: h(0x141417),
                content_bg: h(0x18181B),
                surface: h(0x222226),
                surface_alt: h(0x222226),
                surface_hover: h(0x2A2A2F),
                overlay_bg: h(0x1C1C20),
                overlay_selected: h(0x29292F),
                border: h(0x2E2E33),
                border_strong: h(0x3A3A42),
                accent: h(0xC84B11),
                accent_bright: h(0xE05A1B),
                text_primary: h(0xF4F4F5),
                text_secondary: h(0xA1A1AA),
                text_muted: h(0x71717A),
                badge_bg: h(0x26262B),
                shadow: Color::from_hex_alpha(0x000000, 0.55),
                on_accent: h(0xFFFFFF),
            },
            ResolvedTheme::Light => Self {
                chrome_bg: h(0xEFEFF1),
                toolbar_bg: h(0xFFFFFF),
                content_bg: h(0xFFFFFF),
                surface: h(0xFFFFFF),
                surface_alt: h(0xF3F3F5),
                surface_hover: h(0xE8E8EC),
                overlay_bg: h(0xFFFFFF),
                overlay_selected: h(0xF2F2F5),
                border: h(0xE2E2E6),
                border_strong: h(0xD4D4DA),
                accent: h(0xC84B11),
                accent_bright: h(0xE05A1B),
                text_primary: h(0x18181B),
                text_secondary: h(0x6B6B73),
                text_muted: h(0x8E8E96),
                badge_bg: h(0xF4F4F6),
                shadow: Color::from_hex_alpha(0x000000, 0.16),
                on_accent: h(0xFFFFFF),
            },
        }
    }
}
