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

pub(crate) fn intersect_clip(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let x = a[0].max(b[0]);
    let y = a[1].max(b[1]);
    let right = (a[0] + a[2]).min(b[0] + b[2]);
    let bottom = (a[1] + a[3]).min(b[1] + b[3]);
    [x, y, (right - x).max(0.0), (bottom - y).max(0.0)]
}

pub struct Painter {
    pub list: DrawList,
    pub hits: Vec<HitBox>,
    pub pal: ThemePalette,
    hovered: Option<UiAction>,
    pub(crate) pressed: Option<UiAction>,
    clip_rect: Option<[f32; 4]>,
    pub(crate) modal_hit_start: Option<usize>,
}

impl Painter {
    pub fn new(clear: Color, pal: ThemePalette, hovered: Option<UiAction>) -> Self {
        Self {
            list: DrawList::new(clear),
            hits: Vec::new(),
            pal,
            hovered,
            pressed: None,
            clip_rect: None,
            modal_hit_start: None,
        }
    }

    pub fn with_pressed(mut self, pressed: Option<UiAction>) -> Self {
        self.pressed = pressed;
        self
    }

    pub fn is_hovered(&self, action: &UiAction) -> bool {
        self.hovered.as_ref() == Some(action)
    }

    pub fn is_pressed(&self, action: &UiAction) -> bool {
        self.pressed.as_ref() == Some(action)
    }

    /// Calque transparent (même palette, même survol et appui) à fusionner avec `append_as_overlay`.
    pub fn layer(&self) -> Self {
        Self::new(Color::TRANSPARENT, self.pal, self.hovered.clone())
            .with_pressed(self.pressed.clone())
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

    /// Applique une fenêtre de découpe aux textes dessinés dans `f` (intersectée si imbriquée).
    pub fn with_clip(&mut self, rect: Rect, f: impl FnOnce(&mut Self)) {
        let next = [rect.x, rect.y, rect.width.max(0.0), rect.height.max(0.0)];
        let prev = self.clip_rect;
        self.clip_rect = Some(match prev {
            Some(outer) => intersect_clip(outer, next),
            None => next,
        });
        f(self);
        self.clip_rect = prev;
    }

    /// Conserve les zones de clic de `f` sans rien laisser à l'écran : les lignes hors du viewport
    /// restent ainsi atteignables au clavier sans alourdir la scène.
    pub(crate) fn targets_only(&mut self, f: impl FnOnce(&mut Self)) {
        let list = &self.list;
        let main = (list.quads.len(), list.images.len(), list.texts.len());
        let overlay = (
            list.overlay_quads.len(),
            list.overlay_images.len(),
            list.overlay_texts.len(),
        );
        f(self);
        let list = &mut self.list;
        list.quads.truncate(main.0);
        list.images.truncate(main.1);
        list.texts.truncate(main.2);
        list.overlay_quads.truncate(overlay.0);
        list.overlay_images.truncate(overlay.1);
        list.overlay_texts.truncate(overlay.2);
    }

    /// Empile un bloc de texte en lui appliquant la fenêtre de découpe courante (`with_clip`).
    pub(crate) fn push_text(&mut self, mut span: TextSpan) {
        if let Some(outer) = self.clip_rect {
            span.clip_rect = Some(match span.clip_rect {
                Some(inner) => intersect_clip(outer, inner),
                None => outer,
            });
        }
        self.list.push_text(span);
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
        let mut span = TextSpan::new(rc.x, rc.y, rc.width, rc.height, s, size, color)
            .with_weight(weight)
            .with_align(align);
        span.clip_rect = self.clip_rect;
        let y = (rc.y + (rc.height - span.line_height) * 0.5).round();
        self.list.push_text(TextSpan {
            y,
            max_height: span.line_height,
            ..span
        });
    }

    /// Texte vertical-centré dans `rc`, découpé dans `rc` sans refaçonnage.
    pub fn text_clipped(
        &mut self,
        rc: Rect,
        s: &str,
        size: f32,
        color: Color,
        weight: FontWeight,
        align: TextAlign,
    ) {
        self.with_clip(rc, |p| p.text_ex(rc, s, size, color, weight, align));
    }

    pub fn label_clipped(&mut self, rc: Rect, s: &str, size: f32, color: Color) {
        self.text_clipped(rc, s, size, color, FontWeight::Regular, TextAlign::Left);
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
        let hit_base = self.hits.len();
        self.list.quads.extend(other.list.quads);
        self.list.images.extend(other.list.images);
        self.list.texts.extend(other.list.texts);
        self.list.overlay_quads.extend(other.list.overlay_quads);
        self.list.overlay_images.extend(other.list.overlay_images);
        self.list.overlay_texts.extend(other.list.overlay_texts);
        if self.modal_hit_start.is_none() {
            if let Some(start) = other.modal_hit_start {
                self.modal_hit_start = Some(hit_base + start);
            }
        }
        self.hits.extend(other.hits);
    }

    /// Ajoute `other` dans la couche overlay (dessinée au-dessus de tous les textes).
    pub fn append_as_overlay(&mut self, other: Painter) {
        self.list.overlay_quads.extend(other.list.quads);
        self.list.overlay_images.extend(other.list.images);
        self.list.overlay_texts.extend(other.list.texts);
        self.hits.extend(other.hits);
    }

    /// Ajoute une modale dans la couche overlay en mémorisant le début de ses cibles interactives (hors voile).
    pub(crate) fn append_modal_overlay(&mut self, other: Painter, after_scrim: usize) {
        self.modal_hit_start = Some(self.hits.len() + after_scrim);
        self.append_as_overlay(other);
    }

    /// Décale les éléments visuels (quads, images, textes et clips) sans déplacer les hit-boxes.
    pub fn translate_visual(&mut self, dx: f32, dy: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        for q in self
            .list
            .quads
            .iter_mut()
            .chain(&mut self.list.overlay_quads)
        {
            q.x += dx;
            q.y += dy;
        }
        for t in self
            .list
            .texts
            .iter_mut()
            .chain(&mut self.list.overlay_texts)
        {
            t.x += dx;
            t.y += dy;
            if let Some(clip) = &mut t.clip_rect {
                clip[0] += dx;
                clip[1] += dy;
            }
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
    }

    /// Multiplie l'opacité de tous les quads, images et textes par `alpha` sans refaçonner.
    pub fn multiply_alpha(&mut self, alpha: f32) {
        let a = alpha.clamp(0.0, 1.0);
        if (a - 1.0).abs() <= 1e-5 {
            return;
        }
        for q in self
            .list
            .quads
            .iter_mut()
            .chain(&mut self.list.overlay_quads)
        {
            q.fill = q.fill.with_alpha(q.fill.a * a);
            q.border_color = q.border_color.with_alpha(q.border_color.a * a);
            q.shadow_color = q.shadow_color.with_alpha(q.shadow_color.a * a);
        }
        for t in self
            .list
            .texts
            .iter_mut()
            .chain(&mut self.list.overlay_texts)
        {
            t.color = t.color.with_alpha(t.color.a * a);
        }
        for image in self
            .list
            .images
            .iter_mut()
            .chain(&mut self.list.overlay_images)
        {
            image.opacity = (image.opacity * a).clamp(0.0, 1.0);
        }
    }

    /// Décale quads, images, textes (y compris leurs clips) et zones de clic.
    pub fn translate(&mut self, dx: f32, dy: f32) {
        self.translate_visual(dx, dy);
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

    #[test]
    fn painter_translate_shifts_text_and_overlay_clip_rects() {
        let pal = ThemePalette::for_theme(ResolvedTheme::Light);
        let mut p = Painter::new(pal.content_bg, pal, None);
        p.with_clip(r(10.0, 20.0, 80.0, 24.0), |p| {
            p.label(
                r(10.0, 20.0, 120.0, 24.0),
                "Contenu",
                14.0,
                pal.text_primary,
            );
        });
        let mut ov = p.layer();
        ov.with_clip(r(32.0, 42.0, 60.0, 16.0), |ov| {
            ov.label(
                r(30.0, 40.0, 100.0, 20.0),
                "Overlay",
                13.0,
                pal.text_primary,
            );
        });
        p.append_as_overlay(ov);
        p.translate(-5.0, 15.0);

        let main = &p.list.texts[0];
        assert_eq!(main.x, 5.0);
        assert_eq!(main.clip_rect, Some([5.0, 35.0, 80.0, 24.0]));
        let overlay = &p.list.overlay_texts[0];
        assert_eq!(overlay.x, 25.0);
        assert_eq!(overlay.clip_rect, Some([27.0, 57.0, 60.0, 16.0]));
    }

    #[test]
    fn painter_with_clip_intersects_nested_clips_and_restores_state() {
        let pal = ThemePalette::for_theme(ResolvedTheme::Dark);
        let mut p = Painter::new(pal.content_bg, pal, None);
        p.with_clip(r(10.0, 10.0, 100.0, 50.0), |p| {
            p.label_clipped(
                r(50.0, 20.0, 80.0, 60.0),
                "Imbriqué",
                14.0,
                pal.text_primary,
            );
            p.label(r(15.0, 15.0, 60.0, 20.0), "Parent", 14.0, pal.text_primary);
        });
        p.label(r(0.0, 0.0, 60.0, 20.0), "Libre", 14.0, pal.text_primary);

        assert_eq!(p.list.texts[0].clip_rect, Some([50.0, 20.0, 60.0, 40.0]));
        assert_eq!(p.list.texts[1].clip_rect, Some([10.0, 10.0, 100.0, 50.0]));
        assert_eq!(p.list.texts[2].clip_rect, None);
    }
}
