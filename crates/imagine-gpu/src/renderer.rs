//! Contexte GPU partagé et surfaces de rendu.

use crate::image_pipeline::ImagePipeline;
use crate::pipeline::{QuadInstance, QuadPipeline};
use crate::scene::{DrawList, FontWeight, ImageId, Quad, TextAlign, TextSpan};
use glyphon::cosmic_text::Hinting;
use glyphon::{
    Attrs, Buffer, Cache, ColorMode, Family, FontSystem, Metrics, Resolution, Shaping, SwashCache,
    TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::sync::Arc;

const TRIM_INTERVAL_FRAMES: u64 = 64;
/// Capacité (en instances) au-delà de laquelle `trim_memory` libère le buffer.
const MAX_RETAINED_INSTANCES: u64 = 4096;
const MIN_INSTANCES: u64 = 256;
/// Nombre d'emplacements texte conservés par surface après `trim_memory`.
const MAX_RETAINED_TEXT_SLOTS: usize = 32;

#[cfg(target_os = "windows")]
const UI_SANS_SERIF_CANDIDATES: &[&str] = &["Segoe UI"];
#[cfg(target_os = "macos")]
const UI_SANS_SERIF_CANDIDATES: &[&str] = &[".SF NS", "SF Pro Text", "Helvetica Neue"];
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
const UI_SANS_SERIF_CANDIDATES: &[&str] = &["Inter", "Noto Sans", "DejaVu Sans"];

#[derive(Debug, thiserror::Error)]
pub enum GpuError {
    #[error("création de la surface impossible : {0}")]
    CreateSurface(String),
    #[error("aucun adaptateur GPU compatible")]
    NoAdapter,
    #[error("création du device impossible : {0}")]
    RequestDevice(String),
    #[error("format de surface non supporté ({0:?})")]
    UnsupportedFormat(wgpu::TextureFormat),
    #[error("préparation du texte : {0}")]
    TextPrepare(String),
    #[error("rendu du texte : {0}")]
    TextRender(String),
    #[error("décodage de l’image PNG : {0}")]
    ImageDecode(#[from] image::ImageError),
    #[error("erreur de validation GPU lors de l'acquisition de la frame")]
    Validation,
}

pub type GpuResult<T> = Result<T, GpuError>;

enum SurfaceOwner {
    Window(Arc<winit::window::Window>),
    Raw {
        raw_display: RawDisplayHandle,
        raw_window: RawWindowHandle,
    },
}

/// Surface de présentation + ressources texte propres à la fenêtre ou couche native.
pub struct GpuSurface {
    pub surface: wgpu::Surface<'static>,
    pub config: wgpu::SurfaceConfiguration,
    pub viewport: Viewport,
    pub atlas: TextAtlas,
    pub text_renderer: TextRenderer,
    /// Rendu texte de la couche overlay (même atlas que `text_renderer`).
    pub overlay_text_renderer: TextRenderer,
    pub frame_count: u64,
    pub transparent: bool,
    /// Buffers texte façonnés, propres à la surface pour ne pas être invalidés
    /// par les listes des autres fenêtres ou couches rendues dans la même frame.
    text_slots: Vec<TextSlot>,
    // La fenêtre doit être détruite après la surface (ordre des champs).
    owner: SurfaceOwner,
}

/// Buffer cosmic-text et entrées de son dernier façonnage.
///
/// `Buffer::set_text` jette toujours le façonnage existant ; on ne l'appelle donc
/// que si le texte, la graisse ou l'alignement changent. Métriques, taille, retour
/// à la ligne et hinting passent par des setters qui ne relancent la mise en page
/// que lorsque leur valeur change.
struct TextSlot {
    buffer: Buffer,
    text: String,
    /// `None` tant que le buffer n'a jamais reçu de texte.
    style: Option<(FontWeight, TextAlign)>,
}

impl TextSlot {
    fn new(font_system: &mut FontSystem) -> Self {
        Self {
            buffer: Buffer::new(font_system, Metrics::new(14.0, 18.0)),
            text: String::new(),
            style: None,
        }
    }

    /// Met le buffer à jour pour `span` ; renvoie `true` si le texte a été refaçonné.
    fn update(
        &mut self,
        font_system: &mut FontSystem,
        span: &TextSpan,
        scale: f32,
        hinting: Hinting,
    ) -> bool {
        let buf = &mut self.buffer;
        let size = (span.size * scale).max(1.0);
        let lh = (span.line_height * scale).max(size);
        buf.set_metrics(Metrics::new(size, lh));
        buf.set_hinting(hinting);
        buf.set_wrap(if span.single_line {
            Wrap::None
        } else {
            Wrap::WordOrGlyph
        });
        buf.set_size(Some(span.max_width * scale), Some(span.max_height * scale));
        let style = Some((span.weight, span.align));
        let reshape = self.style != style || self.text != span.text;
        if reshape {
            let attrs = Attrs::new()
                .family(Family::SansSerif)
                .weight(Weight(span.weight.value()));
            let align = match span.align {
                TextAlign::Left => None,
                TextAlign::Center => Some(glyphon::cosmic_text::Align::Center),
                TextAlign::Right => Some(glyphon::cosmic_text::Align::Right),
            };
            buf.set_text(&span.text, &attrs, Shaping::Advanced, align);
            self.text.clear();
            self.text.push_str(&span.text);
            self.style = style;
        }
        buf.shape_until_scroll(font_system, false);
        reshape
    }
}

/// Prépare un emplacement par span (base puis overlay) ; renvoie le nombre de spans refaçonnés.
fn prepare_text_slots(
    font_system: &mut FontSystem,
    slots: &mut Vec<TextSlot>,
    list: &DrawList,
    scale: f32,
) -> usize {
    let total = list.texts.len() + list.overlay_texts.len();
    while slots.len() < total {
        slots.push(TextSlot::new(font_system));
    }
    let hinting = if scale < 2.0 {
        Hinting::Enabled
    } else {
        Hinting::Disabled
    };
    let spans = list.texts.iter().chain(list.overlay_texts.iter());
    let mut reshaped = 0;
    for (span, slot) in spans.zip(slots.iter_mut()) {
        reshaped += usize::from(slot.update(font_system, span, scale, hinting));
    }
    reshaped
}

/// Purge périodique : retire les emplacements excédentaires hors écran sans
/// jamais toucher aux `active` emplacements en cours d'usage, ni réallouer.
fn truncate_idle_text_slots(slots: &mut Vec<TextSlot>, active: usize) {
    slots.truncate(active.max(MAX_RETAINED_TEXT_SLOTS));
}

/// Purge sous pression mémoire : limite stricte et capacité libérée.
fn trim_text_slots(slots: &mut Vec<TextSlot>) {
    slots.truncate(MAX_RETAINED_TEXT_SLOTS);
    slots.shrink_to_fit();
}

pub struct GpuContext {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: QuadPipeline,
    image_pipeline: Option<Box<ImagePipeline>>,
    font_system: FontSystem,
    swash_cache: SwashCache,
    glyph_cache: Cache,
    instance_buffer: Option<wgpu::Buffer>,
    instance_capacity: u64,
    scratch_instances: Vec<QuadInstance>,
}

fn backends() -> wgpu::Backends {
    #[cfg(target_os = "macos")]
    {
        wgpu::Backends::METAL
    }
    #[cfg(target_os = "windows")]
    {
        wgpu::Backends::DX12
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        wgpu::Backends::PRIMARY
    }
}

fn pick_format(caps: &wgpu::SurfaceCapabilities) -> wgpu::TextureFormat {
    let prefer_linear = std::env::var("IMAGINE_LINEAR_BLEND").is_ok_and(|v| v == "1");
    pick_format_from(&caps.formats, prefer_linear)
}

fn pick_format_from(
    formats: &[wgpu::TextureFormat],
    prefer_linear_blend: bool,
) -> wgpu::TextureFormat {
    use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm};

    if prefer_linear_blend {
        return formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .or_else(|| formats.first().copied())
            .unwrap_or(Bgra8UnormSrgb);
    }

    // DirectComposition et Core Animation attendent du sRGB prémultiplié.
    [Bgra8Unorm, Rgba8Unorm]
        .into_iter()
        .find(|f| formats.contains(f))
        .or_else(|| formats.iter().copied().find(|f| !f.is_srgb()))
        .or_else(|| formats.first().copied())
        .unwrap_or(Bgra8Unorm)
}

fn text_color_mode(srgb_target: bool) -> ColorMode {
    if srgb_target {
        ColorMode::Accurate
    } else {
        ColorMode::Web
    }
}

fn select_ui_sans_serif<'a>(
    available_families: &[&str],
    candidates: &[&'a str],
) -> Option<&'a str> {
    candidates.iter().copied().find(|candidate| {
        available_families
            .iter()
            .any(|name| name.eq_ignore_ascii_case(candidate))
    })
}

fn text_area_layout(span: &TextSpan, scale: f32) -> (f32, f32, TextBounds) {
    let left = (span.x * scale).round();
    let top = (span.y * scale).round();
    // Aligné à droite, le dernier glyphe peut être arrondi un pixel plus loin que la zone.
    let spill = if span.align == TextAlign::Right && span.max_width > 0.0 {
        1.0
    } else {
        0.0
    };
    let bounds = TextBounds {
        left: left as i32,
        top: top as i32,
        right: (left + (span.max_width * scale).ceil().max(0.0) + spill) as i32,
        bottom: (top + (span.max_height * scale).ceil().max(0.0)) as i32,
    };
    let bounds = match span.clip_rect {
        Some(clip) => clip_text_bounds(bounds, clip, scale),
        None => bounds,
    };
    (left, top, bounds)
}

/// Intersection de `bounds` (pixels physiques) avec `clip` (`[x, y, largeur, hauteur]` logiques).
/// Une intersection nulle donne des bornes vides, jamais inversées.
fn clip_text_bounds(bounds: TextBounds, clip: [f32; 4], scale: f32) -> TextBounds {
    let [x, y, w, h] = clip;
    let edge = |v: f32| (v * scale).round() as i32;
    let left = bounds.left.max(edge(x));
    let top = bounds.top.max(edge(y));
    TextBounds {
        left,
        top,
        right: bounds.right.min(edge(x + w.max(0.0))).max(left),
        bottom: bounds.bottom.min(edge(y + h.max(0.0))).max(top),
    }
}

fn pick_alpha(caps: &wgpu::SurfaceCapabilities, transparent: bool) -> wgpu::CompositeAlphaMode {
    use wgpu::CompositeAlphaMode as A;
    if transparent {
        for mode in [A::PreMultiplied, A::PostMultiplied] {
            if caps.alpha_modes.contains(&mode) {
                return mode;
            }
        }
    }
    if caps.alpha_modes.contains(&A::Opaque) {
        A::Opaque
    } else if transparent && caps.alpha_modes.contains(&A::Inherit) {
        A::Inherit
    } else {
        A::Auto
    }
}

fn to_wgpu_color(c: [f32; 4], premultiply: bool) -> wgpu::Color {
    let k = if premultiply { c[3] } else { 1.0 };
    wgpu::Color {
        r: f64::from(c[0] * k),
        g: f64::from(c[1] * k),
        b: f64::from(c[2] * k),
        a: f64::from(c[3]),
    }
}

fn favicon_image(rgba: &[u8]) -> Option<image::RgbaImage> {
    const SIZE: u32 = 32;
    if rgba.len() != (SIZE * SIZE * 4) as usize {
        return None;
    }
    image::RgbaImage::from_raw(SIZE, SIZE, rgba.to_vec())
}

fn append_quad_instances(
    instances: &mut Vec<QuadInstance>,
    quads: &[Quad],
    scale: f32,
    srgb_target: bool,
) -> u32 {
    let make_instance = |q| QuadInstance::from_quad(q, scale, srgb_target);
    instances.extend(quads.iter().filter(|q| !q.after_images).map(make_instance));
    let split = instances.len() as u32;
    instances.extend(quads.iter().filter(|q| q.after_images).map(make_instance));
    split
}

impl GpuContext {
    pub fn new_with_window(window: Arc<winit::window::Window>) -> GpuResult<(Self, GpuSurface)> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = backends();
        #[cfg(target_os = "windows")]
        {
            desc.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
        }
        match Self::new_with_descriptor(window.clone(), desc) {
            Err(GpuError::CreateSurface(error)) => {
                tracing::debug!(%error, "repli sur les backends primaires et la présentation par défaut");
                let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
                desc.backends = wgpu::Backends::PRIMARY;
                Self::new_with_descriptor(window, desc)
            }
            result => result,
        }
    }

    fn new_with_descriptor(
        window: Arc<winit::window::Window>,
        desc: wgpu::InstanceDescriptor,
    ) -> GpuResult<(Self, GpuSurface)> {
        let instance = wgpu::Instance::new(desc);
        let surface = instance
            .create_surface(window.clone())
            .map_err(|e| GpuError::CreateSurface(e.to_string()))?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|_| GpuError::NoAdapter)?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("imagine device"),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .map_err(|e| GpuError::RequestDevice(e.to_string()))?;

        let caps = surface.get_capabilities(&adapter);
        let format = pick_format(&caps);
        let pipeline = QuadPipeline::new(&device, format);
        let mut font_system = FontSystem::new();
        let available_families: Vec<_> = font_system
            .db()
            .faces()
            .flat_map(|face| face.families.iter().map(|(name, _)| name.as_str()))
            .collect();
        // fontdb résout la famille générique avec la casse du nom chargé.
        let chosen = select_ui_sans_serif(&available_families, UI_SANS_SERIF_CANDIDATES)
            .and_then(|candidate| {
                available_families
                    .into_iter()
                    .find(|name| name.eq_ignore_ascii_case(candidate))
            })
            .map(str::to_owned);
        if let Some(chosen) = chosen {
            font_system.db_mut().set_sans_serif_family(chosen);
        }
        tracing::info!(
            family = font_system.db().family_name(&Family::SansSerif),
            "police UI sans-serif sélectionnée"
        );
        let ctx = Self {
            instance,
            adapter,
            pipeline,
            image_pipeline: None,
            font_system,
            swash_cache: SwashCache::new(),
            glyph_cache: Cache::new(&device),
            device,
            queue,
            instance_buffer: None,
            instance_capacity: 0,
            scratch_instances: Vec::new(),
        };
        let size = window.inner_size();
        let gs = ctx.build_surface(
            surface,
            SurfaceOwner::Window(window),
            size.width,
            size.height,
            true,
        )?;
        Ok((ctx, gs))
    }

    /// Crée une surface supplémentaire partageant device, queue et pipeline.
    pub fn create_surface(
        &self,
        window: Arc<winit::window::Window>,
        transparent: bool,
    ) -> GpuResult<GpuSurface> {
        let surface = self
            .instance
            .create_surface(window.clone())
            .map_err(|e| GpuError::CreateSurface(e.to_string()))?;
        let size = window.inner_size();
        self.build_surface(
            surface,
            SurfaceOwner::Window(window),
            size.width,
            size.height,
            transparent,
        )
    }

    /// Crée et configure une `GpuSurface` à partir de handles natifs bruts
    /// (ex. la sous-vue Metal d'une couche flottante macOS), avec la même
    /// configuration de format et d'alpha transparent que [`Self::create_surface`].
    ///
    /// # Safety
    /// `raw_display` et `raw_window` doivent pointer vers un affichage et une vue/fenêtre
    /// natifs valides et le rester jusqu'à la destruction de la `GpuSurface` retournée.
    pub unsafe fn create_surface_unsafe(
        &self,
        raw_display: RawDisplayHandle,
        raw_window: RawWindowHandle,
        width: u32,
        height: u32,
        transparent: bool,
    ) -> GpuResult<GpuSurface> {
        // SAFETY: garanti par la précondition de la fonction ; la surface est détruite
        // avant les handles natifs détenus par l'appelant.
        let surface = unsafe {
            self.instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(raw_display),
                    raw_window_handle: raw_window,
                })
        }
        .map_err(|e| GpuError::CreateSurface(e.to_string()))?;
        self.build_surface(
            surface,
            SurfaceOwner::Raw {
                raw_display,
                raw_window,
            },
            width,
            height,
            transparent,
        )
    }

    fn build_surface(
        &self,
        surface: wgpu::Surface<'static>,
        owner: SurfaceOwner,
        width: u32,
        height: u32,
        transparent: bool,
    ) -> GpuResult<GpuSurface> {
        let caps = surface.get_capabilities(&self.adapter);
        let format = self.pipeline.format;
        if !caps.formats.contains(&format) {
            return Err(GpuError::UnsupportedFormat(format));
        }
        let alpha_mode = pick_alpha(&caps, transparent);
        let transparent = transparent
            && !matches!(
                alpha_mode,
                wgpu::CompositeAlphaMode::Opaque | wgpu::CompositeAlphaMode::Auto
            );
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: 1,
            alpha_mode,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        #[cfg(target_os = "windows")]
        {
            // DX12 crée la swapchain DirectComposition lors de la configuration de la surface.
            let errors = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
            surface.configure(&self.device, &config);
            if let Some(error) = pollster::block_on(errors.pop()) {
                return Err(GpuError::CreateSurface(error.to_string()));
            }
        }
        #[cfg(not(target_os = "windows"))]
        surface.configure(&self.device, &config);

        let viewport = Viewport::new(&self.device, &self.glyph_cache);
        let color_mode = text_color_mode(self.pipeline.is_srgb());
        let mut atlas = TextAtlas::with_color_mode(
            &self.device,
            &self.queue,
            &self.glyph_cache,
            format,
            color_mode,
        );
        let text_renderer = TextRenderer::new(
            &mut atlas,
            &self.device,
            wgpu::MultisampleState::default(),
            None,
        );
        let overlay_text_renderer = TextRenderer::new(
            &mut atlas,
            &self.device,
            wgpu::MultisampleState::default(),
            None,
        );
        Ok(GpuSurface {
            surface,
            config,
            viewport,
            atlas,
            text_renderer,
            overlay_text_renderer,
            frame_count: 0,
            transparent,
            text_slots: Vec::new(),
            owner,
        })
    }

    /// Redimensionne uniquement lorsque la taille physique change, en ignorant les tailles nulles.
    pub fn resize_surface(&self, surface: &mut GpuSurface, width: u32, height: u32) {
        if width == 0
            || height == 0
            || (width == surface.config.width && height == surface.config.height)
        {
            return;
        }
        surface.config.width = width;
        surface.config.height = height;
        surface.surface.configure(&self.device, &surface.config);
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Charge ou remplace une image PNG. Le pipeline d'images est créé au premier chargement.
    pub fn upload_image_png(&mut self, id: ImageId, png_bytes: &[u8]) -> GpuResult<()> {
        let mut reader = image::ImageReader::with_format(
            std::io::Cursor::new(png_bytes),
            image::ImageFormat::Png,
        );
        let max_size = self.device.limits().max_texture_dimension_2d;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(max_size);
        limits.max_image_height = Some(max_size);
        reader.limits(limits);
        let rgba = reader.decode()?.into_rgba8();
        self.upload_image(id, rgba);
        Ok(())
    }

    /// Charge ou remplace le favicon d'un onglet (RGBA8 droit, 32 × 32).
    pub fn upload_favicon(&mut self, tab_id: u64, rgba: &[u8]) -> bool {
        let Some(image) = favicon_image(rgba) else {
            return false;
        };
        self.upload_image(ImageId::Favicon(tab_id), image);
        true
    }

    fn upload_image(&mut self, id: ImageId, rgba: image::RgbaImage) {
        self.image_pipeline
            .get_or_insert_with(|| Box::new(ImagePipeline::new(&self.device, self.pipeline.format)))
            .upload(&self.device, &self.queue, id, rgba);
    }

    pub fn unload_image(&mut self, id: ImageId) {
        if let Some(pipeline) = self.image_pipeline.as_mut() {
            pipeline.remove(id);
        }
    }

    pub fn has_image(&self, id: ImageId) -> bool {
        self.image_pipeline
            .as_ref()
            .is_some_and(|pipeline| pipeline.contains(id))
    }

    fn ensure_instance_buffer(&mut self, count: u64) {
        if self.instance_buffer.is_some() && self.instance_capacity >= count {
            return;
        }
        let cap = count.next_power_of_two().max(MIN_INSTANCES);
        self.instance_buffer = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("imagine quad instances"),
            size: cap * std::mem::size_of::<QuadInstance>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
        self.instance_capacity = cap;
    }

    pub fn render(
        &mut self,
        surface: &mut GpuSurface,
        list: &DrawList,
        scale_factor: f32,
    ) -> GpuResult<()> {
        let (w, h) = (surface.config.width, surface.config.height);
        if w == 0 || h == 0 {
            return Ok(());
        }
        let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let srgb_target = surface.config.format.is_srgb();

        // Réessaie dans la même frame après une reconfiguration de la surface.
        let acquired = surface.surface.get_current_texture();
        let frame = match acquired {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(_) | wgpu::CurrentSurfaceTexture::Outdated => {
                drop(acquired);
                surface.surface.configure(&self.device, &surface.config);
                match surface.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(f)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(f)
                        if (f.texture.width(), f.texture.height()) == (w, h) =>
                    {
                        f
                    }
                    _ => return Ok(()),
                }
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                surface.surface = match &surface.owner {
                    SurfaceOwner::Window(window) => self
                        .instance
                        .create_surface(window.clone())
                        .map_err(|e| GpuError::CreateSurface(e.to_string()))?,
                    SurfaceOwner::Raw {
                        raw_display,
                        raw_window,
                    } => {
                        // SAFETY: l'appelant de `create_surface_unsafe` garantit la validité
                        // des handles pendant toute la durée de vie de `GpuSurface`.
                        unsafe {
                            self.instance.create_surface_unsafe(
                                wgpu::SurfaceTargetUnsafe::RawHandle {
                                    raw_display_handle: Some(*raw_display),
                                    raw_window_handle: *raw_window,
                                },
                            )
                        }
                        .map_err(|e| GpuError::CreateSurface(e.to_string()))?
                    }
                };
                surface.surface.configure(&self.device, &surface.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => return Err(GpuError::Validation),
        };

        // Instances de quads.
        self.scratch_instances.clear();
        let base_split =
            append_quad_instances(&mut self.scratch_instances, &list.quads, scale, srgb_target);
        let overlay_start = self.scratch_instances.len() as u32;
        let overlay_split = append_quad_instances(
            &mut self.scratch_instances,
            &list.overlay_quads,
            scale,
            srgb_target,
        );
        let count = self.scratch_instances.len() as u32;
        self.ensure_instance_buffer(u64::from(count));
        if let Some(buf) = &self.instance_buffer {
            if count > 0 {
                self.queue
                    .write_buffer(buf, 0, bytemuck::cast_slice(&self.scratch_instances));
            }
        }
        self.pipeline.set_resolution(&self.queue, w, h);
        if let Some(pipeline) = self
            .image_pipeline
            .as_deref_mut()
            .filter(|_| !list.images.is_empty())
        {
            pipeline.prepare(&self.device, &self.queue, &list.images, scale, [w, h]);
        }

        // Texte.
        prepare_text_slots(&mut self.font_system, &mut surface.text_slots, list, scale);
        surface.viewport.update(
            &self.queue,
            Resolution {
                width: w,
                height: h,
            },
        );
        fn area<'a>(span: &TextSpan, buffer: &'a Buffer, scale: f32) -> TextArea<'a> {
            let (left, top, bounds) = text_area_layout(span, scale);
            TextArea {
                buffer,
                left,
                top,
                scale: 1.0,
                bounds,
                default_color: span.color.to_glyphon_color(),
                custom_glyphs: &[],
            }
        }
        let base_text_count = list.texts.len();
        let total_texts = base_text_count + list.overlay_texts.len();
        surface
            .text_renderer
            .prepare(
                &self.device,
                &self.queue,
                &mut self.font_system,
                &mut surface.atlas,
                &surface.viewport,
                list.texts
                    .iter()
                    .zip(surface.text_slots[..base_text_count].iter())
                    .map(|(span, slot)| area(span, &slot.buffer, scale)),
                &mut self.swash_cache,
            )
            .map_err(|e| GpuError::TextPrepare(e.to_string()))?;
        if !list.overlay_texts.is_empty() {
            surface
                .overlay_text_renderer
                .prepare(
                    &self.device,
                    &self.queue,
                    &mut self.font_system,
                    &mut surface.atlas,
                    &surface.viewport,
                    list.overlay_texts
                        .iter()
                        .zip(surface.text_slots[base_text_count..total_texts].iter())
                        .map(|(span, slot)| area(span, &slot.buffer, scale)),
                    &mut self.swash_cache,
                )
                .map_err(|e| GpuError::TextPrepare(e.to_string()))?;
        }

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let clear = to_wgpu_color(
            list.clear_color.to_target_rgba(srgb_target),
            surface.transparent,
        );
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("imagine frame"),
            });
        let mut text_result = Ok(());
        let overlay_texts = !list.overlay_texts.is_empty();
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("imagine base pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(buf) = &self.instance_buffer {
                self.pipeline.draw_range(&mut pass, buf, 0..base_split);
            }
            if let Some(pipeline) = self
                .image_pipeline
                .as_deref()
                .filter(|_| !list.images.is_empty())
            {
                pipeline.draw(&mut pass, &list.images);
            }
            if let Some(buf) = &self.instance_buffer {
                self.pipeline
                    .draw_range(&mut pass, buf, base_split..overlay_start);
            }
            if base_text_count > 0 {
                if let Err(e) =
                    surface
                        .text_renderer
                        .render(&surface.atlas, &surface.viewport, &mut pass)
                {
                    text_result = Err(GpuError::TextRender(e.to_string()));
                }
            }
        }
        let overlay_images = !list.overlay_images.is_empty() && self.image_pipeline.is_some();
        if overlay_images {
            if !list.images.is_empty() {
                // Soumet la couche de base avant de réécrire le buffer d'instances partagé.
                self.queue.submit(Some(encoder.finish()));
                encoder = self
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("imagine overlay frame"),
                    });
            }
            if let Some(pipeline) = self.image_pipeline.as_deref_mut() {
                pipeline.prepare(
                    &self.device,
                    &self.queue,
                    &list.overlay_images,
                    scale,
                    [w, h],
                );
            }
        }
        if overlay_start < count || overlay_images || overlay_texts {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("imagine overlay pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(buf) = &self.instance_buffer {
                self.pipeline
                    .draw_range(&mut pass, buf, overlay_start..overlay_split);
            }
            if let Some(pipeline) = self.image_pipeline.as_deref().filter(|_| overlay_images) {
                pipeline.draw(&mut pass, &list.overlay_images);
            }
            if let Some(buf) = &self.instance_buffer {
                self.pipeline
                    .draw_range(&mut pass, buf, overlay_split..count);
            }
            if overlay_texts {
                if let Err(e) = surface.overlay_text_renderer.render(
                    &surface.atlas,
                    &surface.viewport,
                    &mut pass,
                ) {
                    text_result = Err(GpuError::TextRender(e.to_string()));
                }
            }
        }
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(frame);

        surface.frame_count += 1;
        if surface.frame_count.is_multiple_of(TRIM_INTERVAL_FRAMES) {
            surface.atlas.trim();
            truncate_idle_text_slots(&mut surface.text_slots, total_texts);
        }
        text_result
    }

    /// Libère la mémoire non essentielle (atlas, buffers scratch, emplacements texte).
    pub fn trim_memory(&mut self, surfaces: &mut [&mut GpuSurface]) {
        for s in surfaces.iter_mut() {
            s.atlas.trim();
            trim_text_slots(&mut s.text_slots);
        }
        if self.instance_capacity > MAX_RETAINED_INSTANCES {
            self.instance_buffer = None;
            self.instance_capacity = 0;
        }
        if self.scratch_instances.capacity() > MAX_RETAINED_INSTANCES as usize {
            self.scratch_instances = Vec::new();
        }
        self.swash_cache = SwashCache::new();
    }

    /// Largeur du texte en pixels logiques (une ligne, sans retour automatique).
    /// La mesure est indépendante du facteur d'échelle de la surface.
    pub fn measure_text_width(&mut self, text: &str, size: f32, weight: FontWeight) -> f32 {
        if text.is_empty() || size <= 0.0 {
            return 0.0;
        }
        let mut buf = Buffer::new(&mut self.font_system, Metrics::new(size, size * 1.3));
        buf.set_wrap(Wrap::None);
        buf.set_size(None, None);
        let attrs = Attrs::new()
            .family(Family::SansSerif)
            .weight(Weight(weight.value()));
        buf.set_text(text, &attrs, Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.font_system, false);
        buf.layout_runs().map(|r| r.line_w).fold(0.0_f32, f32::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Color;
    use wgpu::TextureFormat::{
        Bgra8Unorm, Bgra8UnormSrgb, Rgba16Float, Rgba8Unorm, Rgba8UnormSrgb,
    };

    #[test]
    fn favicon_upload_input_requires_exactly_32_by_32_rgba_pixels() {
        for len in [0, 4095, 4097, 8192] {
            assert!(favicon_image(&vec![0; len]).is_none());
        }
        let mut rgba = vec![0; 4096];
        rgba[..4].copy_from_slice(&[200, 150, 100, 128]);
        let image = favicon_image(&rgba).unwrap();
        assert_eq!(image.dimensions(), (32, 32));
        assert_eq!(image.as_raw(), &rgba);
        assert_ne!(ImageId::Favicon(1), ImageId::Favicon(2));
        assert_ne!(ImageId::Favicon(1), ImageId::Mascot);
    }

    #[test]
    fn favicon_indicators_are_drawn_after_images_in_their_layer() {
        let quad = |x| Quad::solid(x, 0.0, 1.0, 1.0, Color::TRANSPARENT);
        let base = [quad(1.0), quad(2.0).after_images(true), quad(3.0)];
        let overlay = [quad(4.0).after_images(true), quad(5.0)];
        let mut instances = Vec::new();
        assert_eq!(append_quad_instances(&mut instances, &base, 1.0, false), 2);
        assert_eq!(
            append_quad_instances(&mut instances, &overlay, 1.0, false),
            4
        );
        let positions: Vec<_> = instances.iter().map(|instance| instance.rect[0]).collect();
        assert_eq!(positions, [1.0, 3.0, 2.0, 5.0, 4.0]);
    }

    #[test]
    fn surface_format_prefers_srgb_values_without_conversion() {
        let dx12 = [Bgra8UnormSrgb, Bgra8Unorm, Rgba8UnormSrgb, Rgba8Unorm];
        let metal = [Bgra8Unorm, Bgra8UnormSrgb];
        assert_eq!(pick_format_from(&dx12, false), Bgra8Unorm);
        assert_eq!(pick_format_from(&metal, false), Bgra8Unorm);
        assert_eq!(
            pick_format_from(&[Rgba8Unorm, Bgra8Unorm], false),
            Bgra8Unorm
        );
        assert_eq!(
            pick_format_from(&[Rgba16Float, Rgba8Unorm], false),
            Rgba8Unorm
        );
        assert_eq!(
            pick_format_from(&[Bgra8UnormSrgb, Rgba16Float], false),
            Rgba16Float
        );
        assert_eq!(pick_format_from(&[Bgra8UnormSrgb], false), Bgra8UnormSrgb);
        assert_eq!(pick_format_from(&[], false), Bgra8Unorm);
        assert_eq!(pick_format_from(&dx12, true), Bgra8UnormSrgb);
        assert_eq!(pick_format_from(&metal, true), Bgra8UnormSrgb);
        assert_eq!(
            pick_format_from(&[Rgba16Float, Rgba8Unorm], true),
            Rgba16Float
        );
        assert_eq!(pick_format_from(&[], true), Bgra8UnormSrgb);
    }

    #[test]
    fn text_area_snaps_origin_and_bounds_at_fractional_dpi() {
        let mut span = TextSpan::new(10.4, 7.0, 10.1, 6.1, "abc", 12.0, Color::TRANSPARENT);
        let (left, top, bounds) = text_area_layout(&span, 1.25);
        assert_eq!((left, top), (13.0, 9.0));
        assert_eq!((bounds.left, bounds.top), (13, 9));
        assert_eq!((bounds.right, bounds.bottom), (26, 17));

        let (left, top, bounds) = text_area_layout(&span, 1.5);
        assert_eq!((left, top), (16.0, 11.0));
        assert_eq!((bounds.left, bounds.top), (16, 11));
        assert_eq!((bounds.right, bounds.bottom), (32, 21));

        span.max_width = -2.0;
        span.max_height = 0.0;
        let (_, _, bounds) = text_area_layout(&span, 1.25);
        assert_eq!(bounds.right, bounds.left);
        assert_eq!(bounds.bottom, bounds.top);
    }

    #[test]
    fn text_clip_intersects_bounds_in_physical_pixels_without_moving_the_origin() {
        let base = TextSpan::new(10.0, 8.0, 100.0, 20.0, "abc", 13.0, Color::TRANSPARENT);
        assert_eq!(base.clip_rect, None);
        let edges = |span: &TextSpan, scale: f32| {
            let (left, top, b) = text_area_layout(span, scale);
            ((left, top), (b.left, b.top, b.right, b.bottom))
        };
        for (clip, scale, expected) in [
            // Découpe intérieure, à 2x puis à une échelle fractionnaire.
            ([20.0, 10.0, 30.0, 8.0], 2.0, (40, 20, 100, 36)),
            ([20.5, 10.0, 30.0, 8.0], 1.25, (26, 13, 63, 23)),
            // Une découpe plus grande que le texte ne l'agrandit pas.
            ([0.0, 0.0, 500.0, 500.0], 2.0, (20, 16, 220, 56)),
            // Aucune intersection ou découpe négative : bornes vides, jamais inversées.
            ([300.0, 8.0, 40.0, 20.0], 2.0, (600, 16, 600, 56)),
            ([0.0, 0.0, 5.0, 5.0], 2.0, (20, 16, 20, 16)),
            ([20.0, 10.0, -4.0, -4.0], 2.0, (40, 20, 40, 20)),
        ] {
            let clipped = base.clone().with_clip(clip[0], clip[1], clip[2], clip[3]);
            let (origin, bounds) = edges(&clipped, scale);
            assert_eq!(bounds, expected, "découpe {clip:?} à {scale}x");
            assert_eq!(origin, edges(&base, scale).0, "l'origine du texte a bougé");
        }
    }

    #[test]
    fn ui_sans_serif_selection_uses_candidate_order_and_ignores_case() {
        let available = ["Helvetica Neue", "sf pro TEXT"];
        let candidates = [".SF NS", "SF Pro Text", "Helvetica Neue"];
        assert_eq!(
            select_ui_sans_serif(&available, &candidates),
            Some("SF Pro Text")
        );
        assert_eq!(
            select_ui_sans_serif(&["Segoe UI Variable"], &["Segoe UI"]),
            None
        );
    }

    #[test]
    fn web_text_coverage_stays_proportional_on_acrylic() {
        let format = pick_format_from(&[Bgra8UnormSrgb, Bgra8Unorm], false);
        let srgb_target = format.is_srgb();
        let mode = text_color_mode(srgb_target);
        assert_eq!(mode, ColorMode::Web);
        assert_eq!(
            text_color_mode(Bgra8UnormSrgb.is_srgb()),
            ColorMode::Accurate
        );

        let coverage = 0.2_f64;
        let glyph = Color::from_hex(0xFF8040).to_glyphon_color();
        let rgb = [glyph.r(), glyph.g(), glyph.b()].map(|c| f64::from(c) / 255.0);
        let src_alpha = f64::from(glyph.a()) / 255.0 * coverage;
        let acrylic = Color::from_hex_alpha(0x203040, 0.3);

        // Le shader glyphon Web applique la couverture à l'alpha du masque.
        // Le mélange SrcAlpha, OneMinusSrcAlpha produit du sRGB prémultiplié.
        for background in [Color::TRANSPARENT, acrylic] {
            let dst = to_wgpu_color(background.to_target_rgba(srgb_target), true);
            let out_alpha = src_alpha + dst.a * (1.0 - src_alpha);
            let background_rgba = background.to_rgba();
            for (i, dst_channel) in [dst.r, dst.g, dst.b].into_iter().enumerate() {
                let out_channel = rgb[i] * src_alpha + dst_channel * (1.0 - src_alpha);
                let expected = rgb[i] * 0.2 + f64::from(background_rgba[i] * background.a) * 0.8;
                assert!(out_channel <= out_alpha);
                assert!((out_channel - expected).abs() < 1e-6);
                if dst.a == 0.0 {
                    assert!(out_channel < rgb[i] * coverage.powf(1.0 / 2.2));
                }
            }
        }
    }

    fn sample_list() -> DrawList {
        let span = |y: f32, text: &str| {
            TextSpan::new(8.0, y, 180.0, 40.0, text, 13.0, Color::from_hex(0x202020))
        };
        DrawList {
            texts: vec![
                span(0.0, "Nouvel onglet"),
                span(20.0, "Rechercher ou saisir une adresse").with_weight(FontWeight::Medium),
                span(40.0, "Un texte assez long pour passer sur plusieurs lignes")
                    .multiline()
                    .with_align(TextAlign::Center),
            ],
            overlay_texts: vec![span(60.0, "Favoris").with_align(TextAlign::Right)],
            ..DrawList::default()
        }
    }

    /// Mise en page complète et observable de chaque emplacement utilisé par `list`.
    fn layouts(slots: &[TextSlot], list: &DrawList) -> Vec<String> {
        let used = list.texts.len() + list.overlay_texts.len();
        slots[..used]
            .iter()
            .map(|slot| {
                slot.buffer
                    .layout_runs()
                    .map(|run| {
                        format!(
                            "{} {} {} {} {} {:?}",
                            run.line_i,
                            run.line_y,
                            run.line_top,
                            run.line_height,
                            run.line_w,
                            run.glyphs
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect()
    }

    /// Mise en page obtenue avec des buffers neufs (comportement sans cache).
    fn fresh_layouts(font_system: &mut FontSystem, list: &DrawList, scale: f32) -> Vec<String> {
        let mut slots = Vec::new();
        prepare_text_slots(font_system, &mut slots, list, scale);
        layouts(&slots, list)
    }

    #[test]
    fn animating_position_alpha_and_clip_for_60_frames_never_reshapes_text() {
        assert_eq!(std::mem::size_of::<QuadInstance>(), 96);
        let mut fs = FontSystem::new();
        let mut slots = Vec::new();
        for scale in [1.25, 2.0] {
            slots.clear();
            let rest = sample_list();
            assert_eq!(prepare_text_slots(&mut fs, &mut slots, &rest, scale), 4);
            let shaped = layouts(&slots, &rest);
            let mut seen = std::collections::HashSet::new();
            for frame in 0..60 {
                let t = frame as f32 / 59.0;
                let mut list = rest.clone();
                for span in list.texts.iter_mut().chain(&mut list.overlay_texts) {
                    span.x += 24.0 * t;
                    span.y -= 12.0 * t;
                    span.color.a = t;
                    span.clip_rect = Some([span.x, span.y, 180.0 * t, 40.0]);
                }
                let reshaped = prepare_text_slots(&mut fs, &mut slots, &list, scale);
                assert_eq!(reshaped, 0, "image {frame} à {scale}x : texte refaçonné");
                assert_eq!(
                    layouts(&slots, &list),
                    shaped,
                    "image {frame} à {scale}x : mise en page modifiée"
                );
                let (left, top, b) = text_area_layout(&list.texts[0], scale);
                seen.insert((left as i32, top as i32, b.right));
            }
            assert!(seen.len() > 30, "l'animation n'a pas atteint les bornes");
        }
    }

    #[test]
    fn text_slots_skip_reshaping_unchanged_spans() {
        let mut fs = FontSystem::new();
        let mut slots = Vec::new();
        let list = sample_list();
        assert_eq!(prepare_text_slots(&mut fs, &mut slots, &list, 2.0), 4);
        let first = layouts(&slots, &list);
        assert!(first.iter().all(|layout| layout.contains("glyph_id")));

        // Frames stables (survol, animation, curseur) : aucun refaçonnage.
        let reshaped: usize = (0..120)
            .map(|_| prepare_text_slots(&mut fs, &mut slots, &list, 2.0))
            .sum();
        assert_eq!(reshaped, 0, "120 frames × 4 spans auraient été refaçonnés");
        assert_eq!(layouts(&slots, &list), first);

        // Seul le span modifié est refaçonné.
        let mut edited = list.clone();
        edited.overlay_texts[0].text.push_str(" et historique");
        assert_eq!(prepare_text_slots(&mut fs, &mut slots, &edited, 2.0), 1);
        assert_eq!(
            layouts(&slots, &edited),
            fresh_layouts(&mut fs, &edited, 2.0)
        );
    }

    #[test]
    fn text_slots_match_fresh_layout_after_every_change() {
        let mut fs = FontSystem::new();
        let mut slots = Vec::new();
        let base = sample_list();
        prepare_text_slots(&mut fs, &mut slots, &base, 1.0);

        type Change = fn(&mut DrawList, &mut f32);
        let changes: [(&str, Change, usize); 11] = [
            ("dpi 1.0 → 1.25", |_, s| *s = 1.25, 0),
            ("dpi 1.25 → 2.0 (hinting)", |_, s| *s = 2.0, 0),
            ("taille de police", |l, _| l.texts[0].size = 15.0, 0),
            ("interligne", |l, _| l.texts[2].line_height = 24.0, 0),
            ("largeur max", |l, _| l.texts[2].max_width = 90.0, 0),
            ("hauteur max", |l, _| l.texts[2].max_height = 18.0, 0),
            (
                "retour à la ligne",
                |l, _| l.texts[1].single_line = false,
                0,
            ),
            ("graisse", |l, _| l.texts[0].weight = FontWeight::Bold, 1),
            (
                "alignement",
                |l, _| l.overlay_texts[0].align = TextAlign::Left,
                1,
            ),
            ("texte", |l, _| l.texts[1].text = "Paramètres".into(), 1),
            ("texte vide", |l, _| l.texts[0].text.clear(), 1),
        ];
        let mut list = base;
        let mut scale = 1.0;
        for (name, change, expected_reshapes) in changes {
            change(&mut list, &mut scale);
            let reshaped = prepare_text_slots(&mut fs, &mut slots, &list, scale);
            assert_eq!(reshaped, expected_reshapes, "{name}");
            assert_eq!(
                layouts(&slots, &list),
                fresh_layouts(&mut fs, &list, scale),
                "{name}"
            );
        }

        // Index décalés (span retiré puis réinséré) : chaque emplacement suit son nouveau span.
        let removed = list.texts.remove(0);
        prepare_text_slots(&mut fs, &mut slots, &list, scale);
        assert_eq!(layouts(&slots, &list), fresh_layouts(&mut fs, &list, scale));
        list.texts.insert(0, removed);
        prepare_text_slots(&mut fs, &mut slots, &list, scale);
        assert_eq!(layouts(&slots, &list), fresh_layouts(&mut fs, &list, scale));
    }

    #[test]
    fn text_slots_are_isolated_per_surface() {
        let mut fs = FontSystem::new();
        let main = sample_list();
        let overlay = DrawList {
            overlay_texts: vec![TextSpan::new(
                0.0,
                0.0,
                120.0,
                20.0,
                "Menu",
                12.0,
                Color::TRANSPARENT,
            )],
            ..DrawList::default()
        };
        // Avant : 10 frames × 5 spans = 50 façonnages. Un jeu d'emplacements partagé
        // entre surfaces refaçonnerait l'emplacement 0 à chaque alternance : 5 + 9 × 2.
        let mut shared = Vec::new();
        let shared_work: usize = (0..10)
            .map(|_| {
                prepare_text_slots(&mut fs, &mut shared, &main, 1.0)
                    + prepare_text_slots(&mut fs, &mut shared, &overlay, 1.0)
            })
            .sum();
        assert_eq!(shared_work, 23);

        let (mut main_slots, mut overlay_slots) = (Vec::new(), Vec::new());
        let per_surface_work: usize = (0..10)
            .map(|_| {
                prepare_text_slots(&mut fs, &mut main_slots, &main, 1.0)
                    + prepare_text_slots(&mut fs, &mut overlay_slots, &overlay, 1.0)
            })
            .sum();
        assert_eq!(per_surface_work, 5);
        assert_eq!(
            layouts(&main_slots, &main),
            fresh_layouts(&mut fs, &main, 1.0)
        );
        assert_eq!(
            layouts(&overlay_slots, &overlay),
            fresh_layouts(&mut fs, &overlay, 1.0)
        );
    }

    #[test]
    fn trimmed_text_slots_are_rebuilt_on_next_frame() {
        let mut fs = FontSystem::new();
        let span = TextSpan::new(0.0, 0.0, 100.0, 20.0, "x", 12.0, Color::TRANSPARENT);
        let list = DrawList {
            texts: vec![span; MAX_RETAINED_TEXT_SLOTS + 8],
            ..DrawList::default()
        };
        let mut slots = Vec::new();
        prepare_text_slots(&mut fs, &mut slots, &list, 1.0);
        trim_text_slots(&mut slots);
        assert_eq!(slots.len(), MAX_RETAINED_TEXT_SLOTS);
        assert_eq!(prepare_text_slots(&mut fs, &mut slots, &list, 1.0), 8);
        assert_eq!(layouts(&slots, &list), fresh_layouts(&mut fs, &list, 1.0));
    }

    fn text_list(count: usize) -> DrawList {
        let span = TextSpan::new(0.0, 0.0, 100.0, 20.0, "x", 12.0, Color::TRANSPARENT);
        DrawList {
            texts: vec![span; count],
            ..DrawList::default()
        }
    }

    #[test]
    fn periodic_purge_drops_slots_retained_after_a_text_spike() {
        let mut fs = FontSystem::new();
        let mut slots = Vec::new();
        prepare_text_slots(&mut fs, &mut slots, &text_list(200), 1.0);
        let small = text_list(10);
        prepare_text_slots(&mut fs, &mut slots, &small, 1.0);
        // Rétention constatée : les 200 emplacements survivent à la baisse à 10 textes.
        assert_eq!(slots.len(), 200);

        truncate_idle_text_slots(&mut slots, small.texts.len());
        assert_eq!(slots.len(), MAX_RETAINED_TEXT_SLOTS);

        // L'image suivante ne reformate rien (aucun set_text) et reste identique au neuf.
        assert_eq!(prepare_text_slots(&mut fs, &mut slots, &small, 1.0), 0);
        assert_eq!(layouts(&slots, &small), fresh_layouts(&mut fs, &small, 1.0));
    }

    #[test]
    fn periodic_purge_keeps_active_slots_above_the_retention_limit() {
        let mut fs = FontSystem::new();
        let mut slots = Vec::new();
        let list = text_list(40);
        prepare_text_slots(&mut fs, &mut slots, &text_list(200), 1.0);
        prepare_text_slots(&mut fs, &mut slots, &list, 1.0);

        truncate_idle_text_slots(&mut slots, list.texts.len());
        assert_eq!(slots.len(), 40);
        assert_eq!(prepare_text_slots(&mut fs, &mut slots, &list, 1.0), 0);
        assert_eq!(layouts(&slots, &list), fresh_layouts(&mut fs, &list, 1.0));
    }

    #[test]
    fn memory_pressure_trim_caps_slots_even_when_more_texts_are_active() {
        let mut fs = FontSystem::new();
        let mut slots = Vec::new();
        prepare_text_slots(&mut fs, &mut slots, &text_list(40), 1.0);
        trim_text_slots(&mut slots);
        assert_eq!(slots.len(), MAX_RETAINED_TEXT_SLOTS);
    }
}
