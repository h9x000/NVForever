//! The air between the eye and the surfaces while path tracing acts [design]: how much dust or mist the
//! place has, the daylight its windows throw in, and the passes (nvf_pathtrace::fog) that find the light
//! in it, laid over the picture by the composite.
//!
//! **How much** is the place's: indoors by the cell's own fog, read as how dusty the room is and never
//! for its colour (the light that reaches the air gives it one); outdoors by the hour and the weather,
//! most with the sun low, more on the Strip, and densest at the ground. In a room ten metres hide a few
//! per cent: dust, not haze.
//!
//! **Windows.** No sun stands outside an interior; the game paints its shafts as additive cards whose
//! colour follows the daylight. Their fit (nvf_assets::room_rays) says where the light comes in and which
//! way: the air is lit by that ([`Window`]), and the cards are drawn at [`PAINTED`] of their brightness.

use bevy::core_pipeline::{core_3d::NvfSurfaceBuffer, prepass::ViewPrepassTextures, Core3d};
use bevy::ecs::system::SystemParam;
use bevy::math::Affine3A;
use bevy::prelude::*;
use bevy::render::{
    diagnostic::RecordDiagnostics,
    renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
    Extract, ExtractSchedule, RenderApp,
};
use fnv_world::lighting::CellLighting;
use nvf_assets::room_rays::{ray_shapes, RayBeam};
use nvf_pathtrace::fog::{Air, Fog, Medium, Shaft, MOST_SHAFTS};
use nvf_pathtrace::trace::Traced;
use std::collections::HashMap;

use super::frame::{surfaces, Frame, Work};
use super::scene::{SceneBindings, SceneEmitters, SceneOrigin};
use super::settings::tuned;
use super::trace::Kernels;
use super::PtPass;

/// The share of their brightness the painted beams keep.
const PAINTED: f32 = 0.25;

/// What a unit of the way takes from a ray in a clean room, and in the dustiest.
const CLEAN_ROOM: f32 = 4.3e-5;
const DUSTY_ROOM: f32 = 4.3e-4;
/// How much of a cell's own fog is taken for dust: the authored one also hides what the game does not
/// draw.
const ROOM_SHARE: f32 = 0.3;
/// Ten metres, over which a room's fog is asked.
const ROOM_WAY: f32 = 700.0;

/// Outdoors, at the ground: at noon (the street clear, the far hills soft), with the sun low (what
/// stands 100 m off half hidden), at night; on the Strip at night; and how many times more under rain
/// or an overcast sky.
const DAY: f32 = 8.0e-6;
const LOW_SUN: f32 = 7.0e-5;
const NIGHT: f32 = 8.0e-6;
const STRIP: f32 = 2.0e-5;
const RAIN: f32 = 3.0;
const CLOUDY: f32 = 1.5;
/// How far up it thins by e, and how high above it the eye is taken to be.
const HEIGHT: f32 = 1500.0;
const EYE: f32 = 120.0;
/// Seconds in which the height it lies at follows the eye: a jump or a stair moves nothing.
const FOLLOWS: f32 = 4.0;

/// Henyey and Greenstein's g outdoors and in a room, and the even share beside it: bright and warm toward
/// the light, nearly clear away from it.
const FORWARD: f32 = 0.76;
const FORWARD_INDOORS: f32 = 0.5;
const EVEN: f32 = 0.15;

/// The share taken of what comes from every side, in a room and outdoors: the glowing windows are lit up
/// for the rays (materials.rs `GLOW`), and all of it would lie over a room as an even veil.
const ROOM_LIGHT: f32 = 0.2;
const SKY_LIGHT: f32 = 0.6;

/// The irradiance of a window's daylight in its opening, for a daylight colour of 1.
const WINDOW: f32 = 3.0;

/// A placed shape of the kind windows' beams are painted with: unlit and driven by an outside source.
#[derive(Component, Debug)]
pub(crate) struct Window {
    xemi: u32,
    path: String,
    block: u32,
    placed: Affine3A,
}

impl Window {
    pub(crate) fn new(xemi: u32, path: &str, block: u32, placed: Affine3A) -> Window {
        Window { xemi, path: path.to_owned(), block, placed }
    }
}

/// The shafts of a [`Window`], world space, lit by a daylight of 1.
#[derive(Component, Debug)]
struct Shafts {
    xemi: u32,
    shafts: Vec<Shaft>,
}

/// A fitted beam as it stands in the world; none where its placement flattens it.
fn placed(beam: &RayBeam, at: &Affine3A) -> Option<Shaft> {
    let turned = |v: Vec3| at.transform_vector3(v);
    let (axis, u, v) = (turned(beam.axis), turned(beam.u), turned(beam.v));
    let (along, wide, high) = (axis.length(), u.length(), v.length());
    if !(along.min(wide).min(high) > 1e-4 && along.max(wide).max(high).is_finite()) {
        return None;
    }
    let half = |[a, b]: [f32; 2]| [a * wide, b * high];
    Some(Shaft {
        a: at.transform_point3(beam.a).to_array(),
        axis: (axis / along).to_array(),
        length: beam.length * along,
        u: (u / wide).to_array(),
        v: (v / high).to_array(),
        half_a: half(beam.half_a),
        half_b: half(beam.half_b),
        lean: [beam.lean[0] * along / wide, beam.lean[1] * along / high],
        light: [1.0; 3],
    })
}

/// A new window's shafts, its model read once.
fn fit(mut commands: Commands, data: Option<Res<nvf_assets::GameData>>, added: Query<(Entity, &Window), Added<Window>>, mut models: Local<HashMap<String, Vec<nvf_assets::room_rays::RayShape>>>) {
    let Some(data) = data else { return };
    for (entity, window) in &added {
        let shapes = models.entry(window.path.clone()).or_insert_with(|| ray_shapes(&data, &window.path));
        let Some(shape) = shapes.iter().find(|s| s.block == window.block) else { continue };
        let Ok(beam) = shape.beam else { continue };
        if !beam.is_long() {
            continue;
        }
        let beams = if shape.shafts.is_empty() { std::slice::from_ref(&beam) } else { &shape.shafts };
        let shafts: Vec<Shaft> = beams.iter().filter_map(|b| placed(b, &window.placed)).collect();
        debug!("path tracing: {} block {}: {} shafts of daylight", window.path, window.block, shafts.len());
        commands.entity(entity).insert(Shafts { xemi: window.xemi, shafts });
    }
}

/// The dust of a room by its cell's fog.
fn room(l: CellLighting) -> f32 {
    if !crate::sky::interior_fog_active(l) {
        return CLEAN_ROOM * 2.0;
    }
    let near = l.fog_near.max(0.0);
    let depth = ((ROOM_WAY - near) / (l.fog_far - near)).clamp(0.0, 1.0);
    let hidden = depth.powf(crate::fog::interior_power(l.fog_power)).min(0.95);
    (-(1.0 - hidden).ln() / ROOM_WAY * ROOM_SHARE).clamp(CLEAN_ROOM, DUSTY_ROOM)
}

/// The outdoors' by the weights of day, dusk and night, the weather's flags (fnv_world::sky
/// `Weather::classification`: 2 cloudy, 4 rainy) and whether it is the Strip.
fn outdoors([day, dusk, night]: [f32; 3], classification: u8, strip: bool) -> f32 {
    let clear = tuned("air-noon", DAY) * day + tuned("air-low-sun", LOW_SUN) * dusk + tuned("air-night", NIGHT) * night;
    let weather = if classification & 4 != 0 { RAIN } else if classification & 2 != 0 { CLOUDY } else { 1.0 };
    let city = if strip { tuned("air-strip", STRIP) * (dusk * 0.5 + night) } else { 0.0 };
    clear * weather + city
}

/// What the air keeps from frame to frame: how far the wind carried it, and the height it lies at.
#[derive(Default)]
struct Kept {
    drift: Vec3,
    ground: f32,
}

/// The frame's air, in world space.
#[derive(Resource, Clone, Debug, Default)]
struct Seen {
    medium: Option<Medium>,
    shafts: Vec<Shaft>,
    /// Worldspace, or an interior: another one starts anew.
    place: u32,
}

#[derive(SystemParam)]
struct Place<'w, 's> {
    camera: Query<'w, 's, &'static GlobalTransform, crate::fly::WorldCamera>,
    sky: Option<Res<'w, crate::sky::SkyState>>,
    world: Option<Res<'w, crate::world::WorldData>>,
    emittance: Option<Res<'w, crate::emittance::EmittanceState>>,
    windows: Query<'w, 's, (&'static Shafts, &'static InheritedVisibility)>,
    time: Res<'w, Time>,
}

impl Place<'_, '_> {
    fn seen(&self, kept: &mut Kept) -> Option<Seen> {
        let sky = self.sky.as_deref()?;
        let eye = self.camera.single().ok()?.translation();
        let feet = eye.y - EYE;
        let step = (self.time.delta_secs() / FOLLOWS).clamp(0.0, 1.0);
        // A new place, or far off: at once.
        kept.ground = if (feet - kept.ground).abs() > HEIGHT { feet } else { kept.ground + (feet - kept.ground) * step };
        let amount = tuned("air", 1.0);
        if amount <= 0.0 {
            return None;
        }
        let common = Medium { albedo: 0.95, share: 0.08, quick_share: 0.25, candidates: 12, wisps: tuned("air-wisps", 0.6), even: tuned("air-even", EVEN), height: 0.0, ground: 0.0, ..NO_AIR };
        let (medium, place, wind) = if let Some(cell) = sky.interior {
            let extinction = room(cell) * tuned("air-indoors", 1.0) * amount;
            (Medium { end: 4000.0, thins: 4000.0, near: 300.0, extinction, phase: tuned("air-forward-indoors", FORWARD_INDOORS), room: tuned("air-room", ROOM_LIGHT), ..common }, 0, Vec3::new(2.0, -0.7, 1.3))
        } else {
            let (day, dusk, night) = crate::tone_presets::day_sunset_night_weights(sky.sun_elevation());
            let world = self.world.as_deref();
            let strip = world.and_then(|w| w.index.worldspaces.get(&w.world)?.edid.as_deref()).is_some_and(|e| e.to_ascii_lowercase().contains("strip"));
            let extinction = outdoors([day, dusk, night], sky.weather.classification, strip) * amount;
            let wind = crate::tree::wind_vector(sky);
            let medium = Medium { end: 12_000.0, thins: 9000.0, near: 600.0, extinction, phase: tuned("air-forward", FORWARD).min(0.95), height: HEIGHT, ground: kept.ground, room: tuned("air-sky", SKY_LIGHT), ..common };
            (medium, world.map_or(1, |w| w.world.max(1)), wind.truncate() * (10.0 + 90.0 * wind.w))
        };
        // The noise repeats nowhere near: a session's drift stays small enough for its lattice.
        kept.drift -= wind * self.time.delta_secs();
        let mut shafts: Vec<Shaft> = Vec::new();
        if let (true, Some(emittance)) = (sky.interior.is_some(), self.emittance.as_deref()) {
            let gain = tuned("air-window", WINDOW);
            for (window, _) in self.windows.iter().filter(|(_, shown)| shown.get()) {
                let Some(day) = emittance.daylight(sky, window.xemi) else { continue };
                let light = [day.red, day.green, day.blue].map(|v| v * gain);
                if light.iter().any(|v| *v > 1e-3) {
                    shafts.extend(window.shafts.iter().map(|s| Shaft { light, ..*s }));
                }
            }
            if shafts.len() > MOST_SHAFTS {
                let far = |s: &Shaft| Vec3::from(s.a).distance_squared(eye);
                shafts.sort_by(|a, b| far(a).total_cmp(&far(b)));
                shafts.truncate(MOST_SHAFTS);
            }
        }
        Some(Seen { medium: Some(Medium { drift: kept.drift.to_array(), ..medium }), shafts, place })
    }
}

const NO_AIR: Medium =
    Medium { end: 0.0, thins: 0.0, near: 1.0, albedo: 0.0, extinction: 0.0, phase: 0.0, height: 0.0, ground: 0.0, wisps: 0.0, even: 0.0, room: 0.0, drift: [0.0; 3], share: 1.0, quick_share: 1.0, candidates: 0 };

fn extract(mut seen: ResMut<Seen>, mut kept: Local<Kept>, place: Extract<Place>, mut said: Local<Option<(u32, i32, usize)>>) {
    *seen = place.seen(&mut kept).unwrap_or_default();
    let Some(medium) = seen.medium else { return };
    // Again when the place, its windows or the amount (by a quarter) is another one.
    let key = (seen.place, (medium.extinction.max(1e-9).log2() * 4.0).round() as i32, seen.shafts.len());
    if *said != Some(key) {
        *said = Some(key);
        info!("path tracing: the air takes {:.1} % over ten metres, {} shafts of daylight", (1.0 - (-medium.extinction * ROOM_WAY).exp()) * 100.0, seen.shafts.len());
    }
}

/// Render world: the grid, while there is air, and the frame it holds.
#[derive(Resource, Default)]
pub(super) struct AirWork {
    fog: Option<Fog>,
    of: Option<(u32, u32)>,
}

impl AirWork {
    /// Frame `number`'s air.
    pub(super) fn air(&self, number: u32) -> Option<&Air> {
        self.fog.as_ref().filter(|_| self.of.is_some_and(|(n, _)| n == number)).map(Fog::air)
    }
}

#[allow(clippy::too_many_arguments)]
fn record(
    view: ViewQuery<(Entity, &NvfSurfaceBuffer, &ViewPrepassTextures)>,
    frame: Option<Res<Frame>>,
    (bindings, emitters): (Option<Res<SceneBindings>>, Option<Res<SceneEmitters>>),
    (kernels, work, seen, origin): (Res<Kernels>, Res<Work>, Res<Seen>, Res<SceneOrigin>),
    mut air: ResMut<AirWork>,
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    mut ctx: RenderContext,
) {
    let (entity, buffer, prepass) = view.into_inner();
    let Some(frame) = frame.filter(|f| f.view == entity && f.traced) else { return };
    let Some(medium) = seen.medium else {
        *air = AirWork::default();
        return;
    };
    let (Some(bindings), Some(emitters), Some(fogger), Some(tracer), Some(no_motion)) = (bindings, emitters, kernels.fogger(), kernels.tracer(), work.no_motion()) else { return };
    let Some(surfaces) = surfaces(buffer, prepass, &no_motion) else { return };
    let device = device.wgpu_device();
    let AirWork { fog, of } = &mut *air;
    let fog = fog.get_or_insert_with(|| Fog::new(device));
    let goes_on = !frame.reset && *of == Some((frame.number.wrapping_sub(1), seen.place));
    let shafts: Vec<Shaft> = seen.shafts.iter().map(|s| Shaft { a: (Vec3::from(s.a) - origin.0).to_array(), ..*s }).collect();
    let medium = Medium { ground: medium.ground - origin.0.y, ..medium };
    fog.write(&queue, &medium, &shafts, !goes_on);
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "nvf_path_fog");
    fogger.record(device, ctx.command_encoder(), &frame.uniform, surfaces.depth, Traced { groups: [&bindings.scene, &bindings.arrays], listed: &emitters.0 }, tracer.aim(), fog);
    span.end(ctx.command_encoder());
    *of = Some((frame.number, seen.place));
}

/// The painted beams, dimmed for as long as path tracing may act (models are read once).
pub(super) fn dim_painted(on: bool) {
    let share = if on && tuned("air", 1.0) > 0.0 { tuned("air-cards", PAINTED) } else { 1.0 };
    nvf_assets::room_rays::set_painted_beams(share);
}

pub(super) fn build(app: &mut App) {
    dim_painted(true);
    app.add_systems(Update, fit.run_if(super::on));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<Seen>()
        .init_resource::<AirWork>()
        .add_systems(ExtractSchedule, extract.run_if(super::on))
        .add_systems(Core3d, record.after(super::trace::record).in_set(PtPass::Trace));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(near: f32, far: f32) -> CellLighting {
        CellLighting { fog_near: near, fog_far: far, fog_power: 1.0, ..default() }
    }

    #[test]
    fn a_room_is_dusty_by_its_fog_and_never_hazy() {
        let hidden = |e: f32| 1.0 - (-e * ROOM_WAY).exp();
        let (clean, thick) = (room(cell(1000.0, 8000.0)), room(cell(0.0, 1200.0)));
        assert!(clean < thick, "{clean} {thick}");
        for l in [cell(0.0, 0.0), cell(0.0, 3000.0), cell(-500.0, 600.0), cell(1000.0, 8000.0)] {
            assert!((0.029..0.27).contains(&hidden(room(l))), "{l:?}: {}", hidden(room(l)));
        }
    }

    #[test]
    fn a_shaft_stands_where_its_cards_are_placed() {
        let beam = RayBeam { a: Vec3::new(1.0, 0.0, 0.0), axis: Vec3::Z, length: 100.0, u: Vec3::X, v: Vec3::Y, half_a: [10.0, 20.0], half_b: [12.0, 24.0], lean: [0.5, 0.0], share: 1.0 };
        let at = Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), Quat::from_rotation_y(std::f32::consts::FRAC_PI_2), Vec3::new(0.0, 5.0, 0.0));
        let s = placed(&beam, &at).expect("a shaft");
        assert!((Vec3::from(s.axis) - Vec3::X).length() < 1e-5 && (Vec3::from(s.a) - Vec3::new(0.0, 5.0, -2.0)).length() < 1e-4, "{s:?}");
        assert!((s.length - 200.0).abs() < 1e-3 && (s.half_b[1] - 48.0).abs() < 1e-3 && (s.lean[0] - 0.5).abs() < 1e-5, "{s:?}");
        assert!(placed(&beam, &Affine3A::from_scale(Vec3::ZERO)).is_none());
    }
}
