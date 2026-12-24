//! What DLSS Ray Reconstruction takes from the path tracer (its guides), and when it acts.

use bevy::prelude::*;

/// Render world: the guides of this frame, of the frame's drawn size, for dlss/evaluate.rs to tag.
/// Absent while Ray Reconstruction does not act.
#[derive(Resource, Clone)]
pub(crate) struct Guides {
    pub(crate) size: UVec2,
    pub(crate) diffuse_albedo: wgpu::Texture,
    pub(crate) specular_albedo: wgpu::Texture,
    /// World normal in rgb, linear roughness in a.
    pub(crate) normal_roughness: wgpu::Texture,
    pub(crate) specular_hit_distance: wgpu::Texture,
}

pub(super) fn build(_app: &mut App) {}
