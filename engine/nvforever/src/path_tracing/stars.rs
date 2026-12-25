//! The night sky of path tracing's own (nvf_pathtrace::night_sky) [design]: point stars, galaxies, nebulae
//! and dust in the place of the climate's star dome, whose texture draws a star several pixels wide.
//!
//! The dome's stars are blended into the picture the denoiser and the upscaler take, which smear what is
//! smaller than their pixels. These are drawn after both, on the output's own pixels and without the
//! jitter, and after the bloom: they stay a pixel wide and hold still. What stands before them is found on
//! the way: [`mark`] and [`keep`] have the blended parts of the picture count how much of the sky they
//! leave open. No ray sees them, so the light on the land is the same with and without.
//!
//! They turn about the celestial pole with the hour, as the moon does.

use bevy::core_pipeline::{
    core_3d::{main_transparent_pass_3d, NvfSurfaceBuffer},
    prepass::ViewPrepassTextures,
    tonemapping::tonemapping,
    Core3d, Core3dSystems,
};
use bevy::math::{DMat3, DQuat, DVec3};
use bevy::prelude::*;
use bevy::render::{
    camera::TemporalJitter,
    diagnostic::RecordDiagnostics,
    renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
    view::{ExtractedView, ViewTarget},
    Extract, ExtractSchedule, RenderApp,
};
use nvf_pathtrace::night_sky::{Cube, Deep, Kept, Row, Strewn};

use super::frame::{surfaces, Frame, Work};
use super::settings::tuned;
use super::trace::Kernels;
use super::PtPass;
use crate::sky::{SkyMaterial, SkyState};

/// A star's own width for Star size 1, in hundredths of the picture's width, and the least in pixels [design:
/// half of what M87-RT's 0.01 and 0.35 pixels draw]. It is less than a pixel, and shared out among those it lies
/// on, or a star would flicker as it crosses them: so one half as wide covers a quarter and is that much dimmer.
const WIDTH: f32 = 0.005;
const LEAST: f32 = 0.175;
/// The galaxies' size for Galaxy size 1, of M87-RT's [design].
const GALAXY_WIDTH: f32 = 0.5;
/// The share of the lattice's cells (half a degree wide) that hold a star.
pub(super) const DENSITY: f32 = 0.6;
pub(super) const GALAXIES: f32 = 0.1;
pub(super) const NEBULAE: f32 = 0.4;
pub(super) const DUST: f32 = 0.5;

/// What a light of 1 of this sky is beside one of the dome's texture [design: by eye].
const GAIN: f32 = 0.22;

/// How far north the Mojave lies, in degrees: how high the pole stands.
const LATITUDE: f64 = 36.0;
/// The angle between the celestial pole and that of the band, as the Milky Way's.
const BAND: f64 = 63.0;
/// How far the band is turned about the pole: across the sky at one in the morning [design: by eye].
const BAND_TURN: f64 = 100.0;

/// Whether this sky takes the star dome's place.
pub(crate) fn generated() -> bool {
    super::on() && tuned("generated-sky", 1.0) > 0.5
}

/// The sky's directions (z the band's pole) from the game's (x east, y north, z up) at `hour`.
fn sky_from_game(hour: f64) -> DMat3 {
    // Seen from below, the sky goes from east over south to west: against the hand's turn about the pole.
    let (sin, cos) = LATITUDE.to_radians().sin_cos();
    let turned = DQuat::from_axis_angle(DVec3::new(0.0, cos, sin), (hour - 1.0) / 24.0 * std::f64::consts::TAU);
    // At one in the morning: the pole to z, the south to x.
    let celestial = DMat3::from_cols(DVec3::new(0.0, 1.0, 0.0), DVec3::new(-sin, 0.0, cos), DVec3::new(cos, 0.0, sin));
    let band = DQuat::from_rotation_y(-BAND.to_radians()) * DQuat::from_rotation_z(-BAND_TURN.to_radians());
    DMat3::from_quat(band) * celestial * DMat3::from_quat(turned)
}

/// Render world: what the main world's sky says of this frame's stars.
#[derive(Resource, Default)]
struct Night(Option<Now>);

#[derive(Clone, Copy)]
struct Now {
    sky_from_world: DMat3,
    light: Vec3,
    twinkle: f32,
    seconds: f32,
}

type Main<'w, 's, T> = Extract<'w, 's, Option<Res<'static, T>>>;

#[allow(clippy::type_complexity)]
fn extract(
    mut night: ResMut<Night>,
    (sky, march, work): (Main<SkyState>, Main<crate::cloud_archetypes::MainCloudArchetype>, Main<crate::cloud_shadows::CloudShadowWork>),
    domes: Extract<Query<&MeshMaterial3d<SkyMaterial>, With<crate::sky::Stars>>>,
    materials: Extract<Res<Assets<SkyMaterial>>>,
    time: Extract<Res<Time>>,
) {
    night.0 = sky.as_ref().filter(|_| generated()).and_then(|sky| {
        // A climate without stars has none of these either.
        let dome = domes.iter().next()?;
        let light = GAIN * crate::sky::star_light(sky, march.as_deref(), work.as_deref());
        let world_from_game = DMat3::from_quat(crate::game_to_bevy().rotation.as_dquat());
        (light.max_element() > 0.0).then(|| Now {
            sky_from_world: sky_from_game(f64::from(sky.sun_light_hour())) * world_from_game.transpose(),
            light,
            twinkle: materials.get(&dome.0).map_or(0.0, |m| m.extension.light.night.x),
            seconds: time.elapsed_secs_wrapped(),
        })
    });
}

/// Render world: how far this frame got, and what it leaves the next.
#[derive(Resource, Default)]
struct Progress {
    marked: Option<u32>,
    kept_of: Option<u32>,
    kept: Option<Kept>,
    cube: Cube,
    strewn: Strewn,
}

/// Before the blended parts of the picture: its alpha on the open sky counts what they cover.
#[allow(clippy::too_many_arguments)]
fn mark(
    view: ViewQuery<(Entity, &NvfSurfaceBuffer, &ViewPrepassTextures, &ViewTarget)>,
    frame: Option<Res<Frame>>,
    night: Res<Night>,
    kernels: Res<Kernels>,
    (work, air): (Res<Work>, Res<super::fog::AirWork>),
    mut progress: ResMut<Progress>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (entity, buffer, prepass, target) = view.into_inner();
    let Some(frame) = frame.filter(|f| f.view == entity && night.0.is_some() && f.shown == 0) else { return };
    let (Some((veil, _)), Some(no_motion)) = (kernels.night(), work.no_motion()) else { return };
    let Some(surfaces) = surfaces(buffer, prepass, &no_motion) else { return };
    if target.main_texture_format() != super::trace::PICTURE_FORMAT {
        return;
    }
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "nvf_path_stars_mark");
    veil.mark(device.wgpu_device(), ctx.command_encoder(), &frame.uniform, &surfaces, air.air(frame.number), target.main_texture_view(), frame.size.to_array());
    span.end(ctx.command_encoder());
    progress.marked = Some(frame.number);
}

/// After them: what is left open is kept, and the picture's alpha is as it was.
fn keep(
    view: ViewQuery<(Entity, &NvfSurfaceBuffer, &ViewPrepassTextures, &ViewTarget)>,
    frame: Option<Res<Frame>>,
    kernels: Res<Kernels>,
    work: Res<Work>,
    mut progress: ResMut<Progress>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (entity, buffer, prepass, target) = view.into_inner();
    let Some(frame) = frame.filter(|f| f.view == entity && progress.marked == Some(f.number)) else { return };
    let (Some((veil, _)), Some(no_motion)) = (kernels.night(), work.no_motion()) else { return };
    let Some(surfaces) = surfaces(buffer, prepass, &no_motion) else { return };
    let (device, size) = (device.wgpu_device(), frame.size.to_array());
    if progress.kept.as_ref().is_none_or(|k| k.size() != size) {
        progress.kept = Some(Kept::new(device, size));
    }
    let Some(kept) = &progress.kept else { return };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "nvf_path_stars_keep");
    veil.keep(device, ctx.command_encoder(), &frame.uniform, &surfaces, target.main_texture_view(), kept);
    span.end(ctx.command_encoder());
    progress.kept_of = Some(frame.number);
}

/// How many of the `drawn` pixels the jitter moves the picture by.
fn moved(clip_from_view: Mat4, jitter: Option<&TemporalJitter>, drawn: UVec2) -> Vec2 {
    let Some(jitter) = jitter else { return Vec2::ZERO };
    let mut jittered = clip_from_view;
    jitter.jitter_projection(&mut jittered, drawn.as_vec2());
    let by = jittered.project_point3(Vec3::NEG_Z) - clip_from_view.project_point3(Vec3::NEG_Z);
    Vec2::new(0.5 * by.x, -0.5 * by.y) * drawn.as_vec2()
}

/// The toward-the-corner direction of an `output` picture and the steps of its pixels, in view space.
fn rays(clip_from_view: Mat4, output: UVec2) -> [DVec3; 3] {
    let view_from_clip = clip_from_view.as_dmat4().inverse();
    let at = |x: f64, y: f64| {
        let p = view_from_clip.project_point3(DVec3::new(x, y, 1.0));
        p / -p.z
    };
    let corner = at(-1.0, 1.0);
    [corner, (at(1.0, 1.0) - corner) / f64::from(output.x), (at(-1.0, -1.0) - corner) / f64::from(output.y)]
}

/// A star's own width in pixels of a picture `across` pixels wide.
fn star_pixels(size: f32, across: u32) -> f32 {
    size.max(0.0) * (WIDTH / 100.0 * across as f32).max(LEAST)
}

fn row(now: &Now, view: &ExtractedView, jitter: Option<&TemporalJitter>, drawn: UVec2, output: UVec2) -> Row {
    let sky_from_view = now.sky_from_world * DMat3::from_quat(view.world_from_view.rotation().as_dquat().normalize());
    let rays = rays(view.clip_from_view, output);
    let [corner, across, down] = rays.map(|v| (sky_from_view * v).as_vec3().to_array());
    let pixels = star_pixels(tuned("star-size", 1.0), output.x);
    Row {
        corner,
        across,
        down,
        zenith: (now.sky_from_world * DVec3::Y).as_vec3().to_array(),
        output: output.to_array(),
        drawn: drawn.to_array(),
        moved: moved(view.clip_from_view, jitter, drawn).to_array(),
        seconds: now.seconds,
        light: now.light.to_array(),
        twinkle: now.twinkle,
        density: tuned("star-density", DENSITY).clamp(0.0, 1.0),
        width: (pixels * rays[1].length() as f32).min(3e-3),
        galaxy_size: GALAXY_WIDTH * tuned("galaxy-size", 1.0).clamp(0.05, 4.0),
        galaxies: tuned("galaxies", GALAXIES).max(0.0),
        dust: tuned("star-dust", DUST).max(0.0),
        nebulae: tuned("nebulae", NEBULAE).max(0.0),
        deep: Deep {
            scale: tuned("nebula-scale", 20.0),
            filaments: [tuned("nebula-filaments", 0.5).max(0.0), 5.0],
            billows: [tuned("nebula-billows", 0.5).max(0.0), 10.0],
            salt: tuned("sky-seed", 0.0) as u32,
        },
    }
}

/// Over the upscaled picture, after its bloom.
#[allow(clippy::too_many_arguments)]
fn draw(
    view: ViewQuery<(Entity, &ExtractedView, Option<&TemporalJitter>, &ViewTarget)>,
    frame: Option<Res<Frame>>,
    night: Res<Night>,
    kernels: Res<Kernels>,
    mut progress: ResMut<Progress>,
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    mut ctx: RenderContext,
) {
    let (entity, view, jitter, target) = view.into_inner();
    let Some(frame) = frame.filter(|f| f.view == entity && progress.kept_of == Some(f.number)) else { return };
    let (Some(now), Some((_, sky))) = (night.0, kernels.night()) else { return };
    if target.main_texture_format() != super::trace::PICTURE_FORMAT || view.viewport.xy() != UVec2::ZERO {
        return;
    }
    let row = row(&now, view, jitter, frame.size, view.viewport.zw());
    if super::settings::aid_asks() && frame.number.is_multiple_of(300) {
        info!("path tracing: the night sky: {row:?}");
    }
    let Progress { kept: Some(kept), cube, strewn, .. } = &mut *progress else { return };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "nvf_path_stars");
    sky.record(device.wgpu_device(), &queue, ctx.command_encoder(), &row, (cube, strewn), kept, target.main_texture_view());
    span.end(ctx.command_encoder());
}

pub(super) fn build(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app.init_resource::<Night>().init_resource::<Progress>().add_systems(ExtractSchedule, extract).add_systems(
        Core3d,
        (
            mark.in_set(PtPass::Composite).after(super::denoise::composite),
            keep.in_set(Core3dSystems::MainPass).after(main_transparent_pass_3d),
            draw.in_set(Core3dSystems::PostProcess).after(bevy::post_process::bloom::bloom).after(crate::post::bright_pass_hdr).before(tonemapping),
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lens() -> Mat4 {
        use bevy::camera::CameraProjection;
        PerspectiveProjection { fov: 1.0, aspect_ratio: 16.0 / 9.0, near: 5.0, ..default() }.get_clip_from_view()
    }

    #[test]
    fn the_sky_goes_from_east_to_west_about_the_pole() {
        let pole = DVec3::new(0.0, LATITUDE.to_radians().cos(), LATITUDE.to_radians().sin());
        // Where in the game's directions a star is seen at `hour` that stands at `at` at one o'clock.
        let seen = |at: DVec3, hour: f64| sky_from_game(hour).transpose() * (sky_from_game(1.0) * at);
        assert!((seen(pole, 7.0) - pole).length() < 1e-9, "the pole stands still");
        let south = DVec3::new(0.0, -0.8, 0.6);
        assert!(seen(south, 2.0).x < -0.1, "a star in the south goes west: {}", seen(south, 2.0));
        assert!((seen(south, 25.0) - south).length() < 1e-9, "a day later it is back");
        let m = sky_from_game(3.5);
        assert!((m.determinant() - 1.0).abs() < 1e-9 && (m * m.transpose() - DMat3::IDENTITY).x_axis.length() < 1e-9);
    }

    #[test]
    fn a_star_is_half_as_wide_as_the_apps_at_every_size_of_picture() {
        for across in [1920u32, 2560, 3840] {
            let apps = (0.01 / 100.0 * across as f32).max(0.35);
            assert!((star_pixels(1.0, across) - 0.5 * apps).abs() < 1e-6);
            assert!((star_pixels(2.0, across) - apps).abs() < 1e-6);
        }
    }

    #[test]
    fn a_pixels_ray_is_the_cameras() {
        let (lens, size) = (lens(), UVec2::new(1920, 1080));
        let [corner, across, down] = rays(lens, size);
        for (x, y) in [(0.5, 0.5), (960.0, 540.0), (1700.25, 33.0)] {
            let p = lens.project_point3((corner + across * x + down * y).as_vec3());
            let back = Vec2::new(0.5 + 0.5 * p.x, 0.5 - 0.5 * p.y) * size.as_vec2();
            assert!((back - Vec2::new(x as f32, y as f32)).length() < 0.01, "{back}");
        }
    }

    #[test]
    fn the_veil_is_read_where_the_jitter_put_it() {
        let (lens, size) = (lens(), UVec2::new(1280, 720));
        let jitter = TemporalJitter { offset: Vec2::new(0.25, -0.4) };
        let mut jittered = lens;
        jitter.jitter_projection(&mut jittered, size.as_vec2());
        let pixel = |m: Mat4| {
            let p = m.project_point3(Vec3::new(1.0, 0.5, -7.0));
            Vec2::new(0.5 + 0.5 * p.x, 0.5 - 0.5 * p.y) * size.as_vec2()
        };
        let by = moved(lens, Some(&jitter), size);
        assert!((pixel(jittered) - pixel(lens) - by).length() < 1e-2 && by.length() > 0.4, "{by}");
        assert_eq!(moved(lens, None, size), Vec2::ZERO);
    }

    #[test]
    fn the_games_stars_stay_without_path_tracing() {
        assert!(!generated() && !crate::path_tracing::test_as(true, generated));
        assert!(crate::path_tracing::test_as(false, generated));
    }
}
