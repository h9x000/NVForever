//! The air between the eye and the surfaces while path tracing acts [design]: how much dust or mist the
//! place has, the daylight its windows throw in, and the passes (nvf_pathtrace::fog) that find the light
//! in it, laid over the picture by the composite.
//!
//! **How much** is the place's: indoors the cell's own fog, by the thickness the game gives it ([`room_fog`]) and
//! in its colour (lights.rs `indoor_air`), once: none of it is laid over the picture beside, and a room without
//! one has clear air; outdoors by the hour and the weather, most with the sun low, more on the Strip, and
//! densest at the ground.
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
use fnv_world::sky::smoothstep;
use nvf_assets::room_rays::{painted_share, ray_shapes, set_painted_share, PaintedLight, RayBeam};
use nvf_assets::NifMaterial;
use nvf_pathtrace::fog::{Air, Bank, Fog, Medium, Shaft, Shafts as SunShafts, Windows, MOST_SHAFTS};
use std::collections::HashMap;

use super::frame::{surfaces, Frame, Work};
use super::scene::{SceneBindings, SceneEmitters, SceneOrigin};
use super::settings::tuned;
use super::trace::Kernels;
use super::PtPass;

/// The share of their brightness the painted beams, glows and halos keep.
pub(super) const PAINTED: f32 = 0.0;

/// How much of the game's own fog a room has, 1: as thick as there [design, against the original in eight rooms; the owner:
/// heavy and in its own colour]: near the eye it is clear, unlike there, so it makes up for that further off.
pub(super) const FOG: f32 = 1.8;
/// The optical depth of a room's fog from its near to its far: the game's hides half of what stands midway between
/// them, and so does this much (ln 4), which has no wall of fog at the end.
const ROOM_DEPTH: f32 = 1.386_294_4;
/// How much of the lamps' and the windows' light it scatters on: at 0.95 a lamp's glow hid the fog's own colour.
const ROOM_SCATTERS: f32 = 0.5;
/// How much of the fog's hue the dust in it takes, or the lamps' light on it is white in a green fog.
const ROOM_DUST_TINT: f32 = 0.7;
/// How far a room's fog is followed at least, and at most.
const ROOM_END: (f32, f32) = (4000.0, 10_000.0);
/// Ten metres, for the log.
const ROOM_WAY: f32 = 700.0;

/// Outdoors, at the ground: at noon (the street clear, the far hills soft), with the sun low (what
/// stands 100 m off a third hidden), at night; on the Strip at night; and how many times more under rain
/// or an overcast sky.
pub(super) const DAY: f32 = 6.0e-6;
pub(super) const LOW_SUN: f32 = 5.2e-5;
pub(super) const NIGHT: f32 = 6.0e-6;
pub(super) const STRIP: f32 = 7.5e-6;
/// How far the air's light is followed outdoors, and from where on it thins out by day.
pub(super) const REACH: f32 = 30_000.0;
const THINS: f32 = 6000.0;
/// Round these heights of the sun, degrees, the low sun's air goes over to the night's [design]: it is there for
/// the light in it, and with the sun gone it only hides the evening's sky behind a brown veil.
const SETTLES: (f32, f32) = (-3.0, 3.0);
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
/// In a room it is no brighter than this many times what the game paints it, and thin smoke keeps this share of its opacity
/// [design, the owner's eye: the fog of the room is seen, its smoke hardly].
const SMOKE_ROOM_LIGHT: f32 = 1.0;
pub(super) const SMOKE_ROOM: f32 = 0.6;

/// The share taken of what comes from every side, in a room and outdoors: the glowing windows are lit up
/// for the rays (materials.rs `GLOW`), and all of it would lie over a room as an even veil.
pub(super) const ROOM_LIGHT: f32 = 0.2;
pub(super) const SKY_LIGHT: f32 = 0.6;
/// The share of the sky's at night [design]: the sky behind has its own light already, and in front of it the air's
/// lifts the black to grey: 5 of 255 overhead and 11 at the horizon, 1 and 2 without [observed: Goodsprings and
/// Novac, 01:00]. Lamps and signs keep all of theirs.
const NIGHT_SKY_LIGHT: f32 = 0.0;
/// And of that with a low sun: the less, the darker the shadows in the air and the clearer the rays between them.
const LOW_SKY_LIGHT: f32 = 0.33;

/// How many times brighter the air is in the low sun's light than it would be, with no more of it to hide what is
/// behind [design, by eye]: the sky's glow round the sun lies behind every shadow in the air, and at 1 the rays
/// between them are hardly seen.
pub(super) const RAYS: f32 = 1.8;
/// How much of all fog and dust there is, how much dust in a room's, and how much dust anywhere [design: the owner's eye].
pub(super) const AIR: f32 = 1.4;
pub(super) const AIR_INDOORS: f32 = 2.5;
pub(super) const DUSTY: f32 = 1.4;
/// How much the sun's and the moon's shafts stand out from the air about them [design, by eye], 0: by the shadows alone.
/// A post's shadow is a tenth of the way one looks along, and as much darker it is not seen.
pub(super) const SHAFTS: f32 = 1.0;
/// That as a power; and how many times more air they are seen by where trees, roofs or hills break the light: by day,
/// with a low sun and at night. The open land has no more of it. By day the shafts stand out by the first: more air
/// greyed the trees between them.
const SHAFT_CONTRAST: [f32; 3] = [5.0, 3.0, 3.0];
const SHAFT_AIR: [f32; 3] = [0.5, 0.5, 3.0];
/// Over how far the moon's light in the air goes to a half [design]: its shafts stand among the trees at hand, and
/// from there on it only made a grey disc of a third of the sky.
const MOON_HALVES: f32 = 1200.0;
/// How bright its light in the air is beside the real [design, by eye]: with all of it a low moon in a clear night hid the
/// hill, the sign and the petrol station behind it [observed: Goodsprings, 04:55]; with half its shafts still stand out.
const MOON_AIR: f32 = 0.5;
/// How far from the eye they are told, half as much there.
const SHAFT_NEAR: f32 = 2500.0;
/// Over how far the low sun's air thins to a half, and on from there [design]: the rays that are seen stand within some
/// thousand units, while over the whole way to the hills as much of it hid four fifths of the land under a high place.
pub(super) const LOW_HALVES: f32 = 1700.0;
/// How far onward the air throws the low sun's light, and its even share: wider than by day, or all of it lies
/// round the sun as a white glow and none is left for the rays.
const LOW_FORWARD: f32 = 0.6;
const LOW_EVEN: f32 = 0.05;

/// The least share a new frame has in the light of the air outdoors, where little moves in it: over more frames
/// than in a room (0.08), since the plain sky behind it shows every unevenness.
const OUTDOOR_SHARE: f32 = 0.04;

/// Desert dust, at the ground: by day under the game's usual wind, the share of it at night, how many
/// times more in a weather whose own fog stands near (a dust storm, haze), and in a room, as the share of
/// its fog that is dust: enough to show in a shaft. No more than [`DUST_MOST`] of it.
const DUST: f32 = 1.05e-5;
const DUST_NIGHT: f32 = 0.35;
pub(super) const DUST_STORM: f32 = 2.7;
/// A weather is a storm by the share its own fog has this far off: from the first share on, all of one at the
/// second. Not by the far fog: that of the add-ons' clear weathers ends at 40,000 to 75,000 units, the
/// Mojave's at 200,000 [observed: the Divide, Zion Canyon, Big MT], and they were as dusty as a storm.
const STORM: (f32, f32, f32) = (8000.0, 0.5, 0.85);
const DUST_INDOORS: f32 = 0.1;
const DUST_MOST: f32 = 0.5;
/// The height over which it thins by e, and how patchy it lies.
pub(super) const DUST_HEIGHT: f32 = 700.0;
pub(super) const DUST_PATCHES: f32 = 0.8;
/// Pale tan: the share of the light met that it scatters on.
const DUST_ALBEDO: [f32; 3] = [0.95, 0.88, 0.76];

/// The irradiance of a window's daylight in its opening, for a daylight colour of 1 [design: the owner's eye]: a soft
/// beam in a room with much air; at 45 the beams outshine the room.
pub(super) const WINDOW: f32 = 5.0;
/// The dust that light meets at least [design]: the saloon's. In the cleaner general store a beam as strong was
/// hardly seen, and more dust everywhere would grey the room. No more than so many times the room's own.
const BEAM_DUST: f32 = 5.4e-5;
const BEAM_MOST: f32 = 2.0;
/// The half width of a beam that shows by its light alone, and how many times more a narrower one's air gets at most
/// [design]: the less lit air a view crosses, the less it shows, and the game's cards are as bright whatever their
/// width. In a cave's cracks and a barn's boards, 10 to 30 units wide, nothing was left of them.
const BEAM_WIDE: f32 = 120.0;
const BEAM_NARROW: f32 = 5.0;
/// The share of it at night: a window's weather can keep nearly its noon's sunlight then [observed: the
/// saloon's, 23:00].
const WINDOW_NIGHT: f32 = 0.1;

/// How far a window's daylight spreads a unit of its way, and how far off a room's air begins [design]: the
/// bars of a window are seen in the air some metres into the room, the wall between two windows all the way;
/// and a thing at hand keeps its blacks, where the same dust four metres on veils them.
pub(super) const PANE_SPREAD: f32 = 0.02;
/// And on the floor and the walls, whose bars are seen for themselves: their edges are softer the farther in.
pub(super) const FLOOR_SPREAD: f32 = 0.02;
pub(super) const BEGINS: f32 = 180.0;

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

/// The daylight of a [`Window`], in the shape's own space: one beam as wide as all its cards, since what the
/// window lets in is looked up in the scene (fog.wgsl `pt_fog_panes`). `cards`: how often over they cover it, for
/// that much light they paint; no less than once, for what lies dark between them is found there too.
#[derive(Component, Debug)]
struct Shafts {
    xemi: u32,
    beam: RayBeam,
    cards: f32,
}

impl Shafts {
    /// Where it stands, lit by a daylight of 1. Asked each frame: a cell's shapes are placed in their cell,
    /// and it in the world.
    fn stand(&self, at: &GlobalTransform) -> Option<Shaft> {
        placed(&self.beam, &at.affine()).map(|s| Shaft { light: [self.cards; 3], ..s })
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
        falls: [0.0; 2],
    })
}

/// How many times more light the air of a beam gets for being narrow.
fn narrow([a, b]: [f32; 2]) -> f32 {
    (tuned("beam-wide", BEAM_WIDE) / (a * b).sqrt().max(1e-3)).clamp(1.0, tuned("beam-narrow", BEAM_NARROW).max(1.0))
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
        let area = |b: &RayBeam| b.half_a[0] * b.half_a[1];
        let cards = if shape.shafts.is_empty() { 1.0 } else { (shape.shafts.iter().map(area).sum::<f32>() / area(&beam).max(1e-3)).clamp(1.0, 2.0) };
        debug!("path tracing: {} block {}: a shaft of daylight, {:?} wide, {} long, its cards {cards:.2} times over it", window.path, window.block, beam.half_a, beam.length);
        commands.entity(entity).insert(Shafts { xemi: window.xemi, beam, cards });
    }
}

/// Where a room's own fog begins and what a unit of the way takes from there on, by its cell's; none without one.
fn room_fog(l: CellLighting) -> Option<(f32, f32)> {
    let near = l.fog_near.max(0.0);
    crate::sky::interior_fog_active(l).then(|| (near, ROOM_DEPTH * crate::fog::span_t(0.0, l.fog_far - near, 1.0)))
}

/// `albedo` with this `share` of the hue of `color`, whose strongest channel stays.
fn dyed(albedo: [f32; 3], color: [f32; 3], share: f32) -> [f32; 3] {
    let most = color[0].max(color[1]).max(color[2]);
    if most <= 0.0 {
        return albedo;
    }
    std::array::from_fn(|i| albedo[i] * (1.0 + (color[i] / most - 1.0) * share))
}

/// The share of a room's fog that stands in the traced air, 0 or 1: the rest is laid over the picture. None unless
/// path tracing acts.
pub(crate) fn room_share() -> f32 {
    if super::on() && tuned("air", AIR) > 0.0 && tuned("fog", FOG) > 0.0 { 1.0 } else { 0.0 }
}

/// The near and far of a weather's fog laid over the picture, nearer by as much more fog as the place has
/// (places.rs).
pub(crate) fn weather_range(near: f32, far: f32) -> (f32, f32) {
    match super::places::now().fog {
        1.0 => (near, far),
        more => (near / more.max(1e-3), far / more.max(1e-3)),
    }
}

/// The outdoors' by the weights of day, dusk and night, the sun's height in degrees, the weather's flags (fnv_world::sky
/// `Weather::classification`: 2 cloudy, 4 rainy) and whether it is the Strip.
fn outdoors([day, dusk, night]: [f32; 3], sun: f32, classification: u8, strip: bool) -> f32 {
    let lit = smoothstep(SETTLES.0, SETTLES.1, sun);
    let (dusk, night) = (dusk * lit, night + dusk * (1.0 - lit));
    let clear = tuned("air-noon", DAY) * day + tuned("air-low-sun", LOW_SUN) * dusk + tuned("air-night", NIGHT) * night;
    let weather = if classification & 4 != 0 { RAIN } else if classification & 2 != 0 { CLOUDY } else { 1.0 };
    let city = if strip { tuned("air-strip", STRIP) * (dusk * 0.5 + night) } else { 0.0 };
    clear * weather + city
}

/// How much of a storm a weather's fog makes of it, 0 to 1.
fn storm(near: f32, far: f32, power: f32) -> f32 {
    let t = ((crate::fog::share(near.max(0.0), far, power, STORM.0) - STORM.1) / (STORM.2 - STORM.1)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How much of a short weather fog's bend is taken out, by where it ends: all to the first, none from the
/// second.
const BENT: (f32, f32) = (80_000.0, 150_000.0);

/// The power of a weather's fog under path tracing. The add-ons' short fogs bend so (0.35 to 0.6) that a third
/// of a wall across the street is fog; the game's strong grade takes that away again, and here it rests, while
/// the air has a haze of its own. So they rise evenly. The Mojave's long ones stay.
pub(crate) fn weather_power(far: f32, power: f32) -> f32 {
    if !super::on() || !(power > 0.0 && power < 1.0) {
        return power;
    }
    let left = 1.0 - ((far - BENT.0) / (BENT.1 - BENT.0)).clamp(0.0, 1.0);
    power + (1.0 - power) * left * tuned("weather-fog", 1.0).clamp(0.0, 1.0)
}

/// A weather's own fog is a bank of fog, set on purpose, by the share it has this near both by day and by night: none of
/// one at the first share, all at the second. The Mojave's, Zion's and Big MT's weathers have 0 to 0.15 there, the clear
/// one of the Lonesome Road 0.07 by day; Dead Money's red ones have 0.22 to 0.94 [observed].
const BANK: (f32, f32, f32) = (1000.0, 0.16, 0.22);
/// The optical depth it has over that way, for that share [design]: with the game's own curve and colour, but the traced
/// picture behind it is brighter than the game's, so that what hides a courtyard's far side there hardly veils it here.
/// Even, not steep near the eye as the game's curve is: what stands at hand is seen.
pub(super) const BANK_DEPTH: f32 = 4.0;
/// How bright its colour stands there [design, by eye]: at 1 the red cloud is a pale pink one, and nothing in it is dark.
const BANK_LIGHT: f32 = 0.4;
/// The share of the lamps' light it scatters on, and the height over which it thins by e [design].
const BANK_SCATTERS: f32 = 0.12;
const BANK_HEIGHT: f32 = 3000.0;
/// How much of the fog's own hue the lamps' light takes in it, and in a room's fog.
const BANK_TINTS: f32 = 0.6;
const ROOM_TINTS: f32 = 1.0;
/// Over how far from the eye it comes to its density, and how near a lamp in it is no brighter the nearer [design]: what
/// stands at hand is clear, and a lamp glows and is no ball.
const BANK_CLEAR: f32 = 300.0;
const BANK_SOFT: f32 = 150.0;

/// By which power of the way a weather's fog goes on hiding past [`BANK`]'s distance: its own curve is steep there and
/// flat further off, and evenly dense it hid the houses across the square, which the game shows faintly.
fn goes_on(near: f32, far: f32, power: f32) -> f32 {
    let depth = |times: f32| -(1.0 - crate::fog::share(near, far, power, BANK.0 * times).min(0.99)).ln();
    let (here, there) = (depth(1.0), depth(3.0));
    if here > 0.0 { ((there / here).ln() / 3f32.ln()).clamp(0.0, 1.0) } else { 1.0 }
}

/// How much of a fog bank a weather's fog makes (its day's and night's near and far, and their powers), 0 to 1.
fn banked([day_near, day_far, night_near, night_far, day_power, night_power]: [f32; 6]) -> f32 {
    let share = |near: f32, far: f32, power: f32| (far > near.max(0.0)).then(|| crate::fog::share(near.max(0.0), far, power, BANK.0));
    let (day, night) = (share(day_near, day_far, day_power), share(night_near, night_far, night_power));
    // A range that is not set takes the other one, as the weather does.
    let least = match (day, night) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => 0.0,
    };
    smoothstep(BANK.1, BANK.2, least)
}

/// How much of the sky's fog now stands in the traced air as a bank, 0 to 1: the rest is laid over the picture. None
/// unless path tracing acts.
pub(crate) fn bank_share(sky: &crate::sky::SkyState) -> f32 {
    if !super::on() || sky.interior.is_some() || sky.fog_override.is_some() || tuned("air", AIR) <= 0.0 || tuned("fog-bank", BANK_DEPTH) <= 0.0 {
        return 0.0;
    }
    let now = banked(sky.weather.fog);
    sky.look.prev.as_ref().map_or(now, |old| {
        let before = banked(old.fog);
        before + (now - before) * sky.look.fade.clamp(0.0, 1.0)
    })
}

/// The desert's dust: more with the wind (`wind` a share of the strongest, the game's usual 50 of 255) and
/// in a storm (`clear`: 1 none, 0 all of one; [`storm`]).
/// The stronger of the two counts: a storm's wind is what makes it one, and both would hide a wall across the
/// street. What the row Desert haze puts in the same air (`haze`, a unit, reaching past the grid) is counted in.
fn dust([day, dusk, night]: [f32; 3], wind: f32, clear: f32, haze: f32) -> f32 {
    let usual = crate::haze::WIND_NORMAL / 255.0;
    let blown = 0.4 + 0.6 * (wind / usual).clamp(0.0, 3.8);
    let storm = tuned("dust-storm", DUST_STORM) * (1.0 - clear.clamp(0.0, 1.0));
    (DUST * tuned("dust", DUSTY) * (day + dusk + DUST_NIGHT * night) * blown.max(storm) - haze.max(0.0)).max(0.0)
}

/// What the air keeps from frame to frame: how far the wind carried it, and the height it lies at.
#[derive(Default)]
struct Kept {
    drift: Vec3,
    ground: f32,
}

/// The frame's air, in world space.
#[derive(Resource, Clone, Debug, Default)]
pub(super) struct Seen {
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
    submerged: Option<Res<'w, crate::underwater::CameraSubmerged>>,
    land: Option<Res<'w, nvf_play::phys::PhysState>>,
}

impl Place<'_, '_> {
    /// The bank of fog the weather sets, in the weather's own colour: not the evening's, which the far haze takes.
    fn bank(&self, sky: &crate::sky::SkyState, part: f32) -> Bank {
        let (Some((near, far, strength)), power) = (sky.fog(), sky.fog_power()) else { return Bank::default() };
        let part = part * strength.clamp(0.0, 1.0);
        if part <= 0.0 || self.submerged.as_ref().is_some_and(|s| s.0) {
            return Bank::default();
        }
        let here = super::places::now();
        let depth = tuned("fog-bank", BANK_DEPTH).max(0.0) * here.fog * crate::fog::share(near.max(0.0), far, power, BANK.0);
        Bank {
            near: near.clamp(0.0, 0.5 * BANK.0),
            extinction: part * depth / BANK.0,
            light: here.dye(sky.color(fnv_world::sky::ColorType::Fog).map(|v| v.max(0.0) * tuned("fog-bank-light", BANK_LIGHT))),
            scatters: tuned("fog-bank-lamps", BANK_SCATTERS),
            tints: BANK_TINTS,
            height: tuned("fog-bank-height", BANK_HEIGHT),
            clear: tuned("fog-bank-clear", BANK_CLEAR),
            turns: tuned("fog-bank-turns", BANK.0),
            goes_on: goes_on(near.max(0.0), far, power),
            soft: tuned("fog-bank-soft", BANK_SOFT),
        }
    }

    fn seen(&self, kept: &mut Kept) -> Option<Seen> {
        let sky = self.sky.as_deref()?;
        let eye = self.camera.single().ok()?.translation();
        let feet = eye.y - EYE;
        let step = (self.time.delta_secs() / FOLLOWS).clamp(0.0, 1.0);
        // The land under a tower or a bridge, not its floor: from up there the eye stands above the thick of it.
        let land = self.land.as_ref().and_then(|l| l.terrain_z(eye.x, -eye.z));
        let low = land.map_or(feet, |z| z.min(feet));
        // A new place, or far off: at once.
        kept.ground = if (low - kept.ground).abs() > HEIGHT { low } else { kept.ground + (low - kept.ground) * step };
        let amount = tuned("air", AIR);
        let here = super::places::now();
        let common = Medium { albedo: 0.95, share: 0.08, quick_share: 0.25, candidates: 12, wisps: tuned("air-wisps", 0.6), even: tuned("air-even", EVEN), dust_albedo: DUST_ALBEDO, patches: tuned("dust-patches", DUST_PATCHES).min(1.0), height: 0.0, ground: 0.0, smoke: tuned("smoke", SMOKE), smoke_room: [tuned("smoke-room-light", SMOKE_ROOM_LIGHT), here.smoke * if sky.interior.is_some() { tuned("smoke-room", SMOKE_ROOM) } else { 1.0 }], pane_spread: tuned("air-panes", PANE_SPREAD), sky: 1.0, beams: 1.0, ..NO_AIR };
        let (medium, place, wind) = if let Some(cell) = sky.interior {
            // Under water, and with the tweak that clears a room's fog, it is not there.
            let gone = self.submerged.as_ref().is_some_and(|s| s.0) || self.fog.single().is_ok_and(crate::sky::fog_is_cleared);
            let (near, own) = room_fog(cell).filter(|_| !gone).unwrap_or_default();
            let all = own * tuned("fog", FOG).max(0.0) * amount * here.fog;
            // Dust is a part of it, not more of it.
            let dust = all * (DUST_INDOORS * tuned("air-indoors", AIR_INDOORS) * tuned("dust", DUSTY)).clamp(0.0, DUST_MOST);
            let begins = tuned("air-begins", BEGINS);
            let own_color = cell.fog_color.map(fnv_world::sky::srgb_to_linear);
            let color = super::lights::indoor_air(own_color, sky.interior_grade.as_ref());
            let bank = Bank {
                near,
                extinction: all - dust,
                light: color,
                scatters: tuned("fog-room-lamps", ROOM_SCATTERS),
                tints: tuned("fog-room-tint", ROOM_TINTS) + super::lights::green_tint(own_color),
                clear: begins,
                ..Bank::default()
            };
            let end = cell.fog_far.clamp(ROOM_END.0, ROOM_END.1);
            let dust_albedo = dyed(DUST_ALBEDO, color, tuned("dust-room-tint", ROOM_DUST_TINT).clamp(0.0, 1.0));
            (Medium { end, thins: end, near: 300.0, phase: tuned("air-forward-indoors", FORWARD_INDOORS), room: tuned("air-room", ROOM_LIGHT), dust, begins, beams: (BEAM_DUST / all.max(1e-9)).clamp(1.0, BEAM_MOST), bank, dust_albedo, ..common }, 0, Vec3::new(2.0, -0.7, 1.3))
        } else {
            let (day, dusk, night) = crate::tone_presets::day_sunset_night_weights(sky.sun_elevation());
            let world = self.world.as_deref();
            let strip = world.and_then(|w| w.index.worldspaces.get(&w.world)?.edid.as_deref()).is_some_and(|e| e.to_ascii_lowercase().contains("strip"));
            let extinction = outdoors([day, dusk, night], sky.sun_elevation(), sky.weather.classification, strip) * amount * here.fog;
            let wind = crate::tree::wind_vector(sky);
            let part = bank_share(sky);
            let bank = self.bank(sky, part);
            // What stands as a bank of fog is no dust storm: the curve's strength leaves it out.
            let clear = crate::fog::weather_curve(sky).map_or(1.0, |f| 1.0 - storm(f.near, f.far, f.power) * f.strength.clamp(0.0, 1.0));
            let haze = self.fog.single().map_or(0.0, crate::haze::drawn_density);
            // Far enough with a low sun for the shadows of hills and clouds to stand in the air as rays.
            let low = dusk * smoothstep(SETTLES.0, SETTLES.1, sky.sun_elevation());
            let end = tuned("air-reach", REACH);
            // Of the sky's light it scatters no more.
            let rays = 1.0 + (tuned("rays", RAYS).max(0.0) - 1.0) * low;
            let strong = tuned("shafts", SHAFTS).max(0.0);
            let now = |[by_day, at_dusk, by_night]: [f32; 3]| by_day * day + at_dusk * dusk + by_night * night;
            let shafts = SunShafts {
                contrast: strong * tuned("shaft-contrast", now(SHAFT_CONTRAST)),
                more: strong * tuned("shaft-air", now(SHAFT_AIR)),
                near: tuned("shaft-near", SHAFT_NEAR),
                far: if night > 0.0 { tuned("air-moon-halves", MOON_HALVES) / night } else { 0.0 },
            };
            let medium = Medium { end, rays, sun: (tuned("air-sun", 1.0) * (1.0 + (tuned("air-moon", MOON_AIR) - 1.0) * night)).max(1e-4), shafts, thins: THINS + (0.8 * end - THINS).max(0.0) * low, near: 600.0, extinction, phase: tuned("air-forward", FORWARD + (LOW_FORWARD - FORWARD) * low).min(0.95), even: tuned("air-even", EVEN + (LOW_EVEN - EVEN) * low), height: HEIGHT, ground: kept.ground, room: tuned("air-sky", SKY_LIGHT) * (1.0 + (LOW_SKY_LIGHT - 1.0) * low) / rays.max(0.1), dust: dust([day, dusk, night], wind.w, clear, haze) * amount * here.fog * (1.0 + (tuned("dust-low-sun", 1.0) - 1.0) * low), dust_height: tuned("dust-height", DUST_HEIGHT), dust_albedo: dyed(DUST_ALBEDO, here.color, here.color_share), share: tuned("air-share", OUTDOOR_SHARE), sky: 1.0 + (tuned("air-night-sky", NIGHT_SKY_LIGHT) - 1.0) * night, bank, halves: if low > 0.0 { tuned("air-low-halves", LOW_HALVES) / low } else { 0.0 }, ..common };
            (medium, world.map_or(1, |w| w.world.max(1)), wind.truncate() * (10.0 + 90.0 * wind.w))
        };
        // The noise repeats nowhere near: a session's drift stays small enough for its lattice.
        kept.drift -= wind * self.time.delta_secs();
        let mut shafts: Vec<Shaft> = Vec::new();
        if let (true, Some(emittance)) = (sky.interior.is_some(), self.emittance.as_deref()) {
            let night = crate::tone_presets::day_sunset_night_weights(sky.sun_elevation()).2;
            let own = tuned("air-window", WINDOW).max(1e-3);
            let gain = own * (1.0 + (WINDOW_NIGHT - 1.0) * night);
            let by_day = super::lights::ByDay::now(super::lights::room_day(Some(sky), Some(emittance)));
            let falls = [tuned("window-light", super::lights::WINDOW_LIGHT).max(0.0) * by_day.windows / own, tuned("window-spread", FLOOR_SPREAD)];
            for (window, _, at) in self.windows.iter().filter(|(_, shown, _)| shown.get()) {
                let Some(day) = emittance.daylight(sky, window.xemi).map(super::lights::window_white) else { continue };
                let light = [day.red, day.green, day.blue].map(|v| v * gain);
                if light.iter().any(|v| *v > 1e-3 * own) {
                    // What falls on the floor stays as it is.
                    shafts.extend(window.stand(at).map(|s| {
                        let more = narrow(s.half_a);
                        Shaft { light: std::array::from_fn(|i| light[i] * s.light[i] * more), falls: [falls[0] / more, falls[1]], ..s }
                    }));
                }
            }
            if shafts.len() > MOST_SHAFTS {
                let far = |s: &Shaft| Vec3::from(s.a).distance_squared(eye);
                shafts.sort_by(|a, b| far(a).total_cmp(&far(b)));
                shafts.truncate(MOST_SHAFTS);
            }
        }
        // Without air the windows light the room all the same.
        Some(Seen { medium: (amount > 0.0).then_some(Medium { drift: kept.drift.to_array(), ..medium }), shafts, place })
    }
}

const NO_AIR: Medium =
    Medium { end: 0.0, thins: 0.0, near: 1.0, albedo: 0.0, extinction: 0.0, phase: 0.0, height: 0.0, ground: 0.0, wisps: 0.0, smoke: 0.0, smoke_room: [1.0; 2], even: 0.0, room: 0.0, sky: 1.0, beams: 1.0, halves: 0.0, bank: Bank { near: 0.0, extinction: 0.0, light: [0.0; 3], scatters: 0.0, tints: 0.0, height: 0.0, clear: 0.0, turns: 0.0, goes_on: 0.0, soft: 0.0 }, dust: 0.0, dust_height: 0.0, patches: 0.0, dust_albedo: [0.0; 3], rays: 1.0, sun: 0.0, shafts: SunShafts { contrast: 0.0, more: 0.0, near: 1.0, far: 0.0 }, pane_spread: 0.0, begins: 0.0, drift: [0.0; 3], share: 1.0, quick_share: 1.0, candidates: 0 };

fn extract(mut seen: ResMut<Seen>, mut kept: Local<Kept>, place: Extract<Place>, mut said: Local<Option<(u32, i32, usize)>>) {
    *seen = place.seen(&mut kept).unwrap_or_default();
    let Some(medium) = seen.medium else { return };
    // Again when the place, its windows or the amount (by a quarter) is another one.
    let takes = medium.extinction + medium.dust + medium.bank.extinction;
    let key = (seen.place, (takes.max(1e-9).log2() * 4.0).round() as i32, seen.shafts.len());
    if *said != Some(key) {
        *said = Some(key);
        info!("path tracing: the air takes {:.1} % over ten metres, {} shafts of daylight", (1.0 - (-takes * ROOM_WAY).exp()) * 100.0, seen.shafts.len());
        for s in &seen.shafts {
            debug!("path tracing: daylight from {:.0?} along {:.2?}, {:.0?} wide, light {:.1?}", s.a, s.axis, s.half_a, s.light);
        }
    }
}

/// Render world: the grid, while there is air, and the frame it holds; and the room's windows, if it has any.
#[derive(Resource, Default)]
pub(super) struct AirWork {
    windows: Option<Windows>,
    fog: Option<Fog>,
    of: Option<(u32, u32)>,
}

impl AirWork {
    pub(super) fn windows(&self) -> Option<&Windows> {
        self.windows.as_ref()
    }

    /// The grid as it stands and the mean light in its cells: this frame's once that is recorded.
    pub(super) fn held(&self) -> Option<(&Air, &wgpu::TextureView)> {
        self.fog.as_ref().map(|fog| (fog.air(), fog.mean_next()))
    }

    /// Frame `number`'s air.
    pub(super) fn air(&self, number: u32) -> Option<&Air> {
        self.fog.as_ref().filter(|_| self.of.is_some_and(|(n, _)| n == number)).map(Fog::air)
    }
}

/// The windows as they stand, ahead of the tracer, whose surfaces they light.
#[allow(clippy::too_many_arguments)]
fn look(
    frame: Option<Res<Frame>>,
    (bindings, emitters): (Option<Res<SceneBindings>>, Option<Res<SceneEmitters>>),
    (kernels, seen, origin): (Res<Kernels>, Res<Seen>, Res<SceneOrigin>),
    mut air: ResMut<AirWork>,
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
    view: ViewQuery<Entity>,
    mut ctx: RenderContext,
) {
    let entity = view.into_inner();
    let Some(frame) = frame.filter(|f| f.view == entity && f.traced) else { return };
    if seen.shafts.is_empty() {
        air.windows = None;
        return;
    }
    let (Some(bindings), Some(emitters), Some(fogger), Some(tracer)) = (bindings, emitters, kernels.fogger(), kernels.tracer()) else { return };
    let device = device.wgpu_device();
    let windows = air.windows.get_or_insert_with(|| Windows::new(device));
    let shafts: Vec<Shaft> = seen.shafts.iter().map(|s| Shaft { a: (Vec3::from(s.a) - origin.0).to_array(), ..*s }).collect();
    windows.write(&queue, &shafts);
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "nvf_path_windows");
    fogger.look(device, ctx.command_encoder(), &frame.uniform, [&bindings.scene, &bindings.arrays, &tracer.aim().group(device, &emitters.0)], windows);
    span.end(ctx.command_encoder());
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
    if frame.is_none() {
        // Nothing is traced: the grid's memory is given back.
        *air = AirWork::default();
    }
    let Some(frame) = frame.filter(|f| f.view == entity && f.traced) else { return };
    let Some(medium) = seen.medium else {
        (air.fog, air.of) = (None, None);
        return;
    };
    let (Some(bindings), Some(emitters), Some(fogger), Some(tracer), Some(no_motion)) = (bindings, emitters, kernels.fogger(), kernels.tracer(), work.no_motion()) else { return };
    let Some(surfaces) = surfaces(buffer, prepass, &no_motion) else { return };
    let device = device.wgpu_device();
    let AirWork { windows, fog, of } = &mut *air;
    let fog = fog.get_or_insert_with(|| Fog::new(device));
    let goes_on = !frame.reset && *of == Some((frame.number.wrapping_sub(1), seen.place));
    let medium = Medium { ground: medium.ground - origin.0.y, ..medium };
    fog.write(&queue, &medium, windows.as_ref(), !goes_on);
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "nvf_path_fog");
    fogger.record(device, ctx.command_encoder(), &frame.uniform, [&bindings.scene, &bindings.arrays, &tracer.aim().group(device, &emitters.0)], (surfaces.depth, frame.size.to_array(), windows.as_ref()), fog);
    span.end(ctx.command_encoder());
    *of = Some((frame.number, seen.place));
}

/// The share of the sun's painted glare that stays on the sky and the clouds.
pub(crate) fn sun_glare() -> f32 {
    if tuned("air", AIR) > 0.0 { tuned("sun-glare", 0.0) } else { 1.0 }
}

/// The share each kind of painted light is drawn with now. `bulbs`: what the lamps' bulbs shine (lights.rs).
fn painted_shares(bulbs: f32) -> [f32; PaintedLight::ALL.len()] {
    let acts = super::on() && tuned("air", AIR) > 0.0;
    PaintedLight::ALL.map(|kind| match kind {
        _ if !acts => 1.0,
        PaintedLight::Beam => tuned("air-cards", PAINTED).min(1.0),
        PaintedLight::Glow | PaintedLight::Halo => tuned("air-halos", PAINTED).min(1.0) * bulbs,
    })
}

fn set_painted_shares(shares: [f32; PaintedLight::ALL.len()]) {
    for (kind, share) in PaintedLight::ALL.into_iter().zip(shares) {
        set_painted_share(kind, share);
    }
}

/// Keep the painted light at its share: all of it when one changes, else what has just been made (a
/// model read while it changed). The copies an outside source colours are emittance.rs's to write.
fn paint(mut materials: ResMut<Assets<NifMaterial>>, mut added: MessageReader<AssetEvent<NifMaterial>>, emittance: Option<ResMut<crate::emittance::EmittanceState>>, sky: Option<Res<crate::sky::SkyState>>) {
    // In few steps: each writes all the materials.
    let bulbs = super::lights::ByDay::now(super::lights::room_day(sky.as_deref(), emittance.as_deref())).bulbs;
    let shares = painted_shares((bulbs * 8.0).round() / 8.0);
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
    set_painted_shares(painted_shares(1.0));
    app.add_systems(Update, (fit.run_if(super::kept), paint.run_if(super::asked).before(crate::emittance::update_emittance)));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<Seen>()
        .init_resource::<AirWork>()
        .add_systems(ExtractSchedule, extract.run_if(super::on))
        .add_systems(Core3d, (look.before(super::trace::record), record.after(super::trace::record)).in_set(PtPass::Trace));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_low_sun_s_air_goes_with_the_sun() {
        let dusk = |sun: f32| outdoors([0.0, 1.0, 0.0], sun, 0, false);
        assert_eq!((dusk(10.0), dusk(-10.0)), (LOW_SUN, NIGHT));
        assert!(dusk(1.0) > dusk(0.0) && dusk(0.0) > dusk(-1.0));
        assert_eq!(outdoors([1.0, 0.0, 0.0], 40.0, 0, false), DAY);
    }

    #[test]
    fn only_a_near_fog_is_a_storm() {
        // Weathers of the game's and the add-ons' at noon [observed]: near, far, power.
        for (near, far, power) in [(-10.0, 200_000.0, 0.55), (0.0, 75_000.0, 0.35), (1000.0, 75_000.0, 0.55), (4000.0, 50_000.0, 0.5), (-10.0, 75_000.0, 0.6)] {
            assert_eq!(storm(near, far, power), 0.0, "{far} {power}");
        }
        assert!(storm(-250.0, 15_000.0, 0.5) > 0.5, "the Lonesome Road's");
        assert_eq!(storm(0.0, 6000.0, 1.0), 1.0);
    }

    /// A straight curve hides as an even fog does, by the way; a bent one is steep at hand and flat further off.
    #[test]
    fn a_fog_bank_goes_on_as_its_weather_s_curve_does() {
        assert!((goes_on(0.0, 1.0e6, 1.0) - 1.0).abs() < 0.01);
        assert!((goes_on(0.0, 1.0e6, 0.5) - 0.5).abs() < 0.05);
        // Nothing hidden at its distance yet, or all of it: evenly, and never less than not at all.
        assert_eq!(goes_on(10.0 * BANK.0, 20.0 * BANK.0, 1.0), 1.0);
        assert_eq!(goes_on(0.0, 0.5 * BANK.0, 1.0), 0.0);
    }

    #[test]
    fn a_fog_bank_is_dense_by_day_and_by_night() {
        // Day near and far, night near and far, their powers [observed].
        for (name, fog) in [
            ("the Mojave's clear", [-10.0, 200_000.0, -10.0, 200_000.0, 0.6, 0.5]),
            ("Searchlight's", [-4000.0, 50_000.0, -4000.0, 50_000.0, 0.5, 0.3]),
            ("the Narrows' rain", [1000.0, 15_000.0, 1000.0, 15_000.0, 0.35, 0.35]),
            ("Zion's", [1000.0, 75_000.0, 0.0, 55_000.0, 0.55, 0.47]),
            ("Big MT's", [4000.0, 50_000.0, 3000.0, 37_500.0, 0.5, 0.5]),
            ("the Divide's", [-10.0, 75_000.0, -10.0, 100_000.0, 0.6, 0.5]),
            ("the Lonesome Road's clear", [-10.0, 200_000.0, -1000.0, 9000.0, 0.5, 0.4]),
        ] {
            assert_eq!(banked(fog), 0.0, "{name}");
        }
        for (name, fog) in [
            ("the Villa's", [0.0, 75_000.0, 0.0, 75_000.0, 0.35, 0.35]),
            ("West Town's", [350.0, 15_000.0, 350.0, 15_000.0, 0.21, 0.21]),
            ("the toxic cloud's", [256.0, 1250.0, 256.0, 1250.0, 0.2, 0.2]),
        ] {
            assert!(banked(fog) > 0.95, "{name}");
        }
        assert_eq!(banked([0.0; 6]), 0.0);
        assert!(banked([0.0, 0.0, 0.0, 3000.0, 1.0, 1.0]) > 0.95, "the night's for both");
    }

    #[test]
    fn a_short_weather_fog_rises_evenly_only_with_path_tracing() {
        assert_eq!(weather_power(75_000.0, 0.35), 0.35);
        crate::path_tracing::test_as(false, || {
            assert_eq!((weather_power(75_000.0, 0.35), weather_power(15_000.0, 0.5)), (1.0, 1.0));
            assert_eq!((weather_power(200_000.0, 0.55), weather_power(40_000.0, 2.0)), (0.55, 2.0));
            assert!((0.5..1.0).contains(&weather_power(110_000.0, 0.5)));
        });
    }

    fn cell(near: f32, far: f32) -> CellLighting {
        CellLighting { fog_near: near, fog_far: far, fog_power: 1.0, ..default() }
    }

    #[test]
    fn a_room_has_its_own_fog_as_thick_as_the_games_and_none_without_one() {
        // An abandoned shack, Vault 22, the general store and the Remnants bunker; and one that begins behind the eye.
        for l in [cell(32.0, 1300.0), cell(64.0, 2600.0), cell(128.0, 10_000.0), cell(128.0, 20_000.0), cell(-10.0, 4000.0)] {
            let (near, takes) = room_fog(l).unwrap();
            assert_eq!(near, l.fog_near.max(0.0));
            for part in [0.1, 0.25, 0.5, 0.6] {
                let way = part * (l.fog_far - near);
                let (hides, game) = (1.0 - (-takes * way).exp(), crate::fog::share(near, l.fog_far, 1.0, near + way));
                assert!((hides - game).abs() < 0.05, "{l:?} at {way}: {hides}, the game's {game}");
            }
        }
        assert_eq!((room_fog(cell(0.0, 0.0)), room_fog(cell(2000.0, 1000.0))), (None, None));
    }

    #[test]
    fn a_rooms_dust_takes_the_fogs_hue() {
        let green = dyed([0.9; 3], [0.05, 0.1, 0.02], 0.5);
        assert!((green[1] - 0.9).abs() < 1e-6 && green[2] < green[0] && green[0] < green[1], "{green:?}");
        assert_eq!((dyed([0.9; 3], [0.0; 3], 0.5), dyed([0.9; 3], [0.1, 0.2, 0.3], 0.0)), ([0.9; 3], [0.9; 3]));
    }

    #[test]
    fn a_rooms_fog_is_drawn_once() {
        assert_eq!(room_share(), 0.0, "off: all of it over the picture");
        crate::path_tracing::test_as(false, || assert_eq!(room_share(), 1.0));
    }

    #[test]
    fn the_wind_and_a_storm_raise_dust_and_desert_haze_is_not_counted_twice() {
        let (noon, usual) = ([1.0, 0.0, 0.0], crate::haze::WIND_NORMAL / 255.0);
        let calm = dust(noon, 0.0, 1.0, 0.0);
        let day = dust(noon, usual, 1.0, 0.0);
        assert!(calm > 0.0 && calm < day && day < dust(noon, 3.0 * usual, 1.0, 0.0));
        assert!(dust(noon, usual, 0.0, 0.0) > 2.5 * day, "a storm");
        // Even its strongest wind leaves most of a wall 5000 units off to see.
        assert!(dust(noon, 1.0, 0.0, 0.0) * 5000.0 < 0.2, "not twice for its wind");
        assert!(dust([0.0, 0.0, 1.0], usual, 1.0, 0.0) < 0.5 * day, "night");
        assert!((day - dust(noon, usual, 1.0, 0.4 * day) - 0.4 * day).abs() < 1e-9);
        assert_eq!(dust(noon, usual, 1.0, 2.0 * day), 0.0);
    }

    #[test]
    fn a_narrow_beam_s_air_gets_more_light_and_a_wide_one_s_none() {
        assert_eq!(narrow([160.0, 160.0]), 1.0);
        assert!((narrow([30.0, 30.0]) - 4.0).abs() < 1e-3);
        assert_eq!(narrow([5.0, 5.0]), BEAM_NARROW);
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
        let window = Shafts { xemi: 0, beam, cards: 1.0 };
        let there = window.stand(&cell.mul_transform(Transform::from_matrix(Mat4::from(at)))).expect("a shaft");
        assert!((Vec3::from(there.a) - Vec3::from(s.a)).distance(Vec3::new(4096.0, 0.0, -8192.0)) < 0.01);
    }
}
