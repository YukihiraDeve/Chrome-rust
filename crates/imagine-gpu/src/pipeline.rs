//! Pipeline instancié de quads SDF (partagé par toutes les surfaces).

use crate::scene::Quad;
use wgpu::util::DeviceExt;

pub const SHADER_SOURCE: &str = include_str!("shader.wgsl");

/// Instance GPU d'un quad : 96 octets, coordonnées en pixels physiques,
/// couleurs dans l'espace de mélange de la surface (sRGB pour `Unorm`, linéaire
/// pour `UnormSrgb`). Le shader reçoit des couleurs non prémultipliées et émet
/// des couleurs prémultipliées.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct QuadInstance {
    pub rect: [f32; 4],
    pub fill: [f32; 4],
    pub border_color: [f32; 4],
    pub shadow_color: [f32; 4],
    /// radius, border_width, shadow_blur, shadow_offset_y
    pub params: [f32; 4],
    /// dashed, glass_rim, icon, réservé
    pub flags: [u32; 4],
}

impl QuadInstance {
    pub fn from_quad(q: &Quad, scale: f32, srgb_target: bool) -> Self {
        Self {
            rect: [q.x * scale, q.y * scale, q.width * scale, q.height * scale],
            fill: q.fill.to_target_rgba(srgb_target),
            border_color: q.border_color.to_target_rgba(srgb_target),
            shadow_color: q.shadow_color.to_target_rgba(srgb_target),
            params: [
                q.corner_radius * scale,
                q.border_width * scale,
                q.shadow_blur * scale,
                q.shadow_offset_y * scale,
            ],
            flags: [
                u32::from(q.dashed_border),
                u32::from(q.glass_rim),
                q.icon as u32,
                0,
            ],
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    resolution: [f32; 2],
    _pad: [f32; 2],
}

pub struct QuadPipeline {
    pub format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    globals: wgpu::Buffer,
}

impl QuadPipeline {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("imagine quad shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER_SOURCE.into()),
        });
        let globals = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("imagine globals"),
            contents: bytemuck::bytes_of(&Globals {
                resolution: [1.0, 1.0],
                _pad: [0.0; 2],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("imagine globals layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("imagine globals bg"),
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals.as_entire_binding(),
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("imagine quad layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let attrs = wgpu::vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Float32x4,
            3 => Float32x4, 4 => Float32x4, 5 => Uint32x4
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("imagine quad pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<QuadInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            format,
            pipeline,
            bind_group,
            globals,
        }
    }

    pub fn is_srgb(&self) -> bool {
        self.format.is_srgb()
    }

    pub fn set_resolution(&self, queue: &wgpu::Queue, width: u32, height: u32) {
        queue.write_buffer(
            &self.globals,
            0,
            bytemuck::bytes_of(&Globals {
                resolution: [width as f32, height as f32],
                _pad: [0.0; 2],
            }),
        );
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, instances: &wgpu::Buffer, count: u32) {
        self.draw_range(pass, instances, 0..count);
    }

    /// Dessine une tranche d'instances du buffer.
    pub fn draw_range(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        instances: &wgpu::Buffer,
        range: std::ops::Range<u32>,
    ) {
        if range.is_empty() {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, instances.slice(..));
        pass.draw(0..6, range);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_layout_is_pod_96_bytes() {
        assert_eq!(std::mem::size_of::<QuadInstance>(), 96);
        assert_eq!(std::mem::align_of::<QuadInstance>(), 4);
        let z = QuadInstance::from_quad(
            &Quad::solid(1.0, 2.0, 3.0, 4.0, crate::Color::from_hex(0xFFFFFF)),
            2.0,
            false,
        );
        let bytes = bytemuck::bytes_of(&z);
        assert_eq!(bytes.len(), 96);
        assert_eq!(z.rect, [2.0, 4.0, 6.0, 8.0]);
        assert_eq!(z.flags, [0, 0, 0, 0]);
        let g = QuadInstance::from_quad(
            &Quad::rounded(
                0.0,
                0.0,
                100.0,
                32.0,
                crate::Color::from_hex(0xFFFFFF),
                16.0,
            )
            .with_glass_rim(),
            1.0,
            false,
        );
        assert_eq!(g.flags, [0, 1, 0, 0]);
    }

    #[test]
    fn instance_colors_follow_surface_blend_space() {
        let gray = crate::Color::from_hex_alpha(0x808080, 0.3);
        let quad = Quad::solid(0.0, 0.0, 10.0, 10.0, gray)
            .with_border(gray, 1.0)
            .with_shadow(gray, 1.0, 1.0);
        for (srgb_target, expected_rgb) in [(false, 0.502), (true, 0.216)] {
            let instance = QuadInstance::from_quad(&quad, 1.0, srgb_target);
            for rgba in [instance.fill, instance.border_color, instance.shadow_color] {
                assert!(rgba[..3].iter().all(|c| (c - expected_rgb).abs() < 1e-3));
                assert_eq!(rgba[3], 0.3);
            }
        }
    }

    #[test]
    fn icon_quad_encodes_flags_and_stroke_width() {
        use crate::QuadIcon;
        let fg = crate::Color::from_hex_alpha(0x112233, 0.8);
        for (icon, code) in [
            (QuadIcon::None, 0u32),
            (QuadIcon::Back, 1),
            (QuadIcon::Forward, 2),
            (QuadIcon::Reload, 3),
            (QuadIcon::Stop, 4),
        ] {
            let q = Quad::icon(10.0, 20.0, 16.0, 16.0, fg, 1.65, icon);
            assert_eq!(q.icon, icon);
            assert_eq!(q.border_color, crate::Color::TRANSPARENT);
            assert_eq!(q.shadow_blur, 0.0);
            assert!(!q.dashed_border && !q.glass_rim);
            let inst = QuadInstance::from_quad(&q, 2.0, false);
            assert_eq!(inst.rect, [20.0, 40.0, 32.0, 32.0]);
            assert_eq!(inst.flags, [0, 0, code, 0]);
            assert!((inst.params[1] - 3.3).abs() < 1e-5);
            assert_eq!(inst.fill, fg.to_rgba());
        }
    }

    #[test]
    fn shader_structure() {
        let s = SHADER_SOURCE;
        for needle in [
            "@vertex",
            "fn vs_main",
            "@fragment",
            "fn fs_main",
            "fn sd_rounded_box",
            "fn sd_segment",
            "var<uniform> globals",
            "@location(5) flags: vec4<u32>",
            "glass_rim",
            "in.icon != 0u",
        ] {
            assert!(s.contains(needle), "shader sans `{needle}`");
        }
        assert_eq!(s.matches('{').count(), s.matches('}').count());
        assert_eq!(s.matches('(').count(), s.matches(')').count());
    }

    #[test]
    fn shader_compiles_with_wgpu_when_adapter_available() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let Ok(adapter) =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                ..Default::default()
            }))
        else {
            return;
        };
        let Ok((device, _queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };
        let _pipeline = QuadPipeline::new(&device, wgpu::TextureFormat::Bgra8Unorm);
    }
}
