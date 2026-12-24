//! The scene's structures: one bottom level structure a mesh, one top level structure a frame, the
//! instance and geometry tables, and the two bind groups every tracing kernel takes.

use bevy::prelude::*;

/// Render world: contract.wgsl's groups 1 and 2, complete, with this frame's top level structure.
/// Absent until the scene can be traced; the tracer then leaves the picture as it is.
#[derive(Resource, Clone)]
pub(crate) struct SceneBindings {
    pub(crate) scene_layout: wgpu::BindGroupLayout,
    pub(crate) arrays_layout: wgpu::BindGroupLayout,
    pub(crate) scene: wgpu::BindGroup,
    pub(crate) arrays: wgpu::BindGroup,
}

/// Render world: the point scene space is relative to this frame (`PtInfo::origin`), a multiple of
/// [`ORIGIN_STEP`] near the eye, settled at extraction.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SceneOrigin(pub(crate) Vec3);

pub(crate) const ORIGIN_STEP: f32 = 4096.0;

pub(super) fn build(_app: &mut App) {}
