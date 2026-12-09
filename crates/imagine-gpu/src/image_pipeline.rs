//! Textures RGBA prémultipliées avant filtrage et mélangées dans l'espace de la surface.

use std::collections::HashMap;

use crate::scene::{srgb_to_linear, ImageId, ImageQuad};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ImageInstance {
    rect: [f32; 4],
    opacity: f32,
}

struct GpuImage {
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

pub(crate) struct ImagePipeline {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    texture_format: wgpu::TextureFormat,
    images: HashMap<ImageId, GpuImage>,
    instance_buffer: Option<wgpu::Buffer>,
    scratch: Vec<ImageInstance>,
}

impl ImagePipeline {
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("imagine image texture layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("imagine image sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("imagine image shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("image_shader.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("imagine image pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let attributes = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("imagine image pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<ImageInstance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attributes,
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
            pipeline,
            layout,
            sampler,
            texture_format: if format.is_srgb() {
                wgpu::TextureFormat::Rgba8UnormSrgb
            } else {
                wgpu::TextureFormat::Rgba8Unorm
            },
            images: HashMap::new(),
            instance_buffer: None,
            scratch: Vec::new(),
        }
    }

    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        id: ImageId,
        mut rgba: image::RgbaImage,
    ) {
        premultiply(&mut rgba, self.texture_format.is_srgb());
        let size = wgpu::Extent3d {
            width: rgba.width(),
            height: rgba.height(),
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("imagine image texture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.texture_format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            texture.as_image_copy(),
            &rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: None,
            },
            size,
        );
        drop(rgba);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("imagine image texture"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        self.images.insert(
            id,
            GpuImage {
                _texture: texture,
                bind_group,
            },
        );
    }

    /// Retire la texture et indique s'il reste des images chargées.
    pub fn remove(&mut self, id: ImageId) -> bool {
        self.images.remove(&id);
        !self.images.is_empty()
    }

    pub fn contains(&self, id: ImageId) -> bool {
        self.images.contains_key(&id)
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        images: &[ImageQuad],
        scale: f32,
        size: [u32; 2],
    ) {
        let sx = 2.0 * scale / size[0] as f32;
        let sy = 2.0 * scale / size[1] as f32;
        self.scratch.clear();
        self.scratch.extend(images.iter().map(|quad| ImageInstance {
            rect: [
                quad.x * sx - 1.0,
                1.0 - quad.y * sy,
                quad.w * sx,
                -quad.h * sy,
            ],
            opacity: quad.opacity.clamp(0.0, 1.0),
        }));
        let bytes = bytemuck::cast_slice(&self.scratch);
        let required = bytes.len() as u64;
        if self
            .instance_buffer
            .as_ref()
            .is_none_or(|buffer| buffer.size() < required)
        {
            self.instance_buffer = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("imagine image instances"),
                size: self.scratch.len().next_power_of_two() as u64
                    * std::mem::size_of::<ImageInstance>() as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        queue.write_buffer(self.instance_buffer.as_ref().unwrap(), 0, bytes);
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, images: &[ImageQuad]) {
        let Some(buffer) = &self.instance_buffer else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_vertex_buffer(0, buffer.slice(..));
        let mut start = 0;
        for batch in images.chunk_by(|a, b| a.id == b.id) {
            let end = start + batch.len() as u32;
            if let Some(texture) = self.images.get(&batch[0].id) {
                pass.set_bind_group(0, &texture.bind_group, &[]);
                pass.draw(0..6, start..end);
            }
            start = end;
        }
    }
}

fn premultiply(rgba: &mut image::RgbaImage, srgb: bool) {
    for pixel in rgba.pixels_mut() {
        let alpha = f32::from(pixel[3]) / 255.0;
        for channel in &mut pixel.0[..3] {
            let value = f32::from(*channel) / 255.0;
            // Une texture sRGB décode les canaux RGB avant l'échantillonnage.
            let premultiplied = if srgb {
                let linear = srgb_to_linear(value) * alpha;
                if linear <= 0.003_130_8 {
                    linear * 12.92
                } else {
                    1.055 * linear.powf(1.0 / 2.4) - 0.055
                }
            } else {
                value * alpha
            };
            *channel = (premultiplied * 255.0).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplies_before_filtering_in_the_surface_blend_space() {
        let source =
            image::RgbaImage::from_raw(2, 1, vec![255, 128, 0, 128, 255, 255, 255, 0]).unwrap();
        let mut unorm = source.clone();
        premultiply(&mut unorm, false);
        assert_eq!(unorm.into_raw(), [128, 64, 0, 128, 0, 0, 0, 0]);

        let mut srgb = source;
        premultiply(&mut srgb, true);
        assert_eq!(srgb.into_raw(), [188, 93, 0, 128, 0, 0, 0, 0]);
    }
}
