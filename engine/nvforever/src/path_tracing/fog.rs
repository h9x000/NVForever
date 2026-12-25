//! The air between the eye and the surfaces while path tracing acts [design]: how much dust or mist the
//! place has, the daylight its windows throw in, and the passes (nvf_pathtrace::fog) that find the light
//! in it, laid over the picture by the composite.
//!
//! **How much** is the place's: indoors by the cell's own fog, read as how dusty the room is and never
//! for its colour (the light that reaches the air gives it one); outdoors by the hour and the weather,
//! most with the sun low, more on the Strip, and densest at the ground. In a room ten metres hide a few
//! per cent: dust, not haze.
//!
//! **Dust** lies in it outdoors, by the weather's wind and fog, patchy and thickest at the ground, and
//! drifts with the wind; pale tan, lit by the same light. Desert haze (haze.rs) stays the veil beyond the
//! grid; within it the dust is less by what that row draws there.
//!
//! **Windows.** No sun stands outside an interior; the game paints its shafts as additive cards whose
//! colour follows the daylight. Their fit (nvf_assets::room_rays) says where the light comes in and which
//! way: the air is lit by that ([`Window`]). Of the beams in the interiors 2,177 follow the daylight, each at
//! a window or an opening; the 1,381 that follow a lamp's colour are left to that lamp's own light in the air
//! (path_tracing/lamp_source.rs says which lamps are real), and 295 follow nothing [observed: FalloutNV.esm].
//!
//! No painted light is drawn, beam, glow or halo ([`PAINTED`], `nvf_assets::room_rays::PaintedLight`), for as
//! long as path tracing acts.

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
use nvf_assets::room_rays::{painted_share, ray_shapes, set_painted_share, PaintedLight, RayBeam};
use nvf_assets::NifMaterial;
use nvf_pathtrace::fog::{Air, Fog, Medium, Shaft, MOST_SHAFTS};
use std::collections::HashMap;

use super::frame::{surfaces, Frame, Work};
use super::scene::{SceneBindings, SceneEmitters, SceneOrigin};
use super::settings::tuned;
use super::trace::Kernels;
use super::PtPass;

/// The share of their brightness the painted beams, glows and halos keep.
pub(super) const PAINTED: f32 = 0.0;

/// What a unit of the way takes from a ray in a clean room, and in the dustiest.
const CLEAN_ROOM: f32 = 2.9e-5;
const DUSTY_ROOM: f32 = 2.9e-4;
/// How much of a cell's own fog is taken for dust: the authored one also hides what the game does not
/// draw.
const ROOM_SHARE: f32 = 0.2;
/// Ten metres, over which a room's fog is asked.
const ROOM_WAY: f32 = 700.0;

/// Outdoors, at the ground: at noon (the street clear, the far hills soft), with the sun low (what
/// stands 100 m off a third hidden), at night; on the Strip at night; and how many times more under rain
/// or an overcast sky.
pub(super) const DAY: f32 = 6.0e-6;
pub(super) const LOW_SUN: f32 = 5.2e-5;
pub(super) const NIGHT: f32 = 6.0e-6;
pub(super) const STRIP: f32 = 7.5e-6;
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
pub(super) const EVEN: f32 = 0.15;
/// How bright smoke and dust are drawn, against a white puff in the light there [design]: at 1 the game's
/// thin smoke is hardly seen.
pub(super) const SMOKE: f32 = 2.0;

/// The share taken of what comes from every side, in a room and outdoors: the glowing windows are lit up
/// for the rays (materials.rs `GLOW`), and all of it would lie over a room as an even veil.
pub(super) const ROOM_LIGHT: f32 = 0.2;
pub(super) const SKY_LIGHT: f32 = 0.6;

/// Desert dust, at the ground: by day under the game's usual wind, the share of it at night, how many
/// times more in a weather whose own fog stands near (a dust storm, haze), and in a room, as a share of
/// what the room has: enough to show in a shaft.
const DUST: f32 = 1.05e-5;
const DUST_NIGHT: f32 = 0.35;
pub(super) const DUST_STORM: f32 = 6.0;
const DUST_INDOORS: f32 = 0.35;
/// The height over which it thins by e, and how patchy it lies.
pub(super) const DUST_HEIGHT: f32 = 700.0;
pub(super) const DUST_PATCHES: f32 = 0.8;
/// Pale tan: the share of the light met that it scatters on.
const DUST_ALBEDO: [f32; 3] = [0.95, 0.88, 0.76];

/// The irradiance of a window's daylight in its opening, for a daylight colour of 1. Chosen in the saloon and
/// Doc Mitchell's house at noon with the air at three quarters: seen against the dark, the seats behind it
/// clear [design].
pub(super) const WINDOW: f32 = 20.0;

/// A placed shape of the kind windows' beams are painted with: unlit and driven by an outside source.
#[derive(Component, Debug)]
pub(crate) struct Window {
    xemi: u32,
    path: String,
    block: u32,
}

impl Window {
    pub(crate) fn new(xemi: u32, path: &str, block: u32) -> Window {
        Window { xemi, path: path.to_owned(), block }
    }
}

/// The shafts of a [`Window`], in the shape's own space.
#[derive(Component, Debug)]
struct Shafts {
    xemi: u32,
    beams: Vec<RayBeam>,
}

impl Shafts {
    /// Where they stand, lit by a daylight of 1. Asked each frame: a cell's shapes are placed in their cell,
    /// and it in the world.
    fn stand(&self, at: &GlobalTransform) -> impl Iterator<Item = Shaft> + use<'_> {
        let at = at.affine();
        self.beams.iter().filter_map(move |b| placed(b, &at))
    }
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
        if !beam.is_shaft() {
            continue;
        }
        let beams = if shape.shafts.is_empty() { std::slice::from_ref(&beam) } else { &shape.shafts };
        debug!("path tracing: {} block {}: {} shafts of daylight", window.path, window.block, beams.len());
        commands.entity(entity).insert(Shafts { xemi: window.xemi, beams: beams.to_vec() });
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

/// The desert's dust: more with the wind (`wind` a share of the strongest, the game's usual 50 of 255) and
/// where the weather's own fog leaves no room for haze (`clear`, haze.rs `weight`: 1 clear, 0 a storm).
/// What the row Desert haze puts in the same air (`haze`, a unit, reaching past the grid) is counted in.
fn dust([day, dusk, night]: [f32; 3], wind: f32, clear: f32, haze: f32) -> f32 {
    let usual = crate::haze::WIND_NORMAL / 255.0;
    let blown = 0.4 + 0.6 * (wind / usual).clamp(0.0, 4.0);
    let storm = 1.0 + (tuned("dust-storm", DUST_STORM) - 1.0) * (1.0 - clear.clamp(0.0, 1.0));
    (DUST * tuned("dust", 1.0) * (day + dusk + DUST_NIGHT * night) * blown * storm - haze.max(0.0)).max(0.0)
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
    windows: Query<'w, 's, (&'static Shafts, &'static InheritedVisibility, &'static GlobalTransform)>,
    fog: Query<'w, 's, &'static bevy::pbr::DistanceFog, crate::fly::WorldCamera>,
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
        let common = Medium { albedo: 0.95, share: 0.08, quick_share: 0.25, candidates: 12, wisps: tuned("air-wisps", 0.6), even: tuned("air-even", EVEN), dust_albedo: DUST_ALBEDO, patches: tuned("dust-patches", DUST_PATCHES).min(1.0), height: 0.0, ground: 0.0, smoke: tuned("smoke", SMOKE), ..NO_AIR };
        let (medium, place, wind) = if let Some(cell) = sky.interior {
            let extinction = room(cell) * tuned("air-indoors", 1.0) * amount;
            // A clean room has none.
            let dust = if extinction > 1.5 * CLEAN_ROOM * amount { extinction * DUST_INDOORS * tuned("dust", 1.0) } else { 0.0 };
            (Medium { end: 4000.0, thins: 4000.0, near: 300.0, extinction, phase: tuned("air-forward-indoors", FORWARD_INDOORS), room: tuned("air-room", ROOM_LIGHT), dust, ..common }, 0, Vec3::new(2.0, -0.7, 1.3))
        } else {
            let (day, dusk, night) = crate::tone_presets::day_sunset_night_weights(sky.sun_elevation());
            let world = self.world.as_deref();
            let strip = world.and_then(|w| w.index.worldspaces.get(&w.world)?.edid.as_deref()).is_some_and(|e| e.to_ascii_lowercase().contains("strip"));
            let extinction = outdoors([day, dusk, night], sky.weather.classification, strip) * amount;
            let wind = crate::tree::wind_vector(sky);
            let (range, power) = crate::fog::weather_parts(sky);
            let clear = range.map_or(1.0, |(near, far, _)| crate::haze::weight(near, far, power, 1.0));
            let haze = self.fog.single().map_or(0.0, crate::haze::drawn_density);
            let medium = Medium { end: 12_000.0, thins: 9000.0, near: 600.0, extinction, phase: tuned("air-forward", FORWARD).min(0.95), height: HEIGHT, ground: kept.ground, room: tuned("air-sky", SKY_LIGHT), dust: dust([day, dusk, night], wind.w, clear, haze) * amount, dust_height: tuned("dust-height", DUST_HEIGHT), ..common };
            (medium, world.map_or(1, |w| w.world.max(1)), wind.truncate() * (10.0 + 90.0 * wind.w))
        };
        // The noise repeats nowhere near: a session's drift stays small enough for its lattice.
        kept.drift -= wind * self.time.delta_secs();
        let mut shafts: Vec<Shaft> = Vec::new();
        if let (true, Some(emittance)) = (sky.interior.is_some(), self.emittance.as_deref()) {
            let gain = tuned("air-window", WINDOW);
            for (window, _, at) in self.windows.iter().filter(|(_, shown, _)| shown.get()) {
                let Some(day) = emittance.daylight(sky, window.xemi) else { continue };
                let light = [day.red, day.green, day.blue].map(|v| v * gain);
                if light.iter().any(|v| *v > 1e-3) {
                    shafts.extend(window.stand(at).map(|s| Shaft { light, ..s }));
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
    Medium { end: 0.0, thins: 0.0, near: 1.0, albedo: 0.0, extinction: 0.0, phase: 0.0, height: 0.0, ground: 0.0, wisps: 0.0, smoke: 0.0, even: 0.0, room: 0.0, dust: 0.0, dust_height: 0.0, patches: 0.0, dust_albedo: [0.0; 3], drift: [0.0; 3], share: 1.0, quick_share: 1.0, candidates: 0 };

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
    /// The grid as it stands and the mean light in its cells: this frame's once that is recorded.
    pub(super) fn held(&self) -> Option<(&Air, &wgpu::TextureView)> {
        self.fog.as_ref().map(|fog| (fog.air(), fog.mean_next()))
    }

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
    fogger.record(device, ctx.command_encoder(), &frame.uniform, surfaces.depth, [&bindings.scene, &bindings.arrays, &tracer.aim().group(device, &emitters.0)], fog);
    span.end(ctx.command_encoder());
    *of = Some((frame.number, seen.place));
}

/// The share of the sun's painted glare that stays on the sky and the clouds.
pub(crate) fn sun_glare() -> f32 {
    if tuned("air", 1.0) > 0.0 { tuned("sun-glare", 0.0) } else { 1.0 }
}

/// The share each kind of painted light is drawn with now.
fn painted_shares() -> [f32; PaintedLight::ALL.len()] {
    let acts = super::on() && tuned("air", 1.0) > 0.0;
    PaintedLight::ALL.map(|kind| match kind {
        _ if !acts => 1.0,
        PaintedLight::Beam => tuned("air-cards", PAINTED).min(1.0),
        PaintedLight::Glow | PaintedLight::Halo => tuned("air-halos", PAINTED).min(1.0),
    })
}

fn set_painted_shares(shares: [f32; PaintedLight::ALL.len()]) {
    for (kind, share) in PaintedLight::ALL.into_iter().zip(shares) {
        set_painted_share(kind, share);
    }
}

/// Keep the painted light at its share: all of it when one changes, else what has just been made (a
/// model read while it changed). The copies an outside source colours are emittance.rs's to write.
fn paint(mut materials: ResMut<Assets<NifMaterial>>, mut added: MessageReader<AssetEvent<NifMaterial>>, emittance: Option<ResMut<crate::emittance::EmittanceState>>) {
    let shares = painted_shares();
    let new: Vec<AssetId<NifMaterial>> = added.read().filter_map(|e| if let AssetEvent::Added { id } = e { Some(*id) } else { None }).collect();
    let changed = PaintedLight::ALL.map(painted_share) != shares.map(Some);
    if !changed && new.is_empty() {
        return;
    }
    set_painted_shares(shares);
    let looked: Vec<AssetId<NifMaterial>> = if changed { materials.ids().collect() } else { new };
    let other: Vec<_> = looked
        .into_iter()
        .filter_map(|id| Some((id, materials.get(id)?)))
        .filter_map(|(id, m)| Some((id, m.extension.painted?.color(LinearRgba::WHITE), m.base.base_color)))
        .filter(|(id, want, now)| want != now && !emittance.as_ref().is_some_and(|e| e.drives(*id)))
        .collect();
    for (id, want, _) in other {
        if let Some(mut m) = materials.get_mut(id) {
            m.base.base_color = want;
        }
    }
    if changed {
        if let Some(mut emittance) = emittance {
            emittance.again();
        }
    }
}

pub(super) fn build(app: &mut App) {
    set_painted_shares(painted_shares());
    app.add_systems(Update, (fit.run_if(super::kept), paint.run_if(super::asked).before(crate::emittance::update_emittance)));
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
            assert!((0.02..0.19).contains(&hidden(room(l))), "{l:?}: {}", hidden(room(l)));
        }
    }

    #[test]
    fn the_wind_and_a_storm_raise_dust_and_desert_haze_is_not_counted_twice() {
        let (noon, usual) = ([1.0, 0.0, 0.0], crate::haze::WIND_NORMAL / 255.0);
        let calm = dust(noon, 0.0, 1.0, 0.0);
        let day = dust(noon, usual, 1.0, 0.0);
        assert!(calm > 0.0 && calm < day && day < dust(noon, 3.0 * usual, 1.0, 0.0));
        assert!(dust(noon, usual, 0.0, 0.0) > 4.0 * day, "a storm");
        assert!(dust([0.0, 0.0, 1.0], usual, 1.0, 0.0) < 0.5 * day, "night");
        assert!((day - dust(noon, usual, 1.0, 0.4 * day) - 0.4 * day).abs() < 1e-9);
        assert_eq!(dust(noon, usual, 1.0, 2.0 * day), 0.0);
    }

    #[test]
    fn a_shaft_stands_where_its_cards_are_placed() {
        let beam = RayBeam { a: Vec3::new(1.0, 0.0, 0.0), axis: Vec3::Z, length: 100.0, u: Vec3::X, v: Vec3::Y, half_a: [10.0, 20.0], half_b: [12.0, 24.0], lean: [0.5, 0.0], share: 1.0 };
        let at = Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), Quat::from_rotation_y(std::f32::consts::FRAC_PI_2), Vec3::new(0.0, 5.0, 0.0));
        let s = placed(&beam, &at).expect("a shaft");
        assert!((Vec3::from(s.axis) - Vec3::X).length() < 1e-5 && (Vec3::from(s.a) - Vec3::new(0.0, 5.0, -2.0)).length() < 1e-4, "{s:?}");
        assert!((s.length - 200.0).abs() < 1e-3 && (s.half_b[1] - 48.0).abs() < 1e-3 && (s.lean[0] - 0.5).abs() < 1e-5, "{s:?}");
        assert!(placed(&beam, &Affine3A::from_scale(Vec3::ZERO)).is_none());
        // In the world, not in its cell.
        let cell = GlobalTransform::from(Transform::from_xyz(4096.0, 0.0, -8192.0));
        let window = Shafts { xemi: 0, beams: vec![beam] };
        let there = window.stand(&cell.mul_transform(Transform::from_matrix(Mat4::from(at)))).next().expect("a shaft");
        assert!((Vec3::from(there.a) - Vec3::from(s.a)).distance(Vec3::new(4096.0, 0.0, -8192.0)) < 0.01);
    }
}
