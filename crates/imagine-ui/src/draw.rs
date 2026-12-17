//! Primitives de dessin partagées : `Painter` accumule quads, textes et zones de clic.

use imagine_engine::Rect;
use imagine_gpu::{
    Color, DrawList, FontWeight, ImageId, ImageQuad, Quad, QuadIcon, TextAlign, TextSpan,
};

use crate::state::{HitBox, UiAction};
use crate::theme::ThemePalette;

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
        if self.is_hovered(&action) {
            let fill = self.pal.surface_hover;
            self.quad(rc, fill, 7.0);
        }
        self.centered(rc, glyph, 15.0, color, FontWeight::Regular);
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
        self.quad(r(x + 11.0, y + 11.0, 4.0, 4.0), color, 2.0);
    }

    pub fn badge(&mut self, rc: Rect, s: &str, size: f32) {
        let (bg, bd, fg) = (self.pal.badge_bg, self.pal.border, self.pal.text_muted);
        self.bordered(rc, bg, 6.0, bd);
        self.centered(rc, s, size, fg, FontWeight::Medium);
    }

    /// Badge pilule (rayon = demi-hauteur).
    pub fn pill_badge(&mut self, rc: Rect, s: &str, size: f32) {
        let (bg, bd, fg) = (self.pal.badge_bg, self.pal.border, self.pal.text_muted);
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
