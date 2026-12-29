//! Composants d'interface partagés conformes aux tokens et au système Fluent 2 / HIG.

use imagine_engine::Rect;
use imagine_gpu::{Color, FontWeight, Quad, TextAlign};

use crate::draw::{r, safe_text_width, Painter, DISABLED_ALPHA};
use crate::state::{UiAction, UiState};
use crate::tokens::{ControlH, Elevation, Radius, RowH, Space, TypeScale};

pub const CHECKBOX_SIZE: f32 = 16.0;
pub const FOCUS_RING_WIDTH: f32 = 2.0;

/// État d'interaction d'un contrôle (normal, survolé, enfoncé, focalisé, désactivé).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControlState {
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub keyboard_focus_visible: bool,
    pub disabled: bool,
}

impl ControlState {
    pub const fn normal() -> Self {
        Self {
            hovered: false,
            pressed: false,
            focused: false,
            keyboard_focus_visible: false,
            disabled: false,
        }
    }

    pub const fn hovered() -> Self {
        Self {
            hovered: true,
            ..Self::normal()
        }
    }

    pub const fn pressed() -> Self {
        Self {
            pressed: true,
            ..Self::normal()
        }
    }

    pub const fn focused(keyboard_focus_visible: bool) -> Self {
        Self {
            focused: true,
            keyboard_focus_visible,
            ..Self::normal()
        }
    }

    pub const fn disabled() -> Self {
        Self {
            disabled: true,
            ..Self::normal()
        }
    }

    pub fn from_ui(ui: &UiState, action: &UiAction, focused: bool, disabled: bool) -> Self {
        if disabled {
            return Self::disabled();
        }
        Self {
            hovered: ui.hovered_action.as_ref() == Some(action),
            pressed: ui.pressed_action.as_ref() == Some(action),
            focused,
            keyboard_focus_visible: ui.keyboard_focus_visible,
            disabled: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonSize {
    Compact,
    Standard,
    Primary,
}

impl ButtonSize {
    pub const fn height(self) -> f32 {
        match self {
            Self::Compact => ControlH::COMPACT,
            Self::Standard => ControlH::STANDARD,
            Self::Primary => ControlH::PRIMARY,
        }
    }

    pub const fn radius(self) -> f32 {
        match self {
            Self::Compact | Self::Standard => Radius::SM,
            Self::Primary => Radius::MD,
        }
    }

    const fn font_size(self) -> f32 {
        match self {
            Self::Compact => TypeScale::CHROME.size,
            Self::Standard | Self::Primary => TypeScale::BODY.size,
        }
    }

    const fn pad_x(self) -> f32 {
        match self {
            Self::Compact => Space::SM,
            Self::Standard | Self::Primary => Space::MD,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Info,
    Success,
    Warning,
    Danger,
}

/// Anneau de focus extérieur de 2 px en `text_primary`, affiché uniquement sur navigation clavier.
pub fn focus_ring(p: &mut Painter, rc: Rect, radius: f32, keyboard_focus_visible: bool) {
    if !keyboard_focus_visible {
        return;
    }
    let w = FOCUS_RING_WIDTH;
    p.push_quad(
        Quad::rounded(
            rc.x - w,
            rc.y - w,
            rc.width + 2.0 * w,
            rc.height + 2.0 * w,
            Color::TRANSPARENT,
            radius + w,
        )
        .with_border(p.pal.text_primary, w),
    );
}

/// Bouton partagé (`Primary` / `Secondary` / `Ghost` / `Danger`, tailles `Compact` / `Standard` / `Primary`).
pub fn button(
    p: &mut Painter,
    rc: Rect,
    label: &str,
    variant: ButtonVariant,
    size: ButtonSize,
    state: ControlState,
    action: Option<UiAction>,
) -> Rect {
    let pal = p.pal;
    let rect = r(rc.x, rc.y, rc.width, size.height());
    let radius = size.radius();

    let (fill, border, fg) = match variant {
        ButtonVariant::Primary => {
            let bg = if state.disabled {
                pal.accent.with_alpha(pal.accent.a * DISABLED_ALPHA)
            } else if state.pressed {
                pressed_on_solid(pal.accent, pal.accent_bright, pal.on_accent)
            } else if state.hovered {
                pal.accent_bright
            } else {
                pal.accent
            };
            (bg, None, dim_if(pal.on_accent, state.disabled))
        }
        ButtonVariant::Danger => {
            let bg = if state.disabled {
                pal.danger_bg.with_alpha(pal.danger_bg.a * DISABLED_ALPHA)
            } else if state.pressed {
                pressed_on_solid(pal.danger_bg, pal.danger_bg_hover, pal.on_danger)
            } else if state.hovered {
                pal.danger_bg_hover
            } else {
                pal.danger_bg
            };
            (bg, None, dim_if(pal.on_danger, state.disabled))
        }
        ButtonVariant::Secondary => {
            let bg = if state.disabled {
                pal.surface_alt
                    .with_alpha(pal.surface_alt.a * DISABLED_ALPHA)
            } else if state.pressed {
                composite(pal.state_pressed, pal.surface_alt)
            } else if state.hovered {
                composite(pal.state_hover, pal.surface_alt)
            } else {
                pal.surface_alt
            };
            (
                bg,
                Some(dim_if(pal.border_control, state.disabled)),
                dim_if(pal.text_primary, state.disabled),
            )
        }
        ButtonVariant::Ghost => {
            let bg = if state.disabled {
                Color::TRANSPARENT
            } else if state.pressed {
                pal.state_pressed
            } else if state.hovered {
                pal.state_hover
            } else {
                Color::TRANSPARENT
            };
            (bg, None, dim_if(pal.text_primary, state.disabled))
        }
    };

    if let Some(bd) = border {
        p.bordered(rect, fill, radius, bd);
    } else if fill.a > 0.0 {
        p.quad(rect, fill, radius);
    }

    if state.focused && !state.disabled {
        focus_ring(p, rect, radius, state.keyboard_focus_visible);
    }

    let pad = size.pad_x().min(rect.width * 0.25);
    let inner = r(
        rect.x + pad,
        rect.y,
        (rect.width - 2.0 * pad).max(0.0),
        rect.height,
    );
    p.text_clipped(
        inner,
        label,
        size.font_size(),
        fg,
        FontWeight::SemiBold,
        TextAlign::Center,
    );

    if !state.disabled {
        if let Some(action) = action {
            p.hit(rect, action);
        }
    }
    rect
}

/// Champ texte : bordure `border_control` de 1 px passant à 2 px au focus sans changer de couleur.
pub fn text_field(
    p: &mut Painter,
    rc: Rect,
    value: &str,
    placeholder: &str,
    state: ControlState,
    action: Option<UiAction>,
) -> Rect {
    let pal = p.pal;
    let height = if rc.height > 0.0 {
        rc.height
    } else {
        ControlH::STANDARD
    };
    let rect = r(rc.x, rc.y, rc.width, height);
    let fill = if state.disabled {
        pal.surface_alt
            .with_alpha(pal.surface_alt.a * DISABLED_ALPHA)
    } else if state.pressed {
        composite(pal.state_pressed, pal.surface)
    } else if state.hovered {
        composite(pal.state_hover, pal.surface)
    } else {
        pal.surface
    };
    let border_color = dim_if(pal.border_control, state.disabled);
    let border_width = if state.focused && !state.disabled {
        2.0
    } else {
        1.0
    };
    p.push_quad(
        Quad::rounded(rect.x, rect.y, rect.width, rect.height, fill, Radius::SM)
            .with_border(border_color, border_width),
    );
    if state.focused && !state.disabled {
        focus_ring(p, rect, Radius::SM, state.keyboard_focus_visible);
    }

    let pad = Space::SM.min(rect.width * 0.25);
    let inner = r(
        rect.x + pad,
        rect.y,
        (rect.width - 2.0 * pad).max(0.0),
        rect.height,
    );
    let (shown, fg) = if value.is_empty() {
        let color = if !state.disabled && (state.hovered || state.pressed) {
            pal.text_secondary
        } else {
            dim_if(pal.text_muted, state.disabled)
        };
        (placeholder, color)
    } else {
        (value, dim_if(pal.text_primary, state.disabled))
    };
    p.label_clipped(inner, shown, TypeScale::BODY.size, fg);

    if !state.disabled {
        if let Some(action) = action {
            p.hit(rect, action);
        }
    }
    rect
}

/// Interrupteur 40×20 : piste vide bordée `border_control` à OFF, remplie `accent` à ON.
/// Pouce et couleurs interpolés linéairement selon `t` dans `0.0..=1.0`.
pub fn toggle_switch(
    p: &mut Painter,
    rc: Rect,
    t: f32,
    state: ControlState,
    action: Option<UiAction>,
) -> Rect {
    let pal = p.pal;
    let t = t.clamp(0.0, 1.0);
    let track = r(
        rc.x,
        rc.y + (rc.height - ControlH::SWITCH_H) * 0.5,
        ControlH::SWITCH_W,
        ControlH::SWITCH_H,
    );
    let radius = ControlH::SWITCH_H * 0.5;

    let off_fill = if !state.disabled && state.pressed {
        pal.state_pressed
    } else if !state.disabled && state.hovered {
        pal.state_hover
    } else {
        Color::TRANSPARENT
    };
    let on_fill = if state.disabled {
        pal.accent
    } else if state.pressed {
        pressed_on_solid(pal.accent, pal.accent_bright, pal.on_accent)
    } else if state.hovered {
        pal.accent_bright
    } else {
        pal.accent
    };
    let track_fill = dim_if(lerp_color(off_fill, on_fill, t), state.disabled);
    let border_alpha = (1.0 - t) * if state.disabled { DISABLED_ALPHA } else { 1.0 };
    let mut track_quad = Quad::rounded(
        track.x,
        track.y,
        track.width,
        track.height,
        track_fill,
        radius,
    );
    if border_alpha > 0.0 {
        let off_border = if !state.disabled && (state.hovered || state.pressed) {
            pal.text_secondary
        } else {
            pal.border_control
        };
        track_quad =
            track_quad.with_border(off_border.with_alpha(off_border.a * border_alpha), 1.0);
    }
    p.push_quad(track_quad);

    let off_knob = if !state.disabled && (state.hovered || state.pressed) {
        pal.text_primary
    } else {
        pal.text_secondary
    };
    let knob_color = dim_if(lerp_color(off_knob, pal.on_accent, t), state.disabled);
    let pad = 3.0;
    let knob = ControlH::SWITCH_H - 2.0 * pad;
    let travel = ControlH::SWITCH_W - 2.0 * pad - knob;
    let knob_x = track.x + pad + travel * t;
    p.quad(r(knob_x, track.y + pad, knob, knob), knob_color, knob * 0.5);

    if state.focused && !state.disabled {
        focus_ring(p, track, radius, state.keyboard_focus_visible);
    }
    if !state.disabled {
        if let Some(action) = action {
            p.hit(track, action);
        }
    }
    track
}

/// Case à cocher 16×16 (rayon 4) : bordure `border_control` à OFF, remplissage `accent` à ON.
pub fn checkbox(
    p: &mut Painter,
    rc: Rect,
    checked: bool,
    state: ControlState,
    action: Option<UiAction>,
) -> Rect {
    let pal = p.pal;
    let box_rc = r(
        rc.x,
        rc.y + (rc.height - CHECKBOX_SIZE) * 0.5,
        CHECKBOX_SIZE,
        CHECKBOX_SIZE,
    );
    if checked {
        let fill = if state.disabled {
            pal.accent.with_alpha(pal.accent.a * DISABLED_ALPHA)
        } else if state.pressed {
            pressed_on_solid(pal.accent, pal.accent_bright, pal.on_accent)
        } else if state.hovered {
            pal.accent_bright
        } else {
            pal.accent
        };
        p.quad(box_rc, fill, Radius::SM);
        p.centered(
            box_rc,
            "✓",
            TypeScale::CAPTION.size,
            dim_if(pal.on_accent, state.disabled),
            FontWeight::Bold,
        );
    } else {
        let fill = if state.disabled {
            Color::TRANSPARENT
        } else if state.pressed {
            pal.state_pressed
        } else if state.hovered {
            pal.state_hover
        } else {
            Color::TRANSPARENT
        };
        let border = if !state.disabled && (state.hovered || state.pressed) {
            pal.text_secondary
        } else {
            dim_if(pal.border_control, state.disabled)
        };
        p.bordered(box_rc, fill, Radius::SM, border);
    }

    if state.focused && !state.disabled {
        focus_ring(p, box_rc, Radius::SM, state.keyboard_focus_visible);
    }
    if !state.disabled {
        if let Some(action) = action {
            p.hit(box_rc, action);
        }
    }
    box_rc
}

/// Badge sémantique (`Info`, `Success`, `Warning`, `Danger`).
pub fn badge(p: &mut Painter, rc: Rect, label: &str, tone: BadgeTone) {
    let pal = p.pal;
    let (bg, border, fg) = match tone {
        BadgeTone::Info => (
            pal.accent_soft,
            pal.accent.with_alpha(0.35),
            pal.text_primary,
        ),
        BadgeTone::Success => (pal.success_soft, pal.success.with_alpha(0.35), pal.success),
        BadgeTone::Warning => (pal.badge_bg, pal.warning.with_alpha(0.55), pal.warning),
        BadgeTone::Danger => (pal.badge_bg, pal.danger.with_alpha(0.55), pal.danger),
    };
    p.bordered(rc, bg, Radius::FULL, border);
    let inner = r(
        rc.x + Space::XS,
        rc.y,
        (rc.width - 2.0 * Space::XS).max(0.0),
        rc.height,
    );
    p.text_clipped(
        inner,
        label,
        TypeScale::CAPTION.size,
        fg,
        FontWeight::Medium,
        TextAlign::Center,
    );
}

/// Conteneur carte avec bordure et ombre basse optionnelle ; renvoie la zone intérieure utile.
pub fn card(p: &mut Painter, rc: Rect, elevated: bool) -> Rect {
    let pal = p.pal;
    let fill = if elevated {
        pal.overlay_bg
    } else {
        pal.surface
    };
    let mut quad = Quad::rounded(rc.x, rc.y, rc.width, rc.height, fill, Radius::LG)
        .with_border(pal.border, 1.0);
    if elevated {
        quad = quad.with_shadow(pal.shadow, Elevation::LOW.blur, Elevation::LOW.offset_y);
    }
    p.push_quad(quad);
    let pad = Space::LG.min(rc.width * 0.25);
    r(
        rc.x + pad,
        rc.y + pad,
        (rc.width - 2.0 * pad).max(0.0),
        (rc.height - 2.0 * pad).max(0.0),
    )
}

/// Ligne de liste interactive à un ou deux niveaux de texte.
pub fn list_row(
    p: &mut Painter,
    rc: Rect,
    title: &str,
    subtitle: Option<&str>,
    state: ControlState,
    action: Option<UiAction>,
) -> Rect {
    let pal = p.pal;
    let height = if rc.height > 0.0 {
        rc.height
    } else if subtitle.is_some() {
        RowH::TALL
    } else {
        RowH::STANDARD
    };
    let rect = r(rc.x, rc.y, rc.width, height);
    let fill = if state.disabled {
        Color::TRANSPARENT
    } else if state.pressed {
        pal.state_pressed
    } else if state.hovered {
        pal.state_hover
    } else {
        Color::TRANSPARENT
    };
    if fill.a > 0.0 {
        p.quad(rect, fill, Radius::MD);
    }
    if state.focused && !state.disabled {
        focus_ring(p, rect, Radius::MD, state.keyboard_focus_visible);
    }

    let pad = Space::MD.min(rect.width * 0.25);
    let inner_w = (rect.width - 2.0 * pad).max(0.0);
    let title_fg = dim_if(pal.text_primary, state.disabled);
    if let Some(sub) = subtitle {
        let block_h = TypeScale::BODY.line_height + TypeScale::CAPTION.line_height;
        let top = rect.y + (rect.height - block_h) * 0.5;
        let title_rc = r(rect.x + pad, top, inner_w, TypeScale::BODY.line_height);
        let sub_rc = r(
            rect.x + pad,
            top + TypeScale::BODY.line_height,
            inner_w,
            TypeScale::CAPTION.line_height,
        );
        p.text_clipped(
            title_rc,
            title,
            TypeScale::BODY.size,
            title_fg,
            FontWeight::Medium,
            TextAlign::Left,
        );
        p.label_clipped(
            sub_rc,
            sub,
            TypeScale::CAPTION.size,
            dim_if(pal.text_secondary, state.disabled),
        );
    } else {
        let title_rc = r(rect.x + pad, rect.y, inner_w, rect.height);
        p.text_clipped(
            title_rc,
            title,
            TypeScale::BODY.size,
            title_fg,
            FontWeight::Medium,
            TextAlign::Left,
        );
    }

    if !state.disabled {
        if let Some(action) = action {
            p.hit(rect, action);
        }
    }
    rect
}

/// Calcule le rectangle d'une infobulle ancrée sur `anchor`, bornée dans `viewport`.
pub fn tooltip_rect(anchor: Rect, viewport: Rect, text: &str) -> Rect {
    let width = (safe_text_width(text, TypeScale::CAPTION.size) + 2.0 * Space::SM)
        .min(viewport.width.max(0.0));
    let height = ControlH::COMPACT;
    let max_x = (viewport.x + viewport.width - width).max(viewport.x);
    let x = (anchor.x + (anchor.width - width) * 0.5).clamp(viewport.x, max_x);
    let below_y = anchor.y + anchor.height + Space::XS;
    let y = if below_y + height <= viewport.y + viewport.height {
        below_y
    } else {
        (anchor.y - Space::XS - height).max(viewport.y)
    };
    r(x, y, width, height)
}

/// Infobulle flottante : fond `overlay_bg`, bordure `border_strong` et ombre `Elevation::LOW`.
pub fn tooltip(p: &mut Painter, rc: Rect, text: &str) -> Rect {
    let pal = p.pal;
    p.push_quad(
        Quad::rounded(rc.x, rc.y, rc.width, rc.height, pal.overlay_bg, Radius::SM)
            .with_border(pal.border_strong, 1.0)
            .with_shadow(pal.shadow, Elevation::LOW.blur, Elevation::LOW.offset_y),
    );
    let inner = r(
        rc.x + Space::SM,
        rc.y,
        (rc.width - 2.0 * Space::SM).max(0.0),
        rc.height,
    );
    p.text_clipped(
        inner,
        text,
        TypeScale::CAPTION.size,
        pal.text_primary,
        FontWeight::Regular,
        TextAlign::Center,
    );
    rc
}

fn dim_if(color: Color, disabled: bool) -> Color {
    if disabled {
        color.with_alpha(color.a * DISABLED_ALPHA)
    } else {
        color
    }
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    if t == 0.0 {
        return a;
    }
    if t == 1.0 {
        return b;
    }
    let mix = |x: f32, y: f32| x + (y - x) * t;
    Color::rgba(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b), mix(a.a, b.a))
}

fn composite(over: Color, bg: Color) -> Color {
    let mix = |o: f32, b: f32| o * over.a + b * (1.0 - over.a);
    Color::rgba(mix(over.r, bg.r), mix(over.g, bg.g), mix(over.b, bg.b), 1.0)
}

/// Couleur d'appui sur fond plein (accent ou danger) : s'éloigne de la couleur du libellé
/// pour conserver un contraste >= 4,5:1 et rester distincte du repos comme du survol.
fn pressed_on_solid(rest: Color, hover: Color, label: Color) -> Color {
    let [r, g, b, _] = label.to_linear_rgba();
    let label_lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let light_label = label_lum > 0.5;
    let lum = |c: Color| {
        let [cr, cg, cb, _] = c.to_linear_rgba();
        0.2126 * cr + 0.7152 * cg + 0.0722 * cb
    };
    let anchor = if light_label {
        if lum(hover) < lum(rest) {
            hover
        } else {
            rest
        }
    } else if lum(hover) > lum(rest) {
        hover
    } else {
        rest
    };
    let away = if light_label {
        Color::rgba(0.0, 0.0, 0.0, 1.0)
    } else {
        Color::rgba(1.0, 1.0, 1.0, 1.0)
    };
    lerp_color(anchor, away, 0.18)
}

#[cfg(test)]
mod tests {
    use imagine_core::{AccentColor, ResolvedTheme};

    use super::*;
    use crate::state::PlatformChrome;
    use crate::ThemePalette;

    fn contrast_ratio(a: Color, b: Color) -> f64 {
        let lum = |c: Color| {
            let [r, g, bl, _] = c.to_linear_rgba();
            0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(bl)
        };
        let (la, lb) = (lum(a), lum(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn buttons_cover_five_states_exact_sizes_and_contrast_across_variants() {
        let variants = [
            ButtonVariant::Primary,
            ButtonVariant::Secondary,
            ButtonVariant::Ghost,
            ButtonVariant::Danger,
        ];
        let sizes = [
            (ButtonSize::Compact, 28.0),
            (ButtonSize::Standard, 32.0),
            (ButtonSize::Primary, 40.0),
        ];

        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                for platform in [PlatformChrome::MacOs, PlatformChrome::Windows] {
                    let pal = ThemePalette::for_theme_accent_platform(theme, accent, platform);
                    for variant in variants {
                        for (size, expected_h) in sizes {
                            let render_state = |state: ControlState| {
                                let mut p = Painter::new(pal.content_bg, pal, None);
                                let rect = button(
                                    &mut p,
                                    r(10.0, 20.0, 120.0, 99.0),
                                    "Valider",
                                    variant,
                                    size,
                                    state,
                                    Some(UiAction::NewTab),
                                );
                                assert_eq!(rect.height, expected_h);
                                p
                            };

                            let normal = render_state(ControlState::normal());
                            let hover = render_state(ControlState::hovered());
                            let pressed = render_state(ControlState::pressed());
                            let focused = render_state(ControlState::focused(true));
                            let disabled = render_state(ControlState::disabled());

                            assert_eq!(normal.hits.len(), 1);
                            assert_eq!(normal.hits[0].rect.height, expected_h);
                            assert!(disabled.hits.is_empty());

                            let fill_of = |p: &Painter| {
                                p.list.quads.first().map_or(pal.content_bg, |q| {
                                    if q.fill.a < 1.0 {
                                        composite(q.fill, pal.content_bg)
                                    } else {
                                        q.fill
                                    }
                                })
                            };

                            let nf = fill_of(&normal);
                            let hf = fill_of(&hover);
                            let pf = fill_of(&pressed);
                            assert_ne!(nf, hf, "{theme:?}/{accent:?}/{variant:?}: normal == hover");
                            assert_ne!(
                                hf, pf,
                                "{theme:?}/{accent:?}/{variant:?}: hover == pressed"
                            );
                            assert_ne!(
                                nf, pf,
                                "{theme:?}/{accent:?}/{variant:?}: normal == pressed"
                            );

                            for (name, painter) in [
                                ("normal", &normal),
                                ("hover", &hover),
                                ("pressed", &pressed),
                            ] {
                                let ratio =
                                    contrast_ratio(painter.list.texts[0].color, fill_of(painter));
                                assert!(
                                    ratio >= 4.5,
                                    "{theme:?}/{accent:?}/{variant:?}/{name}: contraste = {ratio:.2}:1"
                                );
                            }

                            assert_eq!(focused.list.quads.len(), normal.list.quads.len() + 1);
                            let ring = focused.list.quads.last().unwrap();
                            assert_eq!(ring.border_width, 2.0);
                            assert_eq!(ring.border_color, pal.text_primary);
                            assert_eq!(ring.x, 8.0);
                            assert_eq!(ring.width, 124.0);

                            assert!(disabled.list.texts[0].color.a < normal.list.texts[0].color.a);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn text_field_thickens_border_without_changing_color_and_clips_text() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            let pal = ThemePalette::for_theme(theme);
            let slot = r(16.0, 24.0, 220.0, ControlH::STANDARD);

            let render = |state| {
                let mut p = Painter::new(pal.content_bg, pal, None);
                text_field(
                    &mut p,
                    slot,
                    "https://exemple.fr",
                    "Adresse",
                    state,
                    Some(UiAction::OpenOmnibox),
                );
                p
            };

            let normal = render(ControlState::normal());
            let hover = render(ControlState::hovered());
            let pressed = render(ControlState::pressed());
            let focused_mouse = render(ControlState::focused(false));
            let focused_kb = render(ControlState::focused(true));
            let disabled = render(ControlState::disabled());

            assert_eq!(normal.list.quads[0].border_width, 1.0);
            assert_eq!(normal.list.quads[0].border_color, pal.border_control);
            assert_eq!(focused_mouse.list.quads.len(), 1);
            assert_eq!(focused_mouse.list.quads[0].border_width, 2.0);
            assert_eq!(focused_mouse.list.quads[0].border_color, pal.border_control);
            assert_eq!(focused_kb.list.quads.len(), 2);
            assert_eq!(focused_kb.list.quads[1].border_width, 2.0);
            assert_eq!(focused_kb.list.quads[1].border_color, pal.text_primary);
            assert_ne!(normal.list.quads[0].fill, hover.list.quads[0].fill);
            assert_ne!(hover.list.quads[0].fill, pressed.list.quads[0].fill);
            assert!(disabled.hits.is_empty());
            assert!(normal.list.texts[0].clip_rect.is_some());
        }
    }

    #[test]
    fn toggle_switch_exact_size_interpolation_and_off_thumb_contrast() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);
                let slot = r(20.0, 30.0, 100.0, 40.0);

                let render = |t, state| {
                    let mut p = Painter::new(pal.surface, pal, None);
                    let rect = toggle_switch(&mut p, slot, t, state, Some(UiAction::ToggleAdblock));
                    (rect, p)
                };

                let (off_rc, off) = render(0.0, ControlState::normal());
                let (mid_rc, mid) = render(0.5, ControlState::normal());
                let (on_rc, on) = render(1.0, ControlState::normal());
                let (_, hover) = render(0.0, ControlState::hovered());
                let (_, pressed) = render(1.0, ControlState::pressed());
                let (_, focused) = render(0.0, ControlState::focused(true));
                let (_, disabled) = render(1.0, ControlState::disabled());

                for rect in [off_rc, mid_rc, on_rc] {
                    assert_eq!((rect.width, rect.height), (40.0, 20.0));
                }

                // OFF : piste vide, bordure border_control, contraste du pouce sur tous les fonds.
                let off_track = off.list.quads[0];
                let off_thumb = off.list.quads[1];
                assert_eq!(off_track.fill.a, 0.0);
                assert_eq!(off_track.border_width, 1.0);
                assert_eq!(off_track.border_color, pal.border_control);
                for bg in [pal.content_bg, pal.surface, pal.surface_alt, pal.overlay_bg] {
                    let ratio = contrast_ratio(off_thumb.fill, bg);
                    assert!(
                        ratio >= 4.5,
                        "{theme:?}/{accent:?}: pouce OFF = {ratio:.2}:1"
                    );
                }

                // ON : piste remplie accent, contraste du pouce.
                let on_track = on.list.quads[0];
                let on_thumb = on.list.quads[1];
                assert_eq!(on_track.fill, pal.accent);
                assert_eq!(on_thumb.fill, pal.on_accent);
                assert!(contrast_ratio(on_thumb.fill, on_track.fill) >= 4.5);

                // Interpolation à mi-course.
                let mid_thumb = mid.list.quads[1];
                assert!(mid_thumb.x > off_thumb.x && mid_thumb.x < on_thumb.x);
                assert!((mid_thumb.x - (off_thumb.x + on_thumb.x) * 0.5).abs() < 1e-4);

                assert_ne!(hover.list.quads[0].fill, off_track.fill);
                assert_ne!(pressed.list.quads[0].fill, on_track.fill);
                assert_eq!(focused.list.quads.len(), 3);
                assert!(disabled.hits.is_empty());
            }
        }
    }

    #[test]
    fn checkbox_dimensions_radius_states_and_focus_ring() {
        let pal = ThemePalette::for_theme(ResolvedTheme::Light);
        let slot = r(8.0, 12.0, 32.0, 32.0);

        let mut unchecked = Painter::new(pal.content_bg, pal, None);
        let rc = checkbox(
            &mut unchecked,
            slot,
            false,
            ControlState::normal(),
            Some(UiAction::ToggleHomeButton),
        );
        assert_eq!((rc.width, rc.height), (16.0, 16.0));
        assert_eq!(unchecked.list.quads[0].corner_radius, 4.0);
        assert_eq!(unchecked.list.quads[0].border_color, pal.border_control);
        assert!(unchecked.list.texts.is_empty());

        let mut checked = Painter::new(pal.content_bg, pal, None);
        checkbox(
            &mut checked,
            slot,
            true,
            ControlState::focused(true),
            Some(UiAction::ToggleHomeButton),
        );
        assert_eq!(checked.list.quads[0].fill, pal.accent);
        assert_eq!(checked.list.texts[0].text, "✓");
        assert_eq!(checked.list.quads[1].border_width, 2.0);
        assert_eq!(checked.list.quads[1].border_color, pal.text_primary);

        let mut no_ring = Painter::new(pal.content_bg, pal, None);
        checkbox(
            &mut no_ring,
            slot,
            true,
            ControlState::focused(false),
            Some(UiAction::ToggleHomeButton),
        );
        assert_eq!(no_ring.list.quads.len(), 1);

        let mut disabled = Painter::new(pal.content_bg, pal, None);
        checkbox(
            &mut disabled,
            slot,
            true,
            ControlState::disabled(),
            Some(UiAction::ToggleHomeButton),
        );
        assert!(disabled.hits.is_empty());
    }

    #[test]
    fn badges_card_list_row_and_tooltip_meet_contrast_and_layout_rules() {
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);
                for tone in [
                    BadgeTone::Info,
                    BadgeTone::Success,
                    BadgeTone::Warning,
                    BadgeTone::Danger,
                ] {
                    let mut p = Painter::new(pal.content_bg, pal, None);
                    badge(&mut p, r(0.0, 0.0, 88.0, 22.0), "Statut", tone);
                    let ratio = contrast_ratio(p.list.texts[0].color, p.list.quads[0].fill);
                    assert!(
                        ratio >= 4.5,
                        "{theme:?}/{accent:?}/{tone:?}: badge = {ratio:.2}:1"
                    );
                }
            }
        }

        let pal = ThemePalette::for_theme(ResolvedTheme::Dark);
        let mut p = Painter::new(pal.content_bg, pal, None);
        let inner = card(&mut p, r(10.0, 10.0, 300.0, 160.0), true);
        assert_eq!(inner, r(26.0, 26.0, 268.0, 128.0));
        assert_eq!(p.list.quads[0].shadow_blur, Elevation::LOW.blur);

        let row_rc = list_row(
            &mut p,
            r(inner.x, inner.y, inner.width, 0.0),
            "Titre",
            Some("Sous-titre"),
            ControlState::hovered(),
            Some(UiAction::OpenSettingsSection(
                crate::SettingsSection::General,
            )),
        );
        assert_eq!(row_rc.height, RowH::TALL);
        assert_eq!(p.hits.len(), 1);

        let tip_rc = tooltip_rect(
            r(460.0, 5.0, 24.0, 24.0),
            r(0.0, 0.0, 500.0, 400.0),
            "Infobulle",
        );
        assert!(tip_rc.x + tip_rc.width <= 500.0);
        tooltip(&mut p, tip_rc, "Infobulle");
        assert_eq!(p.list.texts.last().unwrap().text, "Infobulle");

        let ui = UiState {
            hovered_action: Some(UiAction::Reload),
            pressed_action: Some(UiAction::Reload),
            keyboard_focus_visible: true,
            ..UiState::default()
        };
        assert_eq!(
            ControlState::from_ui(&ui, &UiAction::Reload, true, false),
            ControlState {
                hovered: true,
                pressed: true,
                focused: true,
                keyboard_focus_visible: true,
                disabled: false,
            }
        );
        assert_eq!(
            ControlState::from_ui(&ui, &UiAction::Reload, true, true),
            ControlState::disabled()
        );
    }
}
