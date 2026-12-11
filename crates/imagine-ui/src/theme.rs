//! Palettes Clair / Sombre relevées sur les maquettes.

use imagine_core::{AccentColor, ResolvedTheme, MAX_CHROME_OPACITY, MIN_CHROME_OPACITY};
use imagine_gpu::Color;

use crate::state::PlatformChrome;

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
    pub accent_soft: Color,
    pub newtab_tint_bg: Color,
    pub danger: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub badge_bg: Color,
    pub shadow: Color,
    pub on_accent: Color,
}

impl ThemePalette {
    pub fn with_chrome_translucency(
        mut self,
        enabled: bool,
        opacity_pct: u8,
        platform: PlatformChrome,
    ) -> Self {
        if enabled {
            let clamped = opacity_pct.clamp(MIN_CHROME_OPACITY, MAX_CHROME_OPACITY);
            let (chrome_alpha, toolbar_alpha) = if clamped >= MAX_CHROME_OPACITY {
                (1.0, 1.0)
            } else {
                match platform {
                    PlatformChrome::MacOs => {
                        let alpha = f32::from(clamped) / 100.0;
                        (alpha, (alpha + 0.05).min(0.96))
                    }
                    PlatformChrome::Windows => {
                        let t = f32::from(clamped - MIN_CHROME_OPACITY)
                            / f32::from(MAX_CHROME_OPACITY - MIN_CHROME_OPACITY);
                        let chrome = (t * 0.75).clamp(0.0, 0.96);
                        let toolbar = (0.30 + t * 0.65).clamp(0.30, 0.96);
                        (chrome, toolbar)
                    }
                }
            };
            self.chrome_bg = self.chrome_bg.with_alpha(chrome_alpha);
            self.toolbar_bg = self.toolbar_bg.with_alpha(toolbar_alpha);
        }
        self
    }

    pub fn for_theme(theme: ResolvedTheme) -> Self {
        Self::for_theme_and_accent(theme, AccentColor::Rust)
    }

    pub fn accent_swatch(theme: ResolvedTheme, accent: AccentColor) -> Color {
        let colors = AccentColors::new(accent);
        Color::from_hex(match theme {
            ResolvedTheme::Light => colors.base,
            ResolvedTheme::Dark => colors.dark_swatch,
        })
    }

    pub fn for_theme_and_accent(theme: ResolvedTheme, accent: AccentColor) -> Self {
        let h = Color::from_hex;
        let colors = AccentColors::new(accent);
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
                accent: h(if accent == AccentColor::Graphite {
                    colors.dark_swatch
                } else {
                    colors.base
                }),
                accent_bright: h(colors.dark_swatch),
                accent_soft: h(colors.dark_soft),
                newtab_tint_bg: h(colors.dark_tint),
                danger: h(0xF87171),
                text_primary: h(0xF4F4F5),
                text_secondary: h(0xA1A1AA),
                text_muted: h(0x71717A),
                badge_bg: h(0x26262B),
                shadow: Color::from_hex_alpha(0x000000, 0.55),
                on_accent: h(if accent == AccentColor::Graphite {
                    0x18181B
                } else {
                    0xFFFFFF
                }),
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
                accent: h(colors.base),
                accent_bright: h(colors.base),
                accent_soft: h(colors.light_soft),
                newtab_tint_bg: h(colors.light_tint),
                danger: h(0xB91C1C),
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

struct AccentColors {
    base: u32,
    dark_swatch: u32,
    light_soft: u32,
    dark_soft: u32,
    light_tint: u32,
    dark_tint: u32,
}

impl AccentColors {
    fn new(accent: AccentColor) -> Self {
        let (base, dark_swatch, light_soft, dark_soft, light_tint, dark_tint) = match accent {
            AccentColor::Rust => (0xC2410C, 0xFB7A3C, 0xFCEBE3, 0x422820, 0xFFF7F2, 0x2B201D),
            AccentColor::Blue => (0x2563EB, 0x6EA0FF, 0xE8F0FF, 0x263654, 0xF2F6FF, 0x17223A),
            AccentColor::Green => (0x15803D, 0x4ADE80, 0xE5F5EA, 0x203D2A, 0xF1FAF3, 0x182A20),
            AccentColor::Purple => (0x7C3AED, 0xA98BFF, 0xF1EAFE, 0x34284E, 0xF8F3FF, 0x251C39),
            AccentColor::Raspberry => (0xBE185D, 0xF472B6, 0xFCE7F3, 0x46253A, 0xFFF2F8, 0x2D1B29),
            AccentColor::Graphite => (0x3F3F46, 0xD4D4D8, 0xEBEBEE, 0x35353C, 0xF6F6F8, 0x232327),
        };
        Self {
            base,
            dark_swatch,
            light_soft,
            dark_soft,
            light_tint,
            dark_tint,
        }
    }
}
