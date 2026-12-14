//! `imagine-gpu` : moteur de rendu 2D natif (wgpu 30 + SDF WGSL + glyphon 0.12).

mod image_pipeline;
mod pipeline;
mod renderer;
pub mod scene;

pub use pipeline::{QuadInstance, QuadPipeline};
pub use renderer::{GpuContext, GpuError, GpuResult, GpuSurface};
pub use scene::{
    Color, DrawList, FontWeight, ImageId, ImageQuad, Quad, QuadIcon, TextAlign, TextSpan,
};
