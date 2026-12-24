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
pub mod scene;
pub mod surface;
pub mod trace;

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

impl SceneLayouts {
    pub fn new(device: &wgpu::Device) -> SceneLayouts {
        let entry = |binding, ty, count: Option<u32>| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: count.and_then(std::num::NonZeroU32::new),
        };
        let read = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None };
        let texture = |view_dimension| wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension, multisampled: false };
        let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let scene = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pt_scene"),
            entries: &[
                entry(0, wgpu::BindingType::AccelerationStructure { vertex_return: false }, None),
                entry(1, read, None),
                entry(2, read, None),
                entry(3, read, None),
                entry(4, read, None),
                entry(5, read, None),
                entry(6, read, None),
                entry(7, texture(wgpu::TextureViewDimension::Cube), None),
                entry(8, sampler, None),
                entry(9, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, None),
                entry(10, texture(wgpu::TextureViewDimension::D2), None),
                entry(11, sampler, None),
            ],
        });
        let arrays = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pt_arrays"),
            entries: &[
                entry(0, read, Some(MOST_SLABS)),
                entry(1, read, Some(MOST_SLABS)),
                entry(2, texture(wgpu::TextureViewDimension::D2), Some(MOST_TEXTURES)),
                entry(3, sampler, Some(SAMPLERS)),
            ],
        });
        SceneLayouts { scene, arrays }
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
