//! The clouds' shadow for the tracer [design]: the map cloud_shadows.rs composes and the raster's sun
//! would take (`nvf_cloud_image_transmittance`), bound as contract.wgsl's `pt_cloud*`. The raster's own
//! cloud shadows stay off (settings.rs): its sun lights nothing here.

use super::materials::TablesReady;
use super::scene::SceneOrigin;
use crate::cloud_shadows::{CloudShadowOutput, CloudShadowPublished};
use bevy::image::ImageAddressMode;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    AddressMode, Buffer, BufferDescriptor, BufferUsages, Extent3d, FilterMode, Sampler, SamplerDescriptor, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages, TextureView,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};
use nvf_pathtrace::layout::{bytes, Cloud, CLOUD_WORDS};

/// How much of a cloud's shade the traced sun takes, over what the raster's does [design]: that one keeps a
/// fifth of the sun under the thickest cloud, for want of the light the clouds and the sky send there.
pub(super) const SHADE: f32 = 1.15;

/// Render world: the clouds' map as published this frame.
#[derive(Resource, Default)]
struct Published(Option<CloudShadowOutput>);

/// Render world: `pt_cloud`, `pt_cloud_map` and `pt_cloud_sampler`.
#[derive(Resource, Default)]
pub(super) struct CloudTable {
    made: Option<Made>,
    words: Option<[u32; CLOUD_WORDS]>,
}

struct Made {
    row: Buffer,
    /// White: no cloud.
    clear: TextureView,
    map: Option<TextureView>,
    sampler: Sampler,
}

impl CloudTable {
    pub(super) fn bound(&self) -> Option<(Buffer, TextureView, Sampler)> {
        self.made.as_ref().map(|m| (m.row.clone(), m.map.as_ref().unwrap_or(&m.clear).clone(), m.sampler.clone()))
    }
}

/// `PtCloud` of the published map, its plane and offset from `origin`; of none, a strength of 0.
fn row(out: Option<&CloudShadowOutput>, origin: Vec3) -> Cloud {
    let Some(c) = out else { return Cloud::default() };
    Cloud {
        uv_scale: c.uv_scale.to_array(),
        uv_offset: (c.uv_offset + Vec2::new(origin.x, origin.z) * c.uv_scale).fract().to_array(),
        height: c.plane_height - origin.y,
        strength: (c.strength * super::settings::tuned("cloud-shade", SHADE)).clamp(0.0, 1.0),
        begins: crate::sun_visibility::CLOUD_FADE_FROM,
        whole: crate::sun_visibility::CLOUD_FADE_TO,
    }
}

fn extract(mut published: ResMut<Published>, given: Extract<Option<Res<CloudShadowPublished>>>, sky: Extract<Option<Res<crate::sky::SkyState>>>) {
    let outdoors = sky.as_ref().is_some_and(|s| s.interior.is_none());
    published.0 = given.as_ref().filter(|_| outdoors).and_then(|g| g.0.clone());
}

fn make(device: &RenderDevice, queue: &RenderQueue) -> Made {
    let texture = device.create_texture_with_data(
        queue,
        &TextureDescriptor {
            label: Some("pt_no_cloud"),
            size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::R8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        },
        default(),
        &[255],
    );
    let repeats: AddressMode = ImageAddressMode::Repeat.into();
    Made {
        row: device.create_buffer(&BufferDescriptor { label: Some("pt_cloud"), size: 4 * CLOUD_WORDS as u64, usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST, mapped_at_creation: false }),
        clear: texture.create_view(&default()),
        map: None,
        sampler: device.create_sampler(&SamplerDescriptor {
            label: Some("pt_cloud"),
            address_mode_u: repeats,
            address_mode_v: repeats,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
    }
}

fn prepare(mut table: ResMut<CloudTable>, published: Res<Published>, origin: Option<Res<SceneOrigin>>, images: Res<RenderAssets<GpuImage>>, (device, queue): (Res<RenderDevice>, Res<RenderQueue>)) {
    let CloudTable { made, words } = &mut *table;
    let made = made.get_or_insert_with(|| make(&device, &queue));
    let there = published.0.as_ref().and_then(|c| Some((c, images.get(&c.image)?)));
    made.map = there.map(|(_, image)| image.texture_view.clone());
    let now = row(there.map(|(c, _)| c), origin.map_or(Vec3::ZERO, |o| o.0)).words();
    if *words != Some(now) {
        queue.write_buffer(&made.row, 0, &bytes(&now));
        *words = Some(now);
    }
}

pub(super) fn build(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<Published>()
        .init_resource::<CloudTable>()
        .add_systems(ExtractSchedule, extract.run_if(super::on))
        .add_systems(Render, prepare.run_if(super::on).in_set(RenderSystems::PrepareResources).in_set(TablesReady));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_reads_the_same_spot_of_the_map_whatever_the_origin() {
        let out = CloudShadowOutput { image: default(), uv_scale: Vec2::splat(1.0 / 60_000.0), uv_offset: Vec2::new(0.3, 0.9), plane_height: 21_000.0, strength: 0.6 };
        let world = Vec3::new(-68_000.0, 8_000.0, 4_900.0);
        let at = |origin: Vec3| {
            let c = row(Some(&out), origin);
            let p = world - origin;
            let uv = Vec2::new(p.x, p.z) * Vec2::from(c.uv_scale) + Vec2::from(c.uv_offset);
            (uv.rem_euclid(Vec2::ONE), c.height - p.y)
        };
        let (a, b) = (at(Vec3::ZERO), at(Vec3::new(-69_632.0, 8_192.0, 4_096.0)));
        assert!((a.0 - b.0).length() < 1e-3 && (a.1 - b.1).abs() < 0.1, "{a:?} {b:?}");
        assert_eq!(row(None, world).strength, 0.0);
    }
}
