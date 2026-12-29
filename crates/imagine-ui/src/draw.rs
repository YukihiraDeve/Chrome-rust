//! Primitives de dessin partagées : `Painter` accumule quads, textes et zones de clic.

use imagine_engine::Rect;
use imagine_gpu::{
    Color, DrawList, FontWeight, ImageId, ImageQuad, Quad, QuadIcon, TextAlign, TextSpan,
};

use crate::state::{HitBox, UiAction};
use crate::theme::ThemePalette;

/// Opacité commune des icônes et libellés désactivés.
pub(crate) const DISABLED_ALPHA: f32 = 0.45;

pub fn r(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width: width.max(0.0),
        height: height.max(0.0),
    }
}

pub fn contains(rect: &Rect, x: f32, y: f32) -> bool {
    x >= rect.x && x < rect.x + rect.width && y >= rect.y && y < rect.y + rect.height
}

/// Accorde un nom avec son nombre : `0 favori`, `1 favori`, `3 favoris`.
pub fn counted(n: usize, singular: &str, plural: &str) -> String {
    format!("{n} {}", if n > 1 { plural } else { singular })
}

/// Tronque à `max_chars` caractères (avec « … »).
pub fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('…');
    out
}

/// Hôte court d'une URL (`https://www.youtube.com/watch?v=1` → `youtube.com`).
pub fn short_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

/// Estimation de la largeur d'un texte (pas de mesure de police disponible ici).
pub fn approx_text_width(s: &str, size: f32) -> f32 {
    s.chars().count() as f32 * size * 0.56
}

/// Largeur prudente d'un texte, caractère par caractère : à utiliser quand le texte ne doit
/// jamais être coupé (raccourci clavier, message d'une confirmation).
pub(crate) fn safe_text_width(s: &str, size: f32) -> f32 {
    s.chars().map(char_em).sum::<f32>() * size
}

/// Largeur d'un caractère en cadratins, majorée pour les polices d'interface courantes.
pub(crate) fn char_em(c: char) -> f32 {
    match c {
        ' ' | 'i' | 'j' | 'l' | 't' | 'f' | 'r' | 'I' | '.' | ',' | ':' | ';' | '!' | '\''
        | '’' | '|' | '(' | ')' | '[' | ']' | '-' | '/' | '·' => 0.38,
        'm' | 'w' | 'M' | 'W' | '%' | '@' | '…' | '—' | 'œ' | 'Œ' | 'æ' | 'Æ' => 0.95,
        _ if c.is_ascii_digit() || c.is_ascii_punctuation() || matches!(c, '«' | '»') => 0.64,
        _ if c > '\u{24F}' => 1.05,
        _ if c.is_uppercase() => 0.76,
        _ => 0.58,
    }
}

pub struct Painter {
    pub list: DrawList,
    pub hits: Vec<HitBox>,
    pub pal: ThemePalette,
    hovered: Option<UiAction>,
}

impl Painter {
    pub fn new(clear: Color, pal: ThemePalette, hovered: Option<UiAction>) -> Self {
        Self {
            list: DrawList::new(clear),
            hits: Vec::new(),
            pal,
            hovered,
        }
    }

    pub fn is_hovered(&self, action: &UiAction) -> bool {
        self.hovered.as_ref() == Some(action)
    }

    /// Calque transparent (même palette, même survol) à fusionner avec `append_as_overlay`.
    pub fn layer(&self) -> Self {
        Self::new(Color::TRANSPARENT, self.pal, self.hovered.clone())
    }

    pub fn quad(&mut self, rc: Rect, fill: Color, radius: f32) {
        self.list
            .push_quad(Quad::rounded(rc.x, rc.y, rc.width, rc.height, fill, radius));
    }

    pub fn bordered(&mut self, rc: Rect, fill: Color, radius: f32, border: Color) {
        self.list.push_quad(
            Quad::rounded(rc.x, rc.y, rc.width, rc.height, fill, radius).with_border(border, 1.0),
        );
    }

    pub fn push_quad(&mut self, q: Quad) {
        self.list.push_quad(q);
    }

    pub fn hit(&mut self, rect: Rect, action: UiAction) {
        self.hits.push(HitBox { rect, action });
    }

    /// Texte vertical-centré dans `rc`.
    pub fn text_ex(
        &mut self,
        rc: Rect,
        s: &str,
        size: f32,
        color: Color,
        weight: FontWeight,
        align: TextAlign,
    ) {
        if s.is_empty() {
            return;
        }
        let span = TextSpan::new(rc.x, rc.y, rc.width, rc.height, s, size, color)
            .with_weight(weight)
            .with_align(align);
        let y = (rc.y + (rc.height - span.line_height) * 0.5).round();
        self.list.push_text(TextSpan {
            y,
            max_height: span.line_height,
            ..span
        });
    }

    pub fn label(&mut self, rc: Rect, s: &str, size: f32, color: Color) {
        self.text_ex(rc, s, size, color, FontWeight::Regular, TextAlign::Left);
    }

    pub fn centered(&mut self, rc: Rect, s: &str, size: f32, color: Color, weight: FontWeight) {
        self.text_ex(rc, s, size, color, weight, TextAlign::Center);
    }

    /// Bouton icône/texte : fond de survol, zone de clic, glyphe centré.
    pub fn icon_button(&mut self, rc: Rect, glyph: &str, color: Color, action: UiAction) {
        self.icon_button_alpha(rc, glyph, color, 1.0, action);
    }

    /// [`Self::icon_button`] dont l'opacité suit un chrome qui apparaît ou s'efface.
    pub fn icon_button_alpha(
        &mut self,
        rc: Rect,
        glyph: &str,
        color: Color,
        alpha: f32,
        action: UiAction,
    ) {
        let hovered = self.is_hovered(&action);
        if hovered {
            let fill = self.pal.surface_hover;
            self.quad(rc, fill.with_alpha(fill.a * alpha), 7.0);
        }
        let fg = if hovered && color == self.pal.text_muted {
            self.pal.text_secondary
        } else {
            color
        };
        self.centered(
            rc,
            glyph,
            15.0,
            fg.with_alpha(fg.a * alpha),
            FontWeight::Regular,
        );
        self.hit(rc, action);
    }

    /// Icône vectorielle SDF centrée dans `rc` (carré de côté `size`).
    pub fn vector_icon(&mut self, rc: Rect, icon: QuadIcon, size: f32, stroke: f32, color: Color) {
        let x = rc.x + (rc.width - size) * 0.5;
        let y = rc.y + (rc.height - size) * 0.5;
        self.list
            .push_quad(Quad::icon(x, y, size, size, color, stroke, icon));
    }

    pub fn separator_h(&mut self, x: f32, y: f32, w: f32) {
        let c = self.pal.border;
        self.quad(r(x, y, w, 1.0), c, 0.0);
    }

    /// Dessine une image dans un slot, avec des coordonnées logiques.
    pub fn image(&mut self, rc: Rect, id: ImageId) {
        self.image_alpha(rc, id, 1.0);
    }

    /// Dessine une image dans un slot avec une opacité bornée à `[0.0, 1.0]`.
    pub fn image_alpha(&mut self, rc: Rect, id: ImageId, opacity: f32) {
        self.list.images.push(ImageQuad {
            id,
            x: rc.x,
            y: rc.y,
            w: rc.width,
            h: rc.height,
            opacity: opacity.clamp(0.0, 1.0),
        });
    }

    /// Monogramme dans un cercle.
    pub fn monogram(&mut self, rc: Rect, s: &str, size: f32) {
        self.monogram_alpha(rc, s, size, 1.0);
    }

    /// Monogramme dans un cercle avec une opacité bornée à `[0.0, 1.0]`.
    pub fn monogram_alpha(&mut self, rc: Rect, label: &str, size: f32, alpha: f32) {
        let a = alpha.clamp(0.0, 1.0);
        let bg = self
            .pal
            .surface_hover
            .with_alpha(self.pal.surface_hover.a * a);
        let fg = self
            .pal
            .text_secondary
            .with_alpha(self.pal.text_secondary.a * a);
        self.quad(rc, bg, rc.width / 2.0);
        self.centered(rc, label, size, fg, FontWeight::SemiBold);
    }

    /// Petite loupe dessinée en quads.
    pub fn magnifier(&mut self, x: f32, y: f32, color: Color) {
        self.push_quad(
            Quad::rounded(x, y, 12.0, 12.0, Color::TRANSPARENT, 6.0).with_border(color, 1.8),
        );
        // Manche : quatre points qui se touchent, dans le prolongement de l'anneau.
        for step in 0..4 {
            let at = 9.4 + step as f32 * 1.2;
            self.quad(r(x + at, y + at, 2.0, 2.0), color, 1.0);
        }
    }

    pub fn badge(&mut self, rc: Rect, s: &str, size: f32) {
        let (bg, bd, fg) = (self.pal.badge_bg, self.pal.border, self.pal.text_secondary);
        self.bordered(rc, bg, 6.0, bd);
        self.centered(rc, s, size, fg, FontWeight::Medium);
    }

    /// Badge pilule (rayon = demi-hauteur).
    pub fn pill_badge(&mut self, rc: Rect, s: &str, size: f32) {
        let (bg, bd, fg) = (self.pal.badge_bg, self.pal.border, self.pal.text_secondary);
        self.bordered(rc, bg, rc.height / 2.0, bd);
        self.centered(rc, s, size, fg, FontWeight::Medium);
    }

    /// Ajoute `other` (coordonnées déjà dans le même repère) au-dessus.
    pub fn append(&mut self, other: Painter) {
        self.list.quads.extend(other.list.quads);
        self.list.images.extend(other.list.images);
        self.list.texts.extend(other.list.texts);
        self.hits.extend(other.hits);
    }

    /// Ajoute `other` dans la couche overlay (dessinée au-dessus de tous les textes).
    pub fn append_as_overlay(&mut self, other: Painter) {
        self.list.overlay_quads.extend(other.list.quads);
        self.list.overlay_images.extend(other.list.images);
        self.list.overlay_texts.extend(other.list.texts);
        self.hits.extend(other.hits);
    }

    /// Décale quads, images, textes et zones de clic.
    pub fn translate(&mut self, dx: f32, dy: f32) {
        for q in &mut self.list.quads {
            q.x += dx;
            q.y += dy;
        }
        for t in &mut self.list.texts {
            t.x += dx;
            t.y += dy;
        }
        for image in self
            .list
            .images
            .iter_mut()
            .chain(&mut self.list.overlay_images)
        {
            image.x += dx;
            image.y += dy;
        }
        for h in &mut self.hits {
            h.rect.x += dx;
            h.rect.y += dy;
        }
    }
}

#[cfg(test)]
mod tests {
    use imagine_core::{AccentColor, ResolvedTheme};

    use super::*;

    fn srgb_contrast(a: Color, b: Color) -> f64 {
        let lum = |c: Color| {
            let [r, g, bl, _] = c.to_linear_rgba();
            0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(bl)
        };
        let (la, lb) = (lum(a), lum(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn painter_badges_and_monograms_meet_4_5_contrast() {
        let slot = r(0.0, 0.0, 64.0, 22.0);
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);

                let mut p = Painter::new(pal.content_bg, pal, None);
                p.badge(slot, "Sensible", 10.5);
                assert!(p.hits.is_empty());
                let ratio = srgb_contrast(p.list.texts[0].color, p.list.quads[0].fill);
                assert!(
                    ratio >= 4.5,
                    "{theme:?}/{accent:?}: badge contraste = {ratio:.2}:1"
                );

                let mut p = Painter::new(pal.content_bg, pal, None);
                p.pill_badge(slot, "Chiffrés", 11.0);
                assert!(p.hits.is_empty());
                let ratio = srgb_contrast(p.list.texts[0].color, p.list.quads[0].fill);
                assert!(
                    ratio >= 4.5,
                    "{theme:?}/{accent:?}: pill_badge contraste = {ratio:.2}:1"
                );

                let mut p = Painter::new(pal.content_bg, pal, None);
                p.monogram(r(0.0, 0.0, 28.0, 28.0), "Im", 12.0);
                assert!(p.hits.is_empty());
                let ratio = srgb_contrast(p.list.texts[0].color, p.list.quads[0].fill);
                assert!(
                    ratio >= 4.5,
                    "{theme:?}/{accent:?}: monogram contraste = {ratio:.2}:1"
                );
            }
        }
    }

    #[test]
    fn painter_icon_button_contrast_and_hit_box_stay_consistent_on_hover() {
        let slot = r(10.0, 12.0, 28.0, 28.0);
        let action = UiAction::ToggleBookmark;
        for theme in [ResolvedTheme::Light, ResolvedTheme::Dark] {
            for accent in AccentColor::ALL {
                let pal = ThemePalette::for_theme_and_accent(theme, accent);

                let mut rest = Painter::new(pal.toolbar_bg, pal, None);
                rest.icon_button(slot, "☆", pal.text_muted, action.clone());
                assert_eq!(rest.hits.len(), 1);
                assert_eq!((rest.hits[0].rect, &rest.hits[0].action), (slot, &action));
                assert!(rest.list.quads.is_empty());
                assert!(srgb_contrast(rest.list.texts[0].color, pal.toolbar_bg) >= 4.5);

                let mut hovered = Painter::new(pal.toolbar_bg, pal, Some(action.clone()));
                hovered.icon_button(slot, "☆", pal.text_muted, action.clone());
                assert_eq!(hovered.hits.len(), 1);
                assert_eq!(
                    (hovered.hits[0].rect, &hovered.hits[0].action),
                    (slot, &action)
                );
                assert_eq!(hovered.list.quads.len(), 1);
                let hover_bg = hovered.list.quads[0].fill;
                let hover_fg = hovered.list.texts[0].color;
                assert_eq!(hover_bg, pal.surface_hover);
                assert_eq!(hover_fg, pal.text_secondary);
                assert!(
                    srgb_contrast(hover_fg, hover_bg) >= 4.5,
                    "{theme:?}/{accent:?}: icon_button muted survolé < 4.5:1"
                );

                let mut active_hover = Painter::new(pal.toolbar_bg, pal, Some(action.clone()));
                active_hover.icon_button(slot, "★", pal.accent, action.clone());
                assert_eq!(active_hover.hits.len(), 1);
                assert_eq!(
                    (active_hover.hits[0].rect, &active_hover.hits[0].action),
                    (slot, &action)
                );
                assert_eq!(active_hover.list.texts[0].color, pal.accent);
                assert!(
                    srgb_contrast(active_hover.list.texts[0].color, pal.surface_hover) >= 3.0,
                    "{theme:?}/{accent:?}: icon_button actif (accent) survolé < 3.0:1"
                );
            }
        }
    }
}
