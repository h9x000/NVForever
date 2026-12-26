//! The sky that lights, with the clouds in force [design] (nvf-pathtrace `sky.wgsl`): `pt_sky` as the rays
//! see it. Where the volumetric clouds are drawn, at whatever level, it is the cube physical_ibl.rs composes
//! from the same clouds a few times a second (cloud_ibl.wesl), the one without the sun's disc: that light the
//! tracer brings itself, through the clouds' map (clouds.rs). With the flat clouds it is the clear sky under
//! their mean cover in their own colours.
//!
//! The cube goes to the sky's new state over a good half second, so neither the refresh nor a step of the
//! sky's own shows as one; a forced weather, an hour skipped, the way out of a room and lightning come at once.
//!
//! A closed deck also takes most of the sun's light itself ([`Overhead::sun_left`]). The clouds' map does not:
//! it lifts the brightest places of a deck to nearly the whole sun, for the raster's sake
//! (cloud_archetypes.rs `compose_ground_envelope`), and the flat layers' map shows only where there is more
//! cloud than elsewhere (cloud_shadows.rs "Relative transmittance"). Part of what the deck takes comes down
//! again as its own even light ([`Overhead::light`]).

use super::settings::tuned;
use super::trace::Kernels;
use super::PtPass;
use crate::cloud_archetypes::MainCloudArchetype;
use crate::cloud_shadows::CloudShadowWork;
use crate::physical_ibl::CloudIblGpu;
use crate::sky::SkyState;
use bevy::core_pipeline::{Core3d, Core3dSystems};
use bevy::prelude::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::render_resource::{Sampler, TextureView};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue};
use bevy::render::{Extract, ExtractSchedule, RenderApp};
use fnv_world::sky::{smoothstep, Weather};
use nvf_pathtrace::sky::Blend;
use std::time::Instant;

/// How much the clouds of a fair sky count in its light, 1 as they are [design: by the shadows at noon]: the
/// sky's gain (lights.rs) is there for the blue sky, and clouds in the sun are bright without it, so as they
/// are they would wash the shadows out. A closed deck counts whole.
pub(super) const CLOUDS: f32 = 0.25;
/// The part of the sun's or the moon's light that is left under a closed deck, before the clouds' map
/// [design]: next to nothing in truth, and a little kept for the shapes of things.
const DECK_SUN: f32 = 0.25;
/// The part of what the deck takes from the sun that comes down as the deck's own even light [design: by eye;
/// the weather has dimmed the sun by itself already].
pub(super) const DECK_LIGHT: f32 = 0.6;
/// How many times more of the moon's it sends down at night [design]: the eye is not set for so little, and without it
/// 99 % of the land under a closed deck was black [measured: Goodsprings, 22:00].
const DECK_NIGHT: f32 = 2.5;
/// By day a closed deck sends a level ground at least so much light, over pi, that nothing in its shade is
/// crushed, half of it with the sun at the horizon; but no more than [`DECK_DIM`] times what a sky as bright as
/// the haze before it would. Some weathers paint their sun black at noon [observed: UrbanOvercast].
pub(super) const DECK_LEAST: f32 = 0.28;
const DECK_DIM: f32 = 4.0;
/// With the sun at the horizon a deck sends at most so many times what a sky as bright as the haze before it
/// would [design: by eye]: some weathers' evening sun is brighter than their air [observed: UrbanOvercast].
pub(super) const DECK_MOST: f32 = 0.7;
/// Seconds the sky takes for about two thirds of the way to its new state.
const FOLLOWS: f32 = 0.4;
/// Frames the sky is taken as it is after a change at once: the clouds' cube comes some frames later.
const SETTLES: u32 = 20;
/// The cosine of the way the sun goes in one frame only where the hour was changed: 2 degrees.
const SUN_JUMP: f32 = 0.9994;
/// The mean brightness of the flat clouds' textures [hypothesis: by eye, they are nearly white].
const FLAT_TEXTURE: f32 = 0.8;

/// Render world: what is overhead this frame.
#[derive(Resource, Clone, Debug)]
pub(super) struct Overhead {
    /// The flat layers' light and mean cover.
    flat: ([f32; 3], f32),
    /// How closed the deck is, 0 to 1, and how much cloud there is, both eased.
    deck: f32,
    amount: f32,
    /// The brightness of the haze before it, which the eye takes for the sky; how low the sun is, 0 to 1 at the
    /// horizon, and how much of a night it is.
    haze: f32,
    low: f32,
    night: f32,
    /// The part of the way to the sky's state now that this frame goes.
    share: f32,
}

impl Default for Overhead {
    fn default() -> Self {
        Self { flat: ([0.0; 3], 0.0), deck: 0.0, amount: 0.0, haze: 0.0, low: 0.0, night: 0.0, share: 1.0 }
    }
}

impl Overhead {
    /// The part of the sun's light the deck lets through.
    pub(super) fn sun_left(&self) -> f32 {
        1.0 + (tuned("deck-sun", DECK_SUN).clamp(0.0, 1.0) - 1.0) * self.deck
    }

    /// The deck's light straight overhead (light.wgsl `pt_miss`) under a sun of brightness `sun` whose height has
    /// the sine `sine`: a level ground gets [`DECK_LIGHT`] of what the deck takes from it, within what the haze
    /// before it allows ([`DECK_LEAST`], [`DECK_MOST`]). The standard overcast sky lights level ground with
    /// 7 pi / 9 of its zenith.
    pub(super) fn light(&self, sun: f32, sine: f32) -> f32 {
        let taken = (1.0 - self.sun_left()) * sun * sine.max(0.0);
        let sent = tuned("deck-light", DECK_LIGHT).max(0.0) * taken * 9.0 / (7.0 * std::f32::consts::PI);
        let low = self.low;
        let level = |over_pi: f32| self.deck * over_pi * 9.0 / 7.0;
        let least = level((tuned("deck-least", DECK_LEAST).max(0.0) * (1.0 - 0.5 * low)).min(DECK_DIM * self.haze));
        let most = level(tuned("deck-most", DECK_MOST).max(0.0) * self.haze);
        let held = (sent + (sent.min(most) - sent) * low).max(least);
        held + (sent * tuned("deck-night", DECK_NIGHT).max(0.0) - held) * self.night
    }

    /// How much the clouds count in the sky's light now.
    fn clouds(&self) -> f32 {
        let fair = tuned("cloud-sky", CLOUDS).clamp(0.0, 1.0);
        fair + (1.0 - fair) * self.deck
    }

    /// How closed the deck is, 0 to 1.
    pub(super) fn deck(&self) -> f32 {
        self.deck
    }

    /// The clouds as one brightness for steps.rs, 1 (none) to 3.
    pub(super) fn level(&self) -> f32 {
        1.0 + self.amount + self.deck
    }
}

/// How closed the cloud deck is, by the archetypes' weights (cloud_archetypes.rs: fair, broken, overcast,
/// storm) at a cloud amount.
fn closed(weights: [f32; 4], amount: f32) -> f32 {
    (weights[2] + weights[3]).clamp(0.0, 1.0) * smoothstep(0.35, 0.85, amount)
}

/// Layers from the back to the front, each its light and alpha, as one.
fn stacked(layers: impl Iterator<Item = ([f32; 3], f32)>) -> ([f32; 3], f32) {
    let (mut light, mut open) = (Vec3::ZERO, 1.0);
    for (color, alpha) in layers {
        let alpha = alpha.clamp(0.0, 1.0);
        light = light * (1.0 - alpha) + Vec3::from(color) * alpha;
        open *= 1.0 - alpha;
    }
    let cover = 1.0 - open;
    ((light / cover.max(1e-4)).to_array(), cover)
}

/// The flat cloud layers as the dome shows them (sky.rs `update_clouds`, sky.wesl), without their shapes:
/// their light, their cover and the archetypes' weights of such a sky.
fn flat(sky: &SkyState, work: &CloudShadowWork) -> (([f32; 3], f32), [f32; 4]) {
    if work.deck().is_none() {
        return (([0.0; 3], 0.0), [1.0, 0.0, 0.0, 0.0]);
    }
    let sets: [(Option<&Weather>, f32); 2] = match &sky.look.prev {
        None => [(Some(&sky.weather), 1.0), (None, 0.0)],
        Some(old) => [(Some(&sky.weather), sky.look.fade.clamp(0.0, 1.0)), (Some(old), 1.0 - sky.look.fade.clamp(0.0, 1.0))],
    };
    // The gain sky.wesl draws them with, the mean of what it makes of thin and thick places.
    let day = smoothstep(-0.04, 0.25, sky.sun_dir().y);
    let physical = smoothstep(0.10, 0.85, sky.physical_sky_clearness());
    let gain = FLAT_TEXTURE * sky.sky_scale() * (1.0 + 0.6 * day * physical) * (1.0 + 0.55 * day * (1.0 - physical));
    let height = sky.sun_elevation();
    let layers = (0..4).flat_map(|layer| sets.into_iter().map(move |set| (layer, set))).filter_map(|(layer, (weather, weight))| {
        let weather = weather?;
        let alpha = work.mean_alpha_of(weather.cloud_textures[layer].as_deref()?)?;
        Some((super::lights::cloud_light(sky.cloud_color_for(weather, layer), height).map(|v| v * gain), alpha * weight))
    });
    let (light, cover) = stacked(layers);
    let mut weights = [0.0; 4];
    for (weather, weight) in sets {
        let Some(weather) = weather else { continue };
        for (sum, w) in weights.iter_mut().zip(crate::cloud_archetypes::lab_archetype_weights(cover, weather.classification)) {
            *sum += w * weight;
        }
    }
    ((light, cover), weights)
}

/// The flat layers' light and cover where they are drawn, and the archetypes' weights and the amount of the
/// clouds in force.
fn above(sky: &SkyState, march: Option<&MainCloudArchetype>, work: Option<&CloudShadowWork>) -> (([f32; 3], f32), [f32; 4], f32) {
    match (march.and_then(|m| m.drawn_uniform()), work) {
        (Some(u), _) => (([0.0; 3], 0.0), u.weights.to_array(), u.map_xform.w),
        (None, Some(work)) => {
            let (flat, weights) = flat(sky, work);
            (flat, weights, flat.1)
        }
        (None, None) => (([0.0; 3], 0.0), [1.0, 0.0, 0.0, 0.0], 0.0),
    }
}

/// The part of the stars' light that comes through the clouds as a whole: none through a closed deck, whose
/// thinnest places would show stars this bright ([`super::lights::STARS`]). 1 unless path tracing acts.
pub(crate) fn stars_seen(sky: &SkyState, march: Option<&MainCloudArchetype>, work: Option<&CloudShadowWork>) -> f32 {
    if !super::on() {
        return 1.0;
    }
    let (_, weights, amount) = above(sky, march, work);
    1.0 - closed(weights, amount)
}

/// What the frame before had.
pub(super) struct Before {
    at: Instant,
    sun: Vec3,
    changes: u64,
    settles: u32,
}

/// The part of the way `seconds` go.
fn way(seconds: f32) -> f32 {
    1.0 - (-seconds.max(0.0) / FOLLOWS).exp()
}

/// A resource of the main world, where there is one.
type Main<'w, 's, T> = Extract<'w, 's, Option<Res<'static, T>>>;

pub(super) fn extract(
    mut overhead: ResMut<Overhead>,
    (sky, march, work): (Main<SkyState>, Main<MainCloudArchetype>, Main<CloudShadowWork>),
    mut before: Local<Option<Before>>,
) {
    let Some(sky) = sky.as_ref().filter(|s| s.interior.is_none()) else {
        *before = None;
        return;
    };
    let (now, sun) = (Instant::now(), sky.sun_dir().normalize_or(Vec3::Y));
    let drawn = march.as_ref().and_then(|m| m.drawn_uniform());
    let (flat, weights, amount) = above(sky, march.as_deref(), work.as_deref());
    let lightning = Vec3::from(sky.flash).max_element() > 1e-4 || drawn.is_some_and(|u| u.flash.truncate().max_element() > 1e-4);
    let (seconds, settles) = match before.as_ref() {
        Some(b) if b.changes == sky.instant_changes && b.sun.dot(sun) > SUN_JUMP => {
            // A flash is gone as fast as it came.
            ((now - b.at).as_secs_f32(), if lightning { b.settles.max(4) } else { b.settles.saturating_sub(1) })
        }
        _ => (0.0, SETTLES),
    };
    let share = if settles > 0 { 1.0 } else { way(seconds) };
    // The deck goes on easing through a flash.
    let eased = if settles > 4 { 1.0 } else { way(seconds) };
    overhead.deck += (closed(weights, amount) - overhead.deck) * eased;
    overhead.amount += (amount.clamp(0.0, 1.0) - overhead.amount) * eased;
    (overhead.flat, overhead.share) = (flat, share);
    overhead.haze = super::lights::luma(sky.physical_horizon_color());
    overhead.low = super::lights::low_share(sky.sun_elevation());
    overhead.night = crate::tone_presets::day_sunset_night_weights(sky.sun_elevation()).2;
    *before = Some(Before { at: now, sun, changes: sky.instant_changes, settles });
}

/// Render world: the cube as bound, once the kernel wrote it.
#[derive(Resource, Default)]
struct Seen {
    cube: Option<TextureView>,
    /// The frame it was last written in.
    of: Option<u32>,
}

/// `pt_sky` and its sampler, from the frame after the first on.
pub(super) fn seen(world: &World) -> Option<(TextureView, Sampler)> {
    let cube = world.get_resource::<Seen>()?.cube.clone()?;
    Some((cube, crate::physical_ibl::traced_sky(world)?.1))
}

/// Once a frame, in the first view drawn, after the clouds' cube is composed and ahead of every ray.
fn record(
    (overhead, kernels): (Res<Overhead>, Res<Kernels>),
    cubes: Option<Res<CloudIblGpu>>,
    mut seen: ResMut<Seen>,
    frame: Res<bevy::diagnostic::FrameCount>,
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    mut ctx: RenderContext,
) {
    if seen.of == Some(frame.0) {
        return;
    }
    let (Some(sky), Some((clear, clouds))) = (kernels.sky(), cubes.as_ref().and_then(|c| c.traced())) else { return };
    // After a rest it holds a sky long gone.
    let goes_on = seen.of.is_some_and(|of| frame.0.wrapping_sub(of) < 30);
    let (layers, cover) = overhead.flat;
    let blend = Blend {
        layers,
        cover,
        share: if goes_on { overhead.share } else { 1.0 },
        composed: clouds.map(|(_, share)| 1.0 / share.max(0.01)),
        clouds: overhead.clouds(),
    };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "nvf_path_sky");
    sky.record(device.wgpu_device(), &queue, ctx.command_encoder(), [clear, clouds.map_or(clear, |(faces, _)| faces)], &blend);
    span.end(ctx.command_encoder());
    if seen.cube.is_none() {
        seen.cube = Some(sky.cube().into());
    }
    seen.of = Some(frame.0);
}

/// The aid's line, every 300 frames: what is overhead.
fn say(overhead: Res<Overhead>, lights: Res<super::lights::LightTable>, cubes: Option<Res<CloudIblGpu>>, mut frames: Local<u32>) {
    *frames += 1;
    if frames.is_multiple_of(300) {
        let source = if cubes.is_some_and(|c| c.traced().is_some_and(|(_, clouds)| clouds.is_some())) { "the volumetric clouds" } else { "the flat layers" };
        info!("path tracing: the sky's light under {source}: amount {:.2}, deck {:.2} (sun x {:.2}), haze {:.4}, flat {:?}; the light cache told of {} changes", overhead.amount, overhead.deck, overhead.sun_left(), overhead.haze, overhead.flat, lights.steps);
    }
}

/// The aid's line of what the sky costs the GPU, the refresh of the clouds' cube apart; the most is a
/// single frame's.
fn cost(store: Res<bevy::diagnostic::DiagnosticsStore>, mut frames: Local<u32>) {
    *frames += 1;
    if !frames.is_multiple_of(300) {
        return;
    }
    let of = |name: &str| {
        let path = format!("render/{name}/elapsed_gpu");
        let d = store.iter().find(|d| d.path().as_str() == path)?;
        Some(format!("{name} {:.3} ms (most {:.3})", d.average()?, d.values().fold(0.0f64, |a, b| a.max(*b))))
    };
    let all: Vec<String> = ["nvf_path_sky", "nvf_cloud_ibl", "nvf_cloud_shadow_field", "nvf_path_stars_mark", "nvf_path_stars_keep", "nvf_path_stars"].into_iter().filter_map(of).collect();
    if !all.is_empty() {
        info!("path tracing: the sky on the GPU, when it runs: {}", all.join(", "));
    }
}

pub(super) fn build(app: &mut App) {
    let aid = super::settings::aid_asks();
    if aid {
        app.add_systems(Last, cost.run_if(super::on).run_if(resource_exists::<bevy::diagnostic::DiagnosticsStore>));
    }
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<Overhead>()
        .init_resource::<Seen>()
        .add_systems(ExtractSchedule, extract.run_if(super::on))
        .add_systems(Core3d, record.after(crate::physical_ibl::compute_cloud_ibl).before(Core3dSystems::MainPass).before(PtPass::Build).run_if(super::on));
    if aid {
        render_app.add_systems(bevy::render::Render, say.run_if(super::on).in_set(bevy::render::RenderSystems::Cleanup));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_cover_what_is_behind_them() {
        let (light, cover) = stacked([([1.0, 0.0, 0.0], 1.0), ([0.0, 1.0, 0.0], 0.5)].into_iter());
        assert!((Vec3::from(light) - Vec3::new(0.5, 0.5, 0.0)).length() < 1e-5 && cover == 1.0, "{light:?} {cover}");
        let (light, cover) = stacked([([2.0; 3], 0.25)].into_iter());
        assert!((light[0] - 2.0).abs() < 1e-5 && (cover - 0.25).abs() < 1e-6, "a thin layer keeps its own light: {light:?} {cover}");
        assert_eq!(stacked(std::iter::empty()).1, 0.0);
    }

    #[test]
    fn stars_show_as_ever_while_path_tracing_does_not_act() {
        let sky = crate::sky::authored_session_sky();
        assert_eq!(stars_seen(&sky, None, None), 1.0);
        assert_eq!(super::super::lights::night_clouds([0.1, 0.2, 0.4], [[0.1, 0.1, 0.3]; 2], -30.0), ([0.1, 0.2, 0.4], [[0.1, 0.1, 0.3]; 2]));
    }

    #[test]
    fn only_a_closed_deck_takes_the_sun() {
        use crate::cloud_archetypes::archetype_weights;
        let left = |amount: f32, class| Overhead { deck: closed(archetype_weights(amount, class), amount), ..default() }.sun_left();
        assert_eq!((left(0.0, 1), left(0.3, 1)), (1.0, 1.0), "clear and fair");
        assert!(left(0.45, 2) > 0.8, "broken: {}", left(0.45, 2));
        assert!(left(0.95, 2) < 0.35 && left(0.95, 4) < 0.35, "overcast and storm");
        let overcast = Overhead { amount: 0.95, deck: 1.0, ..default() };
        assert!(overcast.level() > 1.34 * Overhead { amount: 0.3, ..default() }.level(), "a step for the cache");
    }

    #[test]
    fn what_a_deck_takes_comes_down_in_part() {
        let deck = Overhead { deck: 1.0, amount: 1.0, haze: 2.0, ..default() };
        // The level ground's light from (1 + 2 sine) / 3 of the zenith over the half sphere.
        let steps = 2000;
        let ground = |zenith: f32| (0..steps).map(|i| (i as f32 + 0.5) / steps as f32).map(|y| std::f32::consts::TAU * zenith * (1.0 + 2.0 * y) / 3.0 * y / steps as f32).sum::<f32>();
        let taken = 0.9 * 10.0 * (1.0 - deck.sun_left());
        let sent = ground(deck.light(10.0, 0.9));
        assert!((sent / taken - DECK_LIGHT).abs() < 1e-3, "{sent} of {taken}");
        // A sun painted black, under a deck as it is and a very dark one; a low one brighter than the air; the night.
        let over_pi = |o: &Overhead, sun| ground(o.light(sun, 0.9)) / std::f32::consts::PI;
        let (dark, evening) = (Overhead { haze: 0.01, ..deck.clone() }, Overhead { low: 1.0, ..deck.clone() });
        for (got, right) in [(over_pi(&deck, 0.0), DECK_LEAST), (over_pi(&evening, 0.0), 0.5 * DECK_LEAST), (over_pi(&dark, 0.0), 0.01 * DECK_DIM), (over_pi(&evening, 1e3), 2.0 * DECK_MOST)] {
            assert!((got - right).abs() < 1e-3, "{got} for {right}");
        }
        assert_eq!(Overhead { night: 1.0, ..deck.clone() }.light(0.0, 0.9), 0.0);
        assert_eq!((Overhead::default().clouds(), deck.clouds()), (CLOUDS, 1.0));
        assert_eq!(Overhead { haze: 1.0, ..default() }.light(10.0, 0.9), 0.0, "a clear sky");
    }

    #[test]
    fn the_way_does_not_hang_on_the_frame_rate() {
        let left = |frames: u32| (1.0 - way(1.0 / frames as f32)).powi(frames as i32);
        assert!((left(30) - left(240)).abs() < 1e-4 && left(60) < 0.1);
        assert_eq!(way(0.0), 0.0);
    }
}
