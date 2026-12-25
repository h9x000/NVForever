//! The path tracer's GPU side (docs/design/path-tracing.md) [design]: the layouts shared by its
//! parts ([`layout`], `contract.wgsl`), the bind groups of the scene ([`SceneLayouts`]), the
//! integrator ([`trace`]), the denoiser and the composite ([`denoise`]), and what DLSS Ray
//! Reconstruction is given in the denoiser's place ([`guides`]). nvforever's
//! `path_tracing` keeps the scene and records these passes; `examples/pt-check` runs them on
//! scenes made in code, with no game and no Bevy.
//!
//! Kernels are made on the device itself, never through Bevy's pipeline cache: they are in no list
//! of pipelines a later start makes ahead.

#![forbid(unsafe_code)]

pub mod aim;
pub mod denoise;
pub mod fog;
pub mod guides;
pub mod layout;
pub mod mirror;
pub mod night_sky;
pub mod scene;
pub mod sky;
pub mod surface;
pub mod trace;
pub mod water_guides;

use std::future::Future;

/// The most vertex or index slabs the kernels can name.
pub const MOST_SLABS: u32 = 1024;
/// The most textures the kernels can name.
pub const MOST_TEXTURES: u32 = 16384;
/// The samplers a material can name (`PtMaterial::sampler_at`): address modes u and v, each repeat
/// (0) or clamp (1), as u + 2 v; all trilinear.
pub const SAMPLERS: u32 = 4;

/// The device features the kernels need.
pub const FEATURES: wgpu::Features = wgpu::Features::EXPERIMENTAL_RAY_QUERY
    .union(wgpu::Features::TEXTURE_BINDING_ARRAY)
    .union(wgpu::Features::BUFFER_BINDING_ARRAY)
    .union(wgpu::Features::STORAGE_RESOURCE_BINDING_ARRAY)
    .union(wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING)
    .union(wgpu::Features::PARTIALLY_BOUND_BINDING_ARRAY);

/// Why a device cannot run the kernels.
pub fn supported(features: wgpu::Features, limits: &wgpu::Limits) -> Result<(), String> {
    let missing = FEATURES.difference(features);
    if missing.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY) {
        return Err("the device has no ray queries".into());
    }
    if !missing.is_empty() {
        return Err(format!("the device lacks {missing:?}"));
    }
    let elements = MOST_TEXTURES + 2 * MOST_SLABS;
    if limits.max_binding_array_elements_per_shader_stage < elements {
        return Err(format!("the device binds {} array elements a stage, {elements} needed", limits.max_binding_array_elements_per_shader_stage));
    }
    if limits.max_binding_array_sampler_elements_per_shader_stage < SAMPLERS {
        return Err("the device binds too few samplers in an array".into());
    }
    if limits.max_bind_groups < 4 {
        return Err("the device binds fewer than 4 groups".into());
    }
    Ok(())
}

/// The layouts of contract.wgsl's groups 1 (the scene's tables) and 2 (its arrays).
pub struct SceneLayouts {
    pub scene: wgpu::BindGroupLayout,
    pub arrays: wgpu::BindGroupLayout,
}

/// Both groups' entries: a kernel reads them, and water and glass in their fragment shaders ([`mirror`]).
fn read_entry(binding: u32, ty: wgpu::BindingType, count: Option<u32>) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE | wgpu::ShaderStages::FRAGMENT,
        ty,
        count: count.and_then(std::num::NonZeroU32::new),
    }
}

const READ: wgpu::BindingType = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None };
const SAMPLER: wgpu::BindingType = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);

const fn texture(view_dimension: wgpu::TextureViewDimension) -> wgpu::BindingType {
    wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension, multisampled: false }
}

/// contract.wgsl's group 1.
pub(crate) fn scene_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
    let mut out = vec![read_entry(0, wgpu::BindingType::AccelerationStructure { vertex_return: false }, None)];
    out.extend((1..7).map(|binding| read_entry(binding, READ, None)));
    out.extend([read_entry(7, texture(wgpu::TextureViewDimension::Cube), None), read_entry(8, SAMPLER, None)]);
    let uniform = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None };
    out.extend([read_entry(9, uniform, None), read_entry(10, texture(wgpu::TextureViewDimension::D2), None), read_entry(11, SAMPLER, None)]);
    out
}

/// contract.wgsl's group 2.
pub(crate) fn array_entries() -> Vec<wgpu::BindGroupLayoutEntry> {
    vec![
        read_entry(0, READ, Some(MOST_SLABS)),
        read_entry(1, READ, Some(MOST_SLABS)),
        read_entry(2, texture(wgpu::TextureViewDimension::D2), Some(MOST_TEXTURES)),
        read_entry(3, SAMPLER, Some(SAMPLERS)),
    ]
}

impl SceneLayouts {
    pub fn new(device: &wgpu::Device) -> SceneLayouts {
        let layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries });
        SceneLayouts { scene: layout("pt_scene", &scene_entries()), arrays: layout("pt_arrays", &array_entries()) }
    }
}

/// `make`, with every error of the device in it caught.
pub fn scoped<T>(device: &wgpu::Device, what: &str, make: impl FnOnce() -> T) -> Result<T, String> {
    let filters = [wgpu::ErrorFilter::Validation, wgpu::ErrorFilter::OutOfMemory, wgpu::ErrorFilter::Internal];
    let mut scopes: Vec<_> = filters.map(|f| device.push_error_scope(f)).into();
    let out = make();
    let mut found = Vec::new();
    while let Some(scope) = scopes.pop() {
        // Ready at once where wgpu is native.
        let mut future = std::pin::pin!(scope.pop());
        match future.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
            std::task::Poll::Ready(Some(e)) => found.push(format!("{what}: {e}")),
            std::task::Poll::Ready(None) => {}
            std::task::Poll::Pending => found.push(format!("{what}: its errors are not known")),
        }
    }
    if found.is_empty() { Ok(out) } else { Err(found.join("; ")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_short_of_something_is_refused_with_the_reason() {
        let limits = wgpu::Limits { max_binding_array_elements_per_shader_stage: 1 << 20, max_binding_array_sampler_elements_per_shader_stage: 16, ..wgpu::Limits::default() };
        assert_eq!(supported(FEATURES, &limits), Ok(()));
        assert_eq!(supported(FEATURES.difference(wgpu::Features::EXPERIMENTAL_RAY_QUERY), &limits), Err("the device has no ray queries".into()));
        assert!(supported(FEATURES.difference(wgpu::Features::PARTIALLY_BOUND_BINDING_ARRAY), &limits).is_err());
        assert!(supported(FEATURES, &wgpu::Limits { max_binding_array_elements_per_shader_stage: 1000, ..limits.clone() }).is_err());
    }
}
