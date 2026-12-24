//! Water as DLSS Ray Reconstruction is told of it (nvf-pathtrace `water_guides.wgsl`): its own guides,
//! depth and motion over those of what lies behind, ahead of the evaluate. The textures are the
//! upscaler's copies but for the motion, which nothing before the upscaler reads any more.

use bevy::core_pipeline::prepass::MOTION_VECTOR_PREPASS_FORMAT;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use nvf_pathtrace::water_guides::{Target, WaterGuides};

use super::frame::Frame;
use super::rr::Guides;
use super::scene::SceneBindings;

/// `0`: Ray Reconstruction is told of what lies behind the water, to compare.
const AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_WATER_GUIDES";

/// The pipelines, made at the first use; `Err` once they were refused, or not wanted ([`AID`]).
type Made = Option<Result<WaterGuides, ()>>;

#[derive(SystemParam)]
pub(crate) struct Water<'w, 's> {
    frame: Option<Res<'w, Frame>>,
    scene: Option<Res<'w, SceneBindings>>,
    made: Local<'s, Made>,
}

impl Water<'_, '_> {
    /// Over `guides`, `depth` (the upscaler's, drawn already) and `motion`, where they are of `view`.
    pub(crate) fn draw(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, guides: &Guides, depth: &wgpu::Texture, motion: &wgpu::TextureView) {
        let (Some(frame), Some(scene)) = (&self.frame, &self.scene) else { return };
        if !guides.is_of(frame.view, frame.size) {
            return;
        }
        let made = self.made.get_or_insert_with(|| {
            if crate::dev_aids::var(AID).is_some_and(|v| v.trim() == "0") {
                info!("path tracing: developer aid {AID}=0, Ray Reconstruction takes water for what is behind it");
                return Err(());
            }
            WaterGuides::new(device, MOTION_VECTOR_PREPASS_FORMAT).map_err(|why| warn!("path tracing: Ray Reconstruction takes water for what is behind it: {why}"))
        });
        let Ok(made) = made else { return };
        let depth = depth.create_view(&default());
        made.record(device, encoder, &frame.uniform, [&scene.scene, &scene.arrays], &Target { guides: guides.all(), depth: &depth, motion });
    }
}
