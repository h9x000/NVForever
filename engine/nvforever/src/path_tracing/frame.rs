//! What a frame of the tracer is: the view in scene space, its history's validity, and the textures
//! the passes hand to one another.

use bevy::prelude::*;

/// Render world: this frame's uniform (`PtFrame`) and what every pass checks first. Absent in a
/// frame that is not traced.
#[derive(Resource, Clone)]
pub(crate) struct Frame {
    /// The world camera's view entity: the passes run for it alone.
    pub(crate) view: Entity,
    /// The drawn rectangle (the render size), from the textures' corner.
    pub(crate) size: UVec2,
    /// No history: a cut, a new size, the first frame.
    pub(crate) reset: bool,
    pub(crate) reference: bool,
    pub(crate) uniform: wgpu::Buffer,
}

/// The formats of [`Signals`].
pub(crate) const SIGNAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Render world: the tracer's results and the denoiser's, each of [`Frame::size`], single-sampled.
/// rgb is light with the surface's own colour divided out: `diffuse` is multiplied by
/// base x (1 - metallic), `specular` by the split-sum weight of F0 and roughness (denoise.rs has
/// the one function for it); a is the first bounce's hit distance in units (0: none).
#[derive(Resource, Clone)]
pub(crate) struct Signals {
    pub(crate) size: UVec2,
    pub(crate) diffuse: wgpu::TextureView,
    pub(crate) specular: wgpu::TextureView,
    pub(crate) denoised_diffuse: wgpu::TextureView,
    pub(crate) denoised_specular: wgpu::TextureView,
}

pub(super) fn build(_app: &mut App) {}
