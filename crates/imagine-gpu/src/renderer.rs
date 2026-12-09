//! Contexte GPU partagé et surfaces de rendu.

use crate::pipeline::{QuadInstance, QuadPipeline};
use crate::scene::{DrawList, FontWeight, TextAlign, TextSpan};
use glyphon::{
    Attrs, Buffer, Cache, Family, FontSystem, Metrics, Resolution, Shaping, SwashCache, TextArea,
    TextAtlas, TextBounds, TextRenderer, Viewport, Weight, Wrap,
};
use std::sync::Arc;

const TRIM_INTERVAL_FRAMES: u64 = 64;
/// Capacité (en instances) au-delà de laquelle `trim_memory` libère le buffer.
const MAX_RETAINED_INSTANCES: u64 = 4096;
const MIN_INSTANCES: u64 = 256;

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
    #[error("erreur de validation GPU lors de l'acquisition de la frame")]
    Validation,
}

pub type GpuResult<T> = Result<T, GpuError>;

/// Surface de présentation + ressources texte propres à la fenêtre.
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
    window: Arc<winit::window::Window>,
}

pub struct GpuContext {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: QuadPipeline,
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
    caps.formats
        .iter()
        .copied()
        .find(wgpu::TextureFormat::is_srgb)
        .or_else(|| caps.formats.first().copied())
        .unwrap_or(wgpu::TextureFormat::Bgra8UnormSrgb)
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
        let ctx = Self {
            instance,
            adapter,
            pipeline,
            font_system: FontSystem::new(),
            swash_cache: SwashCache::new(),
            glyph_cache: Cache::new(&device),
            device,
            queue,
            instance_buffer: None,
            instance_capacity: 0,
            scratch_instances: Vec::new(),
            scratch_buffers: Vec::new(),
        };
        let gs = ctx.build_surface(surface, window, true)?;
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
        self.build_surface(surface, window, transparent)
    }

    fn build_surface(
        &self,
        surface: wgpu::Surface<'static>,
        window: Arc<winit::window::Window>,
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
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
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
        let mut atlas = TextAtlas::new(&self.device, &self.queue, &self.glyph_cache, format);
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
            window,
        })
    }

    /// Redimensionne (ignore 0×0, par ex. fenêtre minimisée).
    pub fn resize_surface(&self, surface: &mut GpuSurface, width: u32, height: u32) {
        if width == 0 || height == 0 {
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
        let spans = list.texts.iter().chain(list.overlay_texts.iter());
        for (span, buf) in spans.zip(self.scratch_buffers.iter_mut()) {
            let size = (span.size * scale).max(1.0);
            let lh = (span.line_height * scale).max(size);
            buf.set_metrics(Metrics::new(size, lh));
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

        // Acquisition de la frame (gestion Lost / Outdated).
        let frame = match surface.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                drop(f);
                surface.surface.configure(&self.device, &surface.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                surface.surface.configure(&self.device, &surface.config);
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                surface.surface = self
                    .instance
                    .create_surface(surface.window.clone())
                    .map_err(|e| GpuError::CreateSurface(e.to_string()))?;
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
                .map(|q| QuadInstance::from_quad(q, scale)),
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
            TextArea {
                buffer,
                left: span.x * scale,
                top: span.y * scale,
                scale: 1.0,
                bounds: TextBounds {
                    left: (span.x * scale).floor() as i32,
                    top: (span.y * scale).floor() as i32,
                    right: ((span.x + span.max_width) * scale).ceil() as i32,
                    bottom: ((span.y + span.max_height) * scale).ceil() as i32,
                },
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
        let clear = if surface.transparent {
            // Surface transparente : fond prémultiplié.
            to_wgpu_color(list.clear_color.to_linear_rgba(), true)
        } else {
            to_wgpu_color(list.clear_color.to_linear_rgba(), false)
        };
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
        if overlay_count > 0 || overlay_texts {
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
        self.swash_cache = SwashCache::new();
    }

    /// Largeur du texte en pixels logiques (une ligne, sans retour automatique).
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
