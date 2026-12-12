//! Contexte GPU partagé et surfaces de rendu.

use crate::image_pipeline::ImagePipeline;
use crate::pipeline::{QuadInstance, QuadPipeline};
use crate::scene::{DrawList, FontWeight, ImageId, TextAlign, TextSpan};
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
    // La fenêtre doit être détruite après la surface (ordre des champs).
    owner: SurfaceOwner,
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
    scratch_buffers: Vec<Buffer>,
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
    let bounds = TextBounds {
        left: left as i32,
        top: top as i32,
        right: (left + (span.max_width * scale).ceil().max(0.0)) as i32,
        bottom: (top + (span.max_height * scale).ceil().max(0.0)) as i32,
    };
    (left, top, bounds)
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
            scratch_buffers: Vec::new(),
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
            self.instance.create_surface_unsafe(
                wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(raw_display),
                    raw_window_handle: raw_window,
                },
            )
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
            owner,
        })
    }

    /// Redimensionne uniquement lorsque la taille physique change, en ignorant les tailles nulles.
    pub fn resize_surface(&self, surface: &mut GpuSurface, width: u32, height: u32) {
        if width == 0 || height == 0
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
        self.image_pipeline
            .get_or_insert_with(|| Box::new(ImagePipeline::new(&self.device, self.pipeline.format)))
            .upload(&self.device, &self.queue, id, rgba);
        Ok(())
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

    fn prepare_text_buffers(&mut self, list: &DrawList, scale: f32) {
        let total = list.texts.len() + list.overlay_texts.len();
        while self.scratch_buffers.len() < total {
            self.scratch_buffers
                .push(Buffer::new(&mut self.font_system, Metrics::new(14.0, 18.0)));
        }
        let hinting = if scale < 2.0 {
            Hinting::Enabled
        } else {
            Hinting::Disabled
        };
        let spans = list.texts.iter().chain(list.overlay_texts.iter());
        for (span, buf) in spans.zip(self.scratch_buffers.iter_mut()) {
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
            let attrs = Attrs::new()
                .family(Family::SansSerif)
                .weight(Weight(span.weight.value()));
            let align = match span.align {
                TextAlign::Left => None,
                TextAlign::Center => Some(glyphon::cosmic_text::Align::Center),
                TextAlign::Right => Some(glyphon::cosmic_text::Align::Right),
            };
            buf.set_text(&span.text, &attrs, Shaping::Advanced, align);
            buf.shape_until_scroll(&mut self.font_system, false);
        }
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
                    wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f)
                        if (f.texture.width(), f.texture.height()) == (w, h) => f,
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
        self.scratch_instances.extend(
            list.quads
                .iter()
                .chain(list.overlay_quads.iter())
                .map(|q| QuadInstance::from_quad(q, scale, srgb_target)),
        );
        let base_count = list.quads.len() as u32;
        let overlay_count = list.overlay_quads.len() as u32;
        let count = u64::from(base_count) + u64::from(overlay_count);
        self.ensure_instance_buffer(count);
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
        self.prepare_text_buffers(list, scale);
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
                    .zip(self.scratch_buffers[..base_text_count].iter())
                    .map(|(span, buffer)| area(span, buffer, scale)),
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
                        .zip(self.scratch_buffers[base_text_count..total_texts].iter())
                        .map(|(span, buffer)| area(span, buffer, scale)),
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
            if base_count > 0 {
                if let Some(buf) = &self.instance_buffer {
                    self.pipeline.draw_range(&mut pass, buf, 0..base_count);
                }
            }
            if let Some(pipeline) = self
                .image_pipeline
                .as_deref()
                .filter(|_| !list.images.is_empty())
            {
                pipeline.draw(&mut pass, &list.images);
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
                encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("imagine overlay frame"),
                });
            }
            if let Some(pipeline) = self.image_pipeline.as_deref_mut() {
                pipeline.prepare(&self.device, &self.queue, &list.overlay_images, scale, [w, h]);
            }
        }
        if overlay_count > 0 || overlay_images || overlay_texts {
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
            if overlay_count > 0 {
                if let Some(buf) = &self.instance_buffer {
                    self.pipeline.draw_range(
                        &mut pass,
                        buf,
                        base_count..base_count + overlay_count,
                    );
                }
            }
            if let Some(pipeline) = self.image_pipeline.as_deref().filter(|_| overlay_images) {
                pipeline.draw(&mut pass, &list.overlay_images);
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
        }
        text_result
    }

    /// Libère la mémoire non essentielle (atlas, buffers scratch).
    pub fn trim_memory(&mut self, surfaces: &mut [&mut GpuSurface]) {
        for s in surfaces.iter_mut() {
            s.atlas.trim();
        }
        if self.instance_capacity > MAX_RETAINED_INSTANCES {
            self.instance_buffer = None;
            self.instance_capacity = 0;
        }
        if self.scratch_instances.capacity() > MAX_RETAINED_INSTANCES as usize {
            self.scratch_instances = Vec::new();
        }
        self.swash_cache = SwashCache::new();
        self.scratch_buffers.truncate(32);
        self.scratch_buffers.shrink_to_fit();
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
}
