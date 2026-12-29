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
    /// Contour des champs, cases et interrupteurs (>= 3:1 sur les fonds de page et de carte).
    pub border_control: Color,
    pub accent: Color,
    pub accent_bright: Color,
    /// Texte, lien ou icône d'accent posé sur un fond neutre (>= 4,5:1).
    /// Pour un remplissage, garder `accent` / `accent_bright` (texte : `on_accent`).
    pub accent_text: Color,
    pub accent_soft: Color,
    pub newtab_tint_bg: Color,
    /// Texte d'erreur ou libellé destructif posé sur un fond neutre.
    pub danger: Color,
    /// Fond du bouton qui valide une action destructive (texte : `on_danger`).
    pub danger_bg: Color,
    pub danger_bg_hover: Color,
    pub on_danger: Color,
    /// Texte d'avertissement non bloquant.
    pub warning: Color,
    /// Texte ou icône de réussite.
    pub success: Color,
    /// Fond d'un badge de réussite (texte : `success`).
    pub success_soft: Color,
    /// Voile translucide à superposer au fond d'un contrôle survolé.
    pub state_hover: Color,
    /// Voile translucide d'un contrôle enfoncé : plus marqué que le survol sur macOS,
    /// plus léger sur Windows (Fluent 2).
    pub state_pressed: Color,
    /// Fond du bouton de fermeture de fenêtre survolé.
    pub close_hover_bg: Color,
    pub on_close_hover: Color,
    /// Voile posé sous une boîte de dialogue.
    pub scrim: Color,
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
            ResolvedTheme::Light => colors.light_accent,
            ResolvedTheme::Dark => colors.dark_swatch,
        })
    }

    /// Palette de la plateforme courante.
    pub fn for_theme_and_accent(theme: ResolvedTheme, accent: AccentColor) -> Self {
        Self::for_theme_accent_platform(theme, accent, PlatformChrome::current())
    }

    pub fn for_theme_accent_platform(
        theme: ResolvedTheme,
        accent: AccentColor,
        platform: PlatformChrome,
    ) -> Self {
        let h = Color::from_hex;
        let colors = AccentColors::new(accent);
        let (state_hover, state_pressed) = state_layers(theme, platform);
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
                border_control: h(0x7A7A85),
                accent: h(colors.dark_accent),
                accent_bright: h(colors.dark_bright),
                accent_text: h(colors.dark_swatch),
                accent_soft: h(colors.dark_soft),
                newtab_tint_bg: h(colors.dark_tint),
                danger: h(0xF87171),
                danger_bg: h(0xDC2626),
                danger_bg_hover: h(0xB91C1C),
                on_danger: h(0xFFFFFF),
                warning: h(0xFBBF24),
                success: h(0x4ADE80),
                success_soft: h(0x16301F),
                state_hover,
                state_pressed,
                close_hover_bg: h(0xC42B1C),
                on_close_hover: h(0xFFFFFF),
                scrim: Color::from_hex_alpha(0x000000, 0.40),
                text_primary: h(0xF4F4F5),
                text_secondary: h(0xC2C2CA),
                text_muted: h(0x92929C),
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
                border_control: h(0x7C7C86),
                accent: h(colors.light_accent),
                accent_bright: h(colors.light_bright),
                accent_text: h(colors.light_bright),
                accent_soft: h(colors.light_soft),
                newtab_tint_bg: h(colors.light_tint),
                danger: h(0xB91C1C),
                danger_bg: h(0xB91C1C),
                danger_bg_hover: h(0x991B1B),
                on_danger: h(0xFFFFFF),
                warning: h(0x92400E),
                success: h(0x166534),
                success_soft: h(0xE3F4E8),
                state_hover,
                state_pressed,
                close_hover_bg: h(0xC42B1C),
                on_close_hover: h(0xFFFFFF),
                scrim: Color::from_hex_alpha(0x000000, 0.18),
                text_primary: h(0x18181B),
                text_secondary: h(0x4A4A52),
                text_muted: h(0x62626A),
                badge_bg: h(0xF4F4F6),
                shadow: Color::from_hex_alpha(0x000000, 0.16),
                on_accent: h(0xFFFFFF),
            },
        }
    }
}

/// Voiles (survol, appui) : noirs en clair, blancs en sombre.
fn state_layers(theme: ResolvedTheme, platform: PlatformChrome) -> (Color, Color) {
    let (ink, hover, pressed) = match (theme, platform) {
        (ResolvedTheme::Light, PlatformChrome::MacOs) => (0x000000, 0.05, 0.10),
        (ResolvedTheme::Dark, PlatformChrome::MacOs) => (0xFFFFFF, 0.07, 0.12),
        (ResolvedTheme::Light, PlatformChrome::Windows) => (0x000000, 0.06, 0.035),
        (ResolvedTheme::Dark, PlatformChrome::Windows) => (0xFFFFFF, 0.08, 0.045),
    };
    (
        Color::from_hex_alpha(ink, hover),
        Color::from_hex_alpha(ink, pressed),
    )
}

struct AccentColors {
    light_accent: u32,
    light_bright: u32,
    dark_accent: u32,
    dark_bright: u32,
    dark_swatch: u32,
    light_soft: u32,
    dark_soft: u32,
    light_tint: u32,
    dark_tint: u32,
}

impl AccentColors {
    fn new(accent: AccentColor) -> Self {
        let (
            light_accent,
            light_bright,
            dark_accent,
            dark_bright,
            dark_swatch,
            light_soft,
            dark_soft,
            light_tint,
            dark_tint,
        ) = match accent {
            AccentColor::Rust => (
                0xCD450D, 0xB53C0A, 0xCD450D, 0xD1460D, 0xFB7A3C, 0xFCEBE3, 0x38221B, 0xFFF7F2,
                0x2B201D,
            ),
            AccentColor::Blue => (
                0x2563EB, 0x1D4ED8, 0x316BEC, 0x346EEC, 0x6EA0FF, 0xE8F0FF, 0x1C2840, 0xF2F6FF,
                0x17223A,
            ),
            AccentColor::Green => (
                0x15803D, 0x166534, 0x16853F, 0x168740, 0x4ADE80, 0xE5F5EA, 0x172D1F, 0xF1FAF3,
                0x182A20,
            ),
            AccentColor::Purple => (
                0x7C3AED, 0x6D28D9, 0x8A4FEF, 0x8D53EF, 0xA98BFF, 0xF1EAFE, 0x2D2344, 0xF8F3FF,
                0x251C39,
            ),
            AccentColor::Raspberry => (
                0xBE185D, 0x9D174D, 0xDD1C6C, 0xE11C6E, 0xF472B6, 0xFCE7F3, 0x3B1F31, 0xFFF2F8,
                0x2D1B29,
            ),
            AccentColor::Graphite => (
                0x3F3F46, 0x27272A, 0xD4D4D8, 0xE4E4E7, 0xD4D4D8, 0xEBEBEE, 0x28282E, 0xF6F6F8,
                0x232327,
            ),
        };
        Self {
            light_accent,
            light_bright,
            dark_accent,
            dark_bright,
            dark_swatch,
            light_soft,
            dark_soft,
            light_tint,
            dark_tint,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn relative_luminance(color: Color) -> f64 {
        let [r, g, b, _] = color.to_linear_rgba();
        0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)
    }

    pub(crate) fn contrast_ratio(a: Color, b: Color) -> f64 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    fn usual_backgrounds(pal: &ThemePalette) -> [(&'static str, Color); 11] {
        [
            ("chrome_bg", pal.chrome_bg),
            ("toolbar_bg", pal.toolbar_bg),
            ("content_bg", pal.content_bg),
            ("surface", pal.surface),
            ("surface_alt", pal.surface_alt),
            ("surface_hover", pal.surface_hover),
            ("overlay_bg", pal.overlay_bg),
            ("overlay_selected", pal.overlay_selected),
            ("badge_bg", pal.badge_bg),
            ("newtab_tint_bg", pal.newtab_tint_bg),
            ("accent_soft", pal.accent_soft),
        ]
    }

    #[test]
    fn standard_text_meets_4_5_contrast_across_themes_and_accents() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);
                for (fg_name, fg) in [
                    ("text_primary", pal.text_primary),
                    ("text_secondary", pal.text_secondary),
                    ("text_muted", pal.text_muted),
                    ("danger", pal.danger),
                    ("warning", pal.warning),
                ] {
                    for (bg_name, bg) in usual_backgrounds(&pal) {
                        let ratio = contrast_ratio(fg, bg);
                        assert!(
                            ratio >= 4.5,
                            "{theme:?}/{accent:?}: {fg_name} sur {bg_name} = {ratio:.2}:1 (< 4.5:1)"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn accent_buttons_and_swatches_meet_4_5_contrast_in_normal_and_hover_states() {
        let white = Color::from_hex(0xFFFFFF);
        let dark_ink = Color::from_hex(0x18181B);
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);
                let rest = contrast_ratio(pal.on_accent, pal.accent);
                assert!(
                    rest >= 4.5,
                    "{theme:?}/{accent:?}: on_accent sur accent = {rest:.2}:1 (< 4.5:1)"
                );
                let hover = contrast_ratio(pal.on_accent, pal.accent_bright);
                assert!(
                    hover >= 4.5,
                    "{theme:?}/{accent:?}: on_accent sur accent_bright (survol/checkbox) = {hover:.2}:1 (< 4.5:1)"
                );
                let swatch = ThemePalette::accent_swatch(theme, accent);
                let swatch_ink = match theme {
                    ResolvedTheme::Light => white,
                    ResolvedTheme::Dark => dark_ink,
                };
                let swatch_ratio = contrast_ratio(swatch_ink, swatch);
                assert!(
                    swatch_ratio >= 4.5,
                    "{theme:?}/{accent:?}: coche sur accent_swatch = {swatch_ratio:.2}:1 (< 4.5:1)"
                );
            }
        }
    }

    #[test]
    fn danger_buttons_meet_4_5_contrast_and_stand_out_from_the_dialog() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            let pal = ThemePalette::for_theme(theme);
            assert_ne!(pal.danger_bg, pal.danger_bg_hover);
            for (state, fill) in [("repos", pal.danger_bg), ("survol", pal.danger_bg_hover)] {
                let text = contrast_ratio(pal.on_danger, fill);
                assert!(text >= 4.5, "{theme:?}/{state}: libellé = {text:.2}:1");
            }
            let shape = contrast_ratio(pal.danger_bg, pal.overlay_bg);
            assert!(shape >= 3.0, "{theme:?}: bouton sur carte = {shape:.2}:1");
        }
    }

    /// Couleur visible d'un voile translucide posé sur un fond opaque.
    fn composite(over: Color, bg: Color) -> Color {
        let mix = |o: f32, b: f32| o * over.a + b * (1.0 - over.a);
        Color {
            r: mix(over.r, bg.r),
            g: mix(over.g, bg.g),
            b: mix(over.b, bg.b),
            a: 1.0,
        }
    }

    const PLATFORMS: [PlatformChrome; 2] = [PlatformChrome::MacOs, PlatformChrome::Windows];

    #[test]
    fn control_border_meets_3_0_contrast_on_page_and_card_backgrounds() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            let pal = ThemePalette::for_theme(theme);
            for (name, bg) in [
                ("content_bg", pal.content_bg),
                ("surface", pal.surface),
                ("surface_alt", pal.surface_alt),
                ("overlay_bg", pal.overlay_bg),
            ] {
                let ratio = contrast_ratio(pal.border_control, bg);
                assert!(
                    ratio >= 3.0,
                    "{theme:?}: border_control sur {name} = {ratio:.2}:1"
                );
            }
        }
    }

    #[test]
    fn accent_text_meets_4_5_contrast_on_neutral_backgrounds() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);
                for (name, bg) in [
                    ("content_bg", pal.content_bg),
                    ("surface", pal.surface),
                    ("surface_alt", pal.surface_alt),
                    ("overlay_bg", pal.overlay_bg),
                    // Lignes survolées ou sélectionnées, et teinte d'accent douce.
                    ("surface_hover", pal.surface_hover),
                    ("overlay_selected", pal.overlay_selected),
                    ("accent_soft", pal.accent_soft),
                ] {
                    let ratio = contrast_ratio(pal.accent_text, bg);
                    assert!(
                        ratio >= 4.5,
                        "{theme:?}/{accent:?}: accent_text sur {name} = {ratio:.2}:1 (< 4.5:1)"
                    );
                }
            }
        }
    }

    #[test]
    fn semantic_colors_meet_text_and_icon_contrast() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);
                for (name, fg) in [
                    ("success", pal.success),
                    ("danger", pal.danger),
                    ("warning", pal.warning),
                ] {
                    // 4,5:1 en texte couvre aussi le seuil de 3:1 des icônes.
                    for (bg_name, bg) in usual_backgrounds(&pal) {
                        let ratio = contrast_ratio(fg, bg);
                        assert!(
                            ratio >= 4.5,
                            "{theme:?}/{accent:?}: {name} sur {bg_name} = {ratio:.2}:1"
                        );
                    }
                }
                let badge = contrast_ratio(pal.success, pal.success_soft);
                assert!(badge >= 4.5, "{theme:?}: badge de réussite = {badge:.2}:1");
                let close = contrast_ratio(pal.on_close_hover, pal.close_hover_bg);
                assert!(close >= 4.5, "{theme:?}: fermeture survolée = {close:.2}:1");
            }
        }
    }

    #[test]
    fn switch_track_on_and_off_are_told_apart_by_fill() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);
                // À OFF la piste est vide : son remplissage est le fond de la carte.
                for (name, off_fill) in [
                    ("content_bg", pal.content_bg),
                    ("surface", pal.surface),
                    ("surface_alt", pal.surface_alt),
                    ("overlay_bg", pal.overlay_bg),
                ] {
                    let ratio = contrast_ratio(pal.accent, off_fill);
                    assert!(
                        ratio >= 3.0,
                        "{theme:?}/{accent:?}: piste ON / OFF sur {name} = {ratio:.2}:1"
                    );
                }
                let knob_on = contrast_ratio(pal.on_accent, pal.accent);
                assert!(
                    knob_on >= 3.0,
                    "{theme:?}/{accent:?}: pouce ON = {knob_on:.2}:1"
                );
            }
        }
    }

    #[test]
    fn state_layers_follow_the_platform_and_keep_labels_readable() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for platform in PLATFORMS {
                let pal =
                    ThemePalette::for_theme_accent_platform(theme, AccentColor::Rust, platform);
                let (hover, pressed) = (pal.state_hover.a, pal.state_pressed.a);
                assert!(hover > 0.0 && pressed > 0.0);
                match platform {
                    PlatformChrome::MacOs => assert!(pressed > hover),
                    PlatformChrome::Windows => assert!(pressed < hover),
                }
                for layer in [pal.state_hover, pal.state_pressed] {
                    for (name, bg) in usual_backgrounds(&pal) {
                        for fg in [pal.text_primary, pal.text_secondary] {
                            let ratio = contrast_ratio(fg, composite(layer, bg));
                            assert!(
                                ratio >= 4.5,
                                "{theme:?}/{platform:?}: libellé sur {name} voilé = {ratio:.2}:1"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn legacy_constructors_match_the_current_platform() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            assert_eq!(
                ThemePalette::for_theme(theme),
                ThemePalette::for_theme_accent_platform(
                    theme,
                    AccentColor::Rust,
                    PlatformChrome::current()
                )
            );
        }
    }

    #[test]
    fn active_icons_and_controls_meet_3_0_contrast_across_themes_and_accents() {
        let white = Color::from_hex(0xFFFFFF);
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);
                for (icon_name, icon_color) in
                    [("accent", pal.accent), ("accent_bright", pal.accent_bright)]
                {
                    for (bg_name, bg) in usual_backgrounds(&pal) {
                        let ratio = contrast_ratio(icon_color, bg);
                        assert!(
                            ratio >= 3.0,
                            "{theme:?}/{accent:?}: icône {icon_name} sur {bg_name} = {ratio:.2}:1 (< 3.0:1)"
                        );
                    }
                }
                let off_switch_knob = contrast_ratio(white, pal.text_muted);
                assert!(
                    off_switch_knob >= 3.0,
                    "{theme:?}/{accent:?}: curseur blanc sur piste switch OFF (text_muted) = {off_switch_knob:.2}:1 (< 3.0:1)"
                );
            }
        }
    }

    #[test]
    fn text_hierarchy_and_hover_distinction_are_preserved_in_both_themes() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);
                assert_ne!(
                    pal.accent, pal.accent_bright,
                    "{theme:?}/{accent:?}: accent_bright doit se distinguer de accent au survol"
                );
                for bg in [pal.content_bg, pal.surface_hover] {
                    let p = contrast_ratio(pal.text_primary, bg);
                    let s = contrast_ratio(pal.text_secondary, bg);
                    let m = contrast_ratio(pal.text_muted, bg);
                    assert!(
                        p > s + 4.0 && s > m + 1.8,
                        "{theme:?}/{accent:?}: hiérarchie primaire ({p:.2}) > secondaire ({s:.2}) > atténuée ({m:.2}) insuffisante"
                    );
                }
            }
        }
    }

    #[test]
    fn rendered_buttons_and_labels_meet_contrast_on_hover_across_themes_and_accents() {
        use imagine_core::{BrowserState, MemoryPressure};
        use imagine_platform::MemorySnapshot;

        use crate::layout::{build_frame, RenderInput};
        use crate::{UiAction, UiState};

        let mut browser = BrowserState::new_with_defaults(0);
        browser.navigate_active("imagine://memory", 1);
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                browser.settings.accent = accent;
                for hovered in [
                    None,
                    Some(UiAction::HibernateAllBackground),
                    Some(UiAction::ToggleEcoMode),
                ] {
                    let ui = UiState {
                        hovered_action: hovered.clone(),
                        ..UiState::default()
                    };
                    let frame = build_frame(&RenderInput {
                        browser: &browser,
                        ui: &ui,
                        theme,
                        chrome_translucent_effective: false,
                        platform: PlatformChrome::MacOs,
                        memory: MemorySnapshot {
                            app_bytes: 0,
                            web_subprocesses_bytes: 0,
                            total_bytes: 0,
                            subprocess_count: 0,
                            pressure: MemoryPressure::Normal,
                            metric_name: "test",
                        },
                        reader_doc: None,
                        pane_reader_docs: &[],
                        pane_reader_scrolls: &[],
                        width: 1024.0,
                        height: 768.0,
                        resize_inset: 0.0,
                        inline_overlay: false,
                        overlay_opaque: false,
                        floating_separate_layer: false,
                        native_glass_active: false,
                        data: Default::default(),
                    });

                    for (action, label) in [
                        (UiAction::HibernateAllBackground, "Libérer la RAM"),
                        (UiAction::ToggleEcoMode, "Mode Éco désactivé"),
                    ] {
                        let hit = frame
                            .hit_boxes
                            .iter()
                            .find(|h| h.action == action)
                            .expect("zone de clic du bouton attendue");
                        let bg = frame
                            .main_list
                            .quads
                            .iter()
                            .rfind(|q| {
                                (q.x - hit.rect.x).abs() < 0.5
                                    && (q.y - hit.rect.y).abs() < 0.5
                                    && (q.width - hit.rect.width).abs() < 0.5
                            })
                            .expect("fond du bouton attendu")
                            .fill;
                        let fg = frame
                            .main_list
                            .texts
                            .iter()
                            .find(|t| t.text == label)
                            .expect("libellé du bouton attendu")
                            .color;
                        let ratio = contrast_ratio(fg, bg);
                        assert!(
                            ratio >= 4.5,
                            "{theme:?}/{accent:?} ({hovered:?}): bouton '{label}' = {ratio:.2}:1 (< 4.5:1)"
                        );
                    }

                    let metric_fg = frame
                        .main_list
                        .texts
                        .iter()
                        .find(|t| t.text == "Mesure : test")
                        .expect("libellé de mesure attendu")
                        .color;
                    let pal = ThemePalette::for_theme_and_accent(theme, accent);
                    let metric_ratio = contrast_ratio(metric_fg, pal.content_bg);
                    assert!(
                        metric_ratio >= 4.5,
                        "{theme:?}/{accent:?}: libellé atténué = {metric_ratio:.2}:1 (< 4.5:1)"
                    );
                }
            }
        }
    }
}
