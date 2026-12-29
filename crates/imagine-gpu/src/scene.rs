//! Types de scène 2D purs (sans GPU), en pixels logiques.

/// Couleur sRGB non prémultipliée, composantes dans `[0, 1]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Default for Color {
    fn default() -> Self {
        Self::TRANSPARENT
    }
}

pub(crate) fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

impl Color {
    pub const TRANSPARENT: Self = Self::rgba(0.0, 0.0, 0.0, 0.0);

    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// `0xRRGGBB` → couleur opaque.
    pub fn from_hex(hex: u32) -> Self {
        Self::from_hex_alpha(hex, 1.0)
    }

    pub fn from_hex_alpha(hex: u32, alpha: f32) -> Self {
        let c = |shift: u32| ((hex >> shift) & 0xFF) as f32 / 255.0;
        Self::rgba(c(16), c(8), c(0), alpha)
    }

    pub fn with_alpha(self, alpha: f32) -> Self {
        Self { a: alpha, ..self }
    }

    pub fn to_rgba(self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }

    /// sRGB → linéaire (alpha inchangé, non prémultiplié).
    pub fn to_linear_rgba(self) -> [f32; 4] {
        [
            srgb_to_linear(self.r),
            srgb_to_linear(self.g),
            srgb_to_linear(self.b),
            self.a,
        ]
    }

    /// Espace de mélange de la cible, avec alpha non prémultiplié.
    pub fn to_target_rgba(self, srgb_target: bool) -> [f32; 4] {
        if srgb_target {
            self.to_linear_rgba()
        } else {
            self.to_rgba()
        }
    }

    pub fn to_glyphon_color(self) -> glyphon::Color {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        glyphon::Color::rgba(q(self.r), q(self.g), q(self.b), q(self.a))
    }
}

/// Icône vectorielle SDF rendue analytiquement dans `shader.wgsl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u32)]
pub enum QuadIcon {
    #[default]
    None = 0,
    Back = 1,
    Forward = 2,
    Reload = 3,
    Stop = 4,
}

/// Rectangle (éventuellement arrondi, ombré, bordé) ou icône SDF, en pixels logiques.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quad {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub fill: Color,
    pub border_color: Color,
    pub border_width: f32,
    pub corner_radius: f32,
    pub shadow_blur: f32,
    pub shadow_offset_y: f32,
    pub shadow_color: Color,
    pub dashed_border: bool,
    pub glass_rim: bool,
    /// Peint ce quad au-dessus des images de sa couche, sous le texte.
    pub after_images: bool,
    pub icon: QuadIcon,
}

impl Quad {
    pub fn solid(x: f32, y: f32, width: f32, height: f32, fill: Color) -> Self {
        Self {
            x,
            y,
            width,
            height,
            fill,
            border_color: Color::TRANSPARENT,
            border_width: 0.0,
            corner_radius: 0.0,
            shadow_blur: 0.0,
            shadow_offset_y: 0.0,
            shadow_color: Color::TRANSPARENT,
            dashed_border: false,
            glass_rim: false,
            after_images: false,
            icon: QuadIcon::None,
        }
    }

    pub fn rounded(
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        fill: Color,
        corner_radius: f32,
    ) -> Self {
        Self {
            corner_radius,
            ..Self::solid(x, y, width, height, fill)
        }
    }

    pub fn icon(
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
        stroke_width: f32,
        icon: QuadIcon,
    ) -> Self {
        Self {
            border_width: stroke_width,
            icon,
            ..Self::solid(x, y, width, height, color)
        }
    }

    pub fn with_border(mut self, color: Color, width: f32) -> Self {
        self.border_color = color;
        self.border_width = width;
        self.dashed_border = false;
        self
    }

    pub fn with_dashed_border(mut self, color: Color, width: f32) -> Self {
        self.border_color = color;
        self.border_width = width;
        self.dashed_border = true;
        self
    }

    pub fn with_shadow(mut self, color: Color, blur: f32, offset_y: f32) -> Self {
        self.shadow_color = color;
        self.shadow_blur = blur;
        self.shadow_offset_y = offset_y;
        self
    }

    pub fn with_glass_rim(mut self) -> Self {
        self.glass_rim = true;
        self
    }

    pub fn after_images(mut self, after_images: bool) -> Self {
        self.after_images = after_images;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontWeight {
    Regular,
    Medium,
    SemiBold,
    Bold,
}

impl FontWeight {
    /// Valeur numérique CSS (400/500/600/700).
    pub fn value(self) -> u16 {
        match self {
            Self::Regular => 400,
            Self::Medium => 500,
            Self::SemiBold => 600,
            Self::Bold => 700,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// Bloc de texte positionné, en pixels logiques.
#[derive(Debug, Clone, PartialEq)]
pub struct TextSpan {
    pub x: f32,
    pub y: f32,
    pub max_width: f32,
    pub max_height: f32,
    pub text: String,
    pub size: f32,
    pub line_height: f32,
    pub color: Color,
    pub weight: FontWeight,
    pub align: TextAlign,
    pub single_line: bool,
    /// Fenêtre de découpe `[x, y, largeur, hauteur]`, dans le même repère que `x`/`y`. Elle ne
    /// participe pas à la mise en page : l'animer ne refaçonne jamais le texte.
    pub clip_rect: Option<[f32; 4]>,
}

impl TextSpan {
    pub fn new(
        x: f32,
        y: f32,
        max_width: f32,
        max_height: f32,
        text: impl Into<String>,
        size: f32,
        color: Color,
    ) -> Self {
        Self {
            x,
            y,
            max_width,
            max_height,
            text: text.into(),
            size,
            line_height: (size * 1.3).round(),
            color,
            weight: FontWeight::Regular,
            align: TextAlign::Left,
            single_line: true,
            clip_rect: None,
        }
    }

    pub fn with_weight(mut self, weight: FontWeight) -> Self {
        self.weight = weight;
        self
    }

    pub fn with_align(mut self, align: TextAlign) -> Self {
        self.align = align;
        self
    }

    pub fn with_line_height(mut self, line_height: f32) -> Self {
        self.line_height = line_height;
        self
    }

    /// Autorise le retour à la ligne automatique.
    pub fn multiline(mut self) -> Self {
        self.single_line = false;
        self
    }

    /// Restreint l'affichage à un rectangle, sans changer la mise en page du texte.
    pub fn with_clip(mut self, x: f32, y: f32, w: f32, h: f32) -> Self {
        self.clip_rect = Some([x, y, w, h]);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageId {
    Mascot,
    Favicon(u64),
}

/// Image en pixels logiques, dessinée entre les quads et les textes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageQuad {
    pub id: ImageId,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub opacity: f32,
}

#[derive(Debug, Clone, Default)]
pub struct DrawList {
    pub clear_color: Color,
    pub quads: Vec<Quad>,
    pub images: Vec<ImageQuad>,
    pub texts: Vec<TextSpan>,
    /// Couche 1 : quads dessinés par-dessus tout le contenu de la couche 0.
    pub overlay_quads: Vec<Quad>,
    /// Couche 1 : images dessinées entre les quads et les textes.
    pub overlay_images: Vec<ImageQuad>,
    /// Couche 1 : textes dessinés par-dessus les quads et les images.
    pub overlay_texts: Vec<TextSpan>,
}

impl DrawList {
    pub fn new(clear_color: Color) -> Self {
        Self {
            clear_color,
            ..Self::default()
        }
    }

    pub fn push_quad(&mut self, quad: Quad) {
        self.quads.push(quad);
    }

    pub fn push_text(&mut self, span: TextSpan) {
        self.texts.push(span);
    }

    pub fn push_overlay_quad(&mut self, quad: Quad) {
        self.overlay_quads.push(quad);
    }

    pub fn push_overlay_text(&mut self, span: TextSpan) {
        self.overlay_texts.push(span);
    }

    pub fn has_overlay(&self) -> bool {
        !self.overlay_quads.is_empty()
            || !self.overlay_images.is_empty()
            || !self.overlay_texts.is_empty()
    }

    /// Vide la liste en conservant les capacités allouées.
    pub fn clear(&mut self, clear_color: Color) {
        self.clear_color = clear_color;
        self.quads.clear();
        self.images.clear();
        self.texts.clear();
        self.overlay_quads.clear();
        self.overlay_images.clear();
        self.overlay_texts.clear();
    }

    pub fn estimated_bytes(&self) -> usize {
        self.quads.capacity() * std::mem::size_of::<Quad>()
            + (self.images.capacity() + self.overlay_images.capacity())
                * std::mem::size_of::<ImageQuad>()
            + self.texts.capacity() * std::mem::size_of::<TextSpan>()
            + self.overlay_quads.capacity() * std::mem::size_of::<Quad>()
            + self.overlay_texts.capacity() * std::mem::size_of::<TextSpan>()
            + self
                .texts
                .iter()
                .chain(self.overlay_texts.iter())
                .map(|t| t.text.capacity())
                .sum::<usize>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing() {
        let c = Color::from_hex(0xC84B11);
        assert!((c.r - 200.0 / 255.0).abs() < 1e-6);
        assert!((c.g - 75.0 / 255.0).abs() < 1e-6);
        assert!((c.b - 17.0 / 255.0).abs() < 1e-6);
        assert_eq!(c.a, 1.0);
        assert_eq!(Color::from_hex_alpha(0xFFFFFF, 0.5).a, 0.5);
        assert_eq!(c.with_alpha(0.25).a, 0.25);
    }

    #[test]
    fn srgb_to_linear_known_values() {
        let w = Color::from_hex(0xFFFFFF).to_linear_rgba();
        assert_eq!(w, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(Color::from_hex(0).to_linear_rgba(), [0.0, 0.0, 0.0, 1.0]);
        // 0x80 sRGB ≈ 0.2158 linéaire
        let g = Color::from_hex(0x808080).to_linear_rgba();
        assert!((g[0] - 0.2158).abs() < 1e-3);
        // alpha non modifié
        assert_eq!(Color::rgba(0.5, 0.5, 0.5, 0.3).to_linear_rgba()[3], 0.3);
    }

    #[test]
    fn glyphon_color_rounding() {
        let c = Color::from_hex(0xC84B11).to_glyphon_color();
        assert_eq!((c.r(), c.g(), c.b(), c.a()), (200, 75, 17, 255));
    }

    #[test]
    fn quad_builders() {
        let red = Color::from_hex(0xFF0000);
        let q = Quad::rounded(1.0, 2.0, 3.0, 4.0, red, 6.0)
            .with_border(red, 2.0)
            .with_shadow(Color::TRANSPARENT, 8.0, 2.0);
        assert_eq!(q.corner_radius, 6.0);
        assert_eq!(q.border_width, 2.0);
        assert!(!q.dashed_border);
        assert!(!q.glass_rim);
        assert_eq!(q.shadow_blur, 8.0);
        assert!(q.with_dashed_border(red, 1.0).dashed_border);
        assert!(q.with_glass_rim().glass_rim);
        assert_eq!(Quad::solid(0.0, 0.0, 1.0, 1.0, red).corner_radius, 0.0);
    }

    #[test]
    fn text_builders() {
        let t = TextSpan::new(0.0, 0.0, 100.0, 20.0, "abc", 10.0, Color::TRANSPARENT)
            .with_weight(FontWeight::Bold)
            .with_align(TextAlign::Center)
            .with_line_height(14.0)
            .multiline();
        assert_eq!(t.weight.value(), 700);
        assert_eq!(t.align, TextAlign::Center);
        assert_eq!(t.line_height, 14.0);
        assert!(!t.single_line);
    }

    #[test]
    fn draw_list_lifecycle() {
        let mut l = DrawList::new(Color::from_hex(0));
        l.push_quad(Quad::solid(0.0, 0.0, 1.0, 1.0, Color::TRANSPARENT));
        l.push_text(TextSpan::new(
            0.0,
            0.0,
            1.0,
            1.0,
            "hello",
            10.0,
            Color::TRANSPARENT,
        ));
        assert!(l.estimated_bytes() > 0);
        l.clear(Color::TRANSPARENT);
        assert!(l.quads.is_empty() && l.texts.is_empty());
    }

    #[test]
    fn draw_list_images_are_empty_by_default_and_reused_on_clear() {
        assert!(DrawList::default().images.is_empty());
        let mut list = DrawList::new(Color::TRANSPARENT);
        assert!(list.images.is_empty());
        let quad = ImageQuad {
            id: ImageId::Mascot,
            x: 1.0,
            y: 2.0,
            w: 64.0,
            h: 64.0,
            opacity: 0.5,
        };
        list.images.push(quad);
        assert_eq!(list.images, [quad]);
        let bytes = list.estimated_bytes();
        assert!(bytes >= std::mem::size_of::<ImageQuad>());
        list.clear(Color::TRANSPARENT);
        assert!(list.images.is_empty());
        assert_eq!(list.estimated_bytes(), bytes);
    }

    #[test]
    fn draw_list_overlay_images_use_the_overlay_layer_and_are_cleared() {
        let mut list = DrawList::new(Color::TRANSPARENT);
        assert!(list.overlay_images.is_empty());
        list.overlay_images.push(ImageQuad {
            id: ImageId::Mascot,
            x: 2.0,
            y: 3.0,
            w: 16.0,
            h: 16.0,
            opacity: 1.0,
        });
        assert!(list.has_overlay());
        assert!(list.images.is_empty());
        let bytes = list.estimated_bytes();
        assert!(bytes >= std::mem::size_of::<ImageQuad>());
        list.clear(Color::TRANSPARENT);
        assert!(!list.has_overlay());
        assert!(list.overlay_images.is_empty());
        assert_eq!(list.estimated_bytes(), bytes);
    }

    #[test]
    fn draw_list_overlay_layer() {
        let mut l = DrawList::new(Color::from_hex(0));
        assert!(!l.has_overlay());
        l.push_overlay_quad(Quad::solid(0.0, 0.0, 1.0, 1.0, Color::TRANSPARENT));
        assert!(l.has_overlay());
        l.clear(Color::TRANSPARENT);
        assert!(!l.has_overlay());
        l.push_overlay_text(TextSpan::new(
            0.0,
            0.0,
            1.0,
            1.0,
            "menu",
            10.0,
            Color::TRANSPARENT,
        ));
        assert!(l.has_overlay());
        assert!(l.quads.is_empty() && l.texts.is_empty());
        assert!(l.estimated_bytes() > 0);
        l.clear(Color::TRANSPARENT);
        assert!(l.overlay_quads.is_empty() && l.overlay_texts.is_empty());
    }
}
