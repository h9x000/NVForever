//! Which placed lights have something that shines, and which light a room out of nothing [design].
//!
//! The game's rooms are lit as a stage is: beside the lamps hang fill, ambient and rim lights without
//! any fixture. Of the 7742 lights placed in the interiors 57 % carry such a role in their base's
//! editor ID, and about 30 % have no lamp, fire or glowing thing near them [observed: FalloutNV.esm].
//! They stand for bounced light, which the paths bring themselves.
//!
//! **A real light** is one with a model of its own; one that is no placed light at all (a flashlight, an
//! explosion, a script's); or one that sees, within reach, a fixture (light_shadows.rs `LightFixture`), a
//! flame or a surface that glows. It stays as it is.
//!
//! **A stage light** is any other, and one whose base is named for the role ([`role`]). It keeps a share
//! of its light ([`SHARE`]), is as large as a wide soft lamp, and has `PT_LAMP_FILL`: no highlight on a
//! surface, no ball in the air.
//!
//! **Where little else lights the place** it keeps more, all of it with nothing else there ([`share`]): it
//! gives up no more than what is real and in sight brings.
//!
//! **A painted halo** (`nvf_assets::room_rays::PaintedLight::Halo`) at a lamp is no source, but tells where
//! its author saw the bulb: [`LampSources::fixture_of`] gives that place.
//!
//! **A fire's light** ([`LampSources::flame`]) is one that shines from a flame, or that is named for a fire, or that
//! flickers in a fire's colour within [`FIRE_REACH`] of one. The game often hangs one such light between two
//! torches, up to 300 units from either [observed: Zion; of 149 of its torches 4 have a light within 100 units]. It
//! then shines from the flames themselves, a part from each ([`LampSources::hearths`]), and not out of the air beside
//! a rock.
//!
//! **A fire that has no light** within that way gets one of its own ([`LampSources::lone_fires`]) [observed: over 400 camp
//! fires, torches and burning wrecks]: as bright as the game's by its camp fires, and it reaches the farther the larger
//! the flame is.
//!
//! Judged when lights or shapes come and go, and again a little later, as the collision that decides
//! what is in sight comes after them. A light already judged goes over to a new share slowly.

use super::settings::tuned;
use crate::flashlight::PlayerFlashlight;
use crate::light_shadows::{is_fixture_model, LightFixture, FIXTURE_RADIUS};
use crate::lights::{LightMotion, SessionLight};
use crate::particles::{AddonEmitter, ModelEmitter, Particles};
use crate::world::WorldData;
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::Exposure;
use bevy::ecs::system::SystemParam;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use fnv_phys::Key;
use nvf_assets::room_rays::{painted_share, PaintedLight};
use nvf_assets::NifMaterial;
use nvf_play::phys::PhysState;
use nvf_play::RefVisual;

/// `NVF_PLAY_DEBUG_PATH_TRACING_LAMPS=1` (a test aid): a log line for each placed light.
pub(super) const AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_LAMPS";

/// The least share of a stage light's light that is kept, where real light is about.
const SHARE: f32 = 0.3;
/// The size of a stage light's source, game units: it stands for light from all about.
pub(super) const STAGE_RADIUS: f32 = 24.0;

/// How far a lamp's fixture hangs from it (light_shadows.rs `LightFixture`: more than half of the
/// interiors' lamps lie within 160 units of a lamp model) [observed there], and how near a glowing
/// surface is: a fire's light hangs above its flames, a panel's in front of it.
const FIXTURE_REACH: f32 = 160.0;
const GLOW_REACH: f32 = 96.0;
/// How far a fire's light hangs from its flames [observed: 320 of FalloutNV.esm's and the DLCs' lights that flicker in
/// a fire's colour have one within 400 units; the next, at 600, hang by other things].
const FIRE_REACH: f32 = 400.0;
/// How far over its flame's middle or its emitter a fire's light then is, clear of the bowl or the logs.
const OVER_FLAME: f32 = 8.0;
/// How near its lamp's model and its light a painted beam begins that is that lamp's cone. One that stands free is a thing
/// one sees [observed, of the blue and red ones: a cone's lamp is at most 29 units off and its light 85, a hologram's and
/// an energy beam's 99 and 114].
const CONE: (f32, f32) = (48.0, 100.0);
/// How large it is.
pub(super) const FIRE_RADIUS: f32 = 10.0;
/// How far the light of a fire without one reaches, times its flame's size, and the least and the most [observed: the
/// game's reach 300 units by a small fire, whose flame is 50 large, and 768 by one of 100].
const LONE_REACH: (f32, f32, f32) = (7.0, 120.0, 1024.0);
/// Flames nearer to a larger one than this are part of that fire.
const ONE_FIRE: f32 = 128.0;
/// A painted shine with no light so near is a source of its own: Big MT's weather machines, which light their hall in the
/// original by such cards alone [observed: 77 in the interiors that no light is by and none colours].
const LONE_SHINE: f32 = 400.0;
/// Half the longer side of the largest such card, and how much shorter the other may be: a longer one is the patch of a
/// window's light [design].
const SHINE_CARD: (f32, f32) = (100.0, 0.8);
/// Emission below this is a tint, no light.
const GLOWS_FROM: f32 = 0.05;
/// What a glowing surface gives for each unit of its material's emission and of its box's face: it is
/// brighter to a ray (materials.rs `GLOW`, 16), but its texture is dark for the most part, it faces one way
/// and fills little of its box [hypothesis, fitted: in CampMCTermInt01 the ceiling's strips gave a fifth
/// of the light by the picture, and 0.93 of it at 4].
const GLOW_GAIN: f32 = 0.1;
/// How near a halo's middle is to its lamp's fixture.
const HALO_REACH: f32 = 32.0;
/// The widest range of a light named as a filler that can still be a lamp's own.
const FILLER_RANGE: f32 = 200.0;

/// A ray for what is in sight starts and ends this far from its ends, which may lie in a housing.
const SIGHT_GAP: f32 = 8.0;
/// Seconds between two judgements while shapes come, and after the last of them for the two that look
/// again.
const PAUSE: f32 = 0.25;
const AGAIN: [f32; 2] = [1.0, 4.0];
/// Seconds in which a light goes over to a new share.
const EASE: f32 = 0.8;

/// Words of a lamp's name that are no lamp: beams, the dust in them, switches.
const NO_LAMP: [&str; 5] = ["beam", "dust", "switch", "lightray", "lighthouse"];
/// Words of models whose unlit see-through surfaces are painted air, no light.
const NO_GLOW: [&str; 7] = ["dust", "fog", "mist", "smoke", "steam", "haze", "cloud"];
/// Words of an emitter's model that burns.
const FLAMES: [&str; 5] = ["fire", "flame", "torch", "candle", "ember"];
/// Words of models that have one of those and are no steady fire: they get no light of their own.
const NO_FIRE: [&str; 9] = ["trap", "house", "station", "gecko", "firework", "hydrant", "alarm", "exit", "extinguisher"];

/// The words of an editor ID that name a fire's light [observed: `FireBrightOrange`, `Barrel02Fire`, `Fire420`].
const FIRES: [&str; 9] = ["fire", "flame", "torch", "candle", "ember", "campfire", "firelight", "torchlight", "candlelight"];

/// Whether an editor ID names the light of a fire; not that of a firehouse.
fn fire_named(edid: &str) -> bool {
    words(edid).any(|w| FIRES.contains(&w.to_ascii_lowercase().as_str()))
}

/// Whether a light of this colour (sRGB) can be a fire's: orange, or red [observed: the game's fires are (255, 142, 17),
/// (255, 159, 64), (174, 106, 38), (255, 75, 35); beside them hang room lights such as (222, 202, 141)].
fn fire_coloured([r, g, b]: [f32; 3]) -> bool {
    r > 0.0 && g <= 0.86 * r && b <= 0.72 * r && b <= g
}

/// What a stage light is called in its base's editor ID [observed: the interiors' lights].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    Ambient,
    Fill,
    Rim,
}

/// The role in an editor ID, by its words: `GSSaloonAmbientWarm`, `Vault87RadiatedAmbi`,
/// `MetroOfficeFluorescentAMB`; none for `Lamb`, `Trim` or `Fillmore`.
fn role(edid: &str) -> Option<Role> {
    words(edid).find_map(|w| match w.to_ascii_lowercase().as_str() {
        "amb" | "ambi" | "ambient" | "ambience" | "ambiance" => Some(Role::Ambient),
        "fill" | "filler" => Some(Role::Fill),
        "kick" | "kicker" | "rim" => Some(Role::Rim),
        _ => None,
    })
}

/// The words of a name in capitals and small letters.
fn words(name: &str) -> impl Iterator<Item = &str> {
    let b = name.as_bytes();
    let starts = move |i: usize| {
        let (was, now) = (b[i - 1], b[i]);
        !was.is_ascii_alphabetic()
            || (now.is_ascii_uppercase() && (was.is_ascii_lowercase() || b.get(i + 1).is_some_and(|n| n.is_ascii_lowercase())))
            || !now.is_ascii_alphabetic()
    };
    let mut from = 0;
    std::iter::from_fn(move || {
        if from >= b.len() {
            return None;
        }
        let to = (from + 1..b.len()).find(|&i| starts(i)).unwrap_or(b.len());
        let word = name.get(from..to).unwrap_or("");
        from = to;
        Some(word)
    })
}

/// What a light shines from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    /// The light's own model.
    Model,
    Fixture,
    Flame,
    Glow,
    None,
}

/// What a shape can be to a light.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Fixture,
    Flame,
    /// How much light it gives: radiance x surface.
    Glow(f32),
    /// A painted halo: no source, a hint.
    Halo,
}

impl Kind {
    fn reach(self) -> f32 {
        match self {
            Kind::Fixture | Kind::Flame => FIXTURE_REACH,
            Kind::Glow(_) => GLOW_REACH,
            Kind::Halo => -1.0,
        }
    }

    fn source(self) -> Source {
        match self {
            Kind::Fixture => Source::Fixture,
            Kind::Flame => Source::Flame,
            Kind::Glow(_) => Source::Glow,
            Kind::Halo => Source::None,
        }
    }
}

/// A shape's box, prepared for distances.
#[derive(Clone, Copy, Debug)]
struct Stand {
    centre: Vec3,
    /// Half its size in the world, along its own axes.
    half: Vec3,
    /// Those axes.
    turn: Mat3,
    kind: Kind,
    reference: Option<u32>,
}

impl Stand {
    fn of(to_world: &GlobalTransform, aabb: &Aabb, kind: Kind, reference: Option<u32>) -> Option<Stand> {
        let to_world = to_world.affine();
        let m = to_world.matrix3;
        let scale = Vec3::new(m.x_axis.length(), m.y_axis.length(), m.z_axis.length());
        if !(scale.min_element() > 1e-6 && scale.is_finite()) {
            return None;
        }
        let turn = Mat3::from_cols((m.x_axis / scale.x).into(), (m.y_axis / scale.y).into(), (m.z_axis / scale.z).into());
        Some(Stand { centre: to_world.transform_point3(aabb.center.into()), half: Vec3::from(aabb.half_extents) * scale, turn, kind, reference })
    }

    fn sides(&self) -> [f32; 3] {
        let mut sides = self.half.to_array();
        sides.sort_by(f32::total_cmp);
        sides
    }

    /// The point of the box nearest to `at`.
    fn nearest(&self, at: Vec3) -> Vec3 {
        let off = self.turn.transpose() * (at - self.centre);
        self.centre + self.turn * off.clamp(-self.half, self.half)
    }
}

/// A placed light, as it is judged.
#[derive(Clone, Copy, Debug)]
struct Placed {
    entity: Entity,
    at: Vec3,
    range: f32,
    /// Irradiance x distance squared, as the tracer has it (light.wgsl `pt_lamp_natural`).
    power: f32,
    shown: bool,
    stage: bool,
    source: Source,
    distance: f32,
    /// What it shines from, and the middle of that.
    fixture: Option<(Entity, Vec3)>,
    /// The reference it stands for.
    reference: Option<u32>,
    /// Named as a filler ([`Role`]).
    filler: bool,
    /// Named for a fire, or flickering in a fire's colour; and whether it has such a colour.
    fire: bool,
    named_fire: bool,
    fire_coloured: bool,
    /// The shining part or the bulb that shine.rs found for it, and that lamp's reference.
    part: Option<(Vec3, u32)>,
    /// That lamp has no other light.
    sole: bool,
    real_part: f32,
}

impl Placed {
    /// Whether the part found for it may be what it shines from: a light named as a filler has to be a small
    /// one right by it, for the wide ones only happen to hang near a lamp [observed: the saloon's
    /// lanterns have lights named as ambient, of a range of 81], or the only one that lamp has.
    fn may_be_of(&self, part: Vec3) -> bool {
        !self.filler || self.sole || (self.range <= FILLER_RANGE && part.distance(self.at) <= super::shine::NEAR)
    }
}

/// What a light of `power` at `from`, cut at `range`, gives about another `d` away that lights `about`:
/// at the half of that one's range, where it matters.
fn gives(power: f32, d: f32, range: f32, about: f32) -> f32 {
    let u = (d / (range + about).max(1e-3)).powi(2);
    let window = (1.0 - u * u).max(0.0);
    power / d.max(about).max(1.0).powi(2) * window * window
}

/// The share of a stage light where `real_part` of the light is real: so much less as that brings, and
/// not under `kept`. Down to that the place keeps three quarters of its light or more: r + (1 - r)².
fn share(real_part: f32, kept: f32) -> f32 {
    (1.0 - real_part.clamp(0.0, 1.0)).max(kept.min(1.0))
}

/// Whether the name of a model says that it burns.
pub(super) fn burns(path: &str) -> bool {
    named(path, &FLAMES)
}

/// Whether the file name of `path` has one of `words`.
fn named(path: &str, words: &[&str]) -> bool {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path).to_ascii_lowercase();
    words.iter().any(|w| file.contains(w))
}

/// Whether a lamp of this model burns with a flame: a fire, or an oil lamp.
pub(super) fn flame(path: &str) -> bool {
    burns(path) || named(path, &["lantern"])
}

/// How a light is given to the tracer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Given {
    pub(super) share: f32,
    pub(super) stage: bool,
}

impl Given {
    pub(super) const WHOLE: Given = Given { share: 1.0, stage: false };

    /// By the tune `fake-lights`: 0 no stage light at all, 1 as judged, 2 as the game placed them.
    pub(super) fn by(self, fake_lights: f32) -> Given {
        match fake_lights.round() as i32 {
            0 if self.stage => Given { share: 0.0, ..self },
            2.. => Given::WHOLE,
            _ => self,
        }
    }
}

struct Base {
    edid: String,
    flickers: bool,
    role: Option<Role>,
    model: bool,
}

/// The light of a fire the game placed none by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LoneFire {
    /// Its flame.
    pub(super) flame: Entity,
    pub(super) at: Vec3,
    pub(super) range: f32,
}

/// A painted shine that the game placed no light by, and that light. The card itself is not drawn (fog.rs).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LoneShine {
    pub(super) card: Entity,
    pub(super) at: Vec3,
    pub(super) range: f32,
    /// The card's, linear, its strongest channel 1.
    pub(super) color: [f32; 3],
}

/// The lights judged, and the shapes they are judged by.
#[derive(Resource, Default)]
pub(super) struct LampSources {
    shapes: HashMap<Entity, Stand>,
    /// The shapes that are flames or oil lamps.
    flames: HashSet<Entity>,
    /// Those that burn freely, and how large the flame is; 0 where that is not known yet.
    blazes: HashMap<Entity, f32>,
    lone: Vec<LoneFire>,
    /// The painted shines that no outside light colours, and their own colour.
    shines: HashMap<Entity, (Stand, [f32; 3])>,
    lone_shines: Vec<LoneShine>,
    /// The painted beams and where they begin, and those that are a lamp's cone.
    beams: HashMap<Entity, Vec3>,
    cones: HashSet<Entity>,
    judged: HashMap<Entity, Given>,
    wanted: HashMap<Entity, f32>,
    /// The shape each real light was matched with.
    fixtures: HashMap<Entity, (Entity, Vec3)>,
    /// The lights of fires, and the flames that those shine from which hang far from them.
    fires: HashSet<Entity>,
    hearths: HashMap<Entity, Vec<(Entity, Vec3)>>,
    /// How far the lights right by a fire reach at least, by the size of its flame.
    reaches: HashMap<Entity, f32>,
    /// The lights that may shine from the part that shine.rs found for them, with nothing between, and
    /// those named as fillers.
    by_part: HashSet<Entity>,
    fillers: HashSet<Entity>,
    /// The state of shine.rs's pairs as last judged by.
    pairs: u32,
    /// What was found out about sight: a light and a shape or another light.
    seen: HashMap<(Entity, Entity), bool>,
    bases: HashMap<u32, Base>,
    models: HashMap<u32, Option<String>>,
    dirty: bool,
    /// `stage-lamp` as last judged by.
    kept: f32,
    since: f32,
    /// How many of [`AGAIN`] are done since the last change.
    again: usize,
}

impl LampSources {
    /// How the light `lamp` is given: whole unless it was judged a stage light.
    pub(super) fn given(&self, lamp: Entity) -> Given {
        self.judged.get(&lamp).copied().unwrap_or(Given::WHOLE)
    }

    /// What the real light `lamp` shines from, and the middle of the halo painted there, or else of its
    /// box, as it stood when judged: the nearest fixture, flame or glowing shape in sight, or that of the
    /// light's own model. None for a
    /// stage light, for one that is real by its lamp's shining part alone, and for an own model without
    /// any such shape.
    pub(super) fn fixture_of(&self, lamp: Entity) -> Option<(Entity, Vec3)> {
        self.fixtures.get(&lamp).copied()
    }

    /// Whether `lamp` may shine from the part that shine.rs found for it, and has it in sight.
    pub(super) fn by_part(&self, lamp: Entity) -> bool {
        self.by_part.contains(&lamp)
    }

    /// Whether `lamp` is the light of a flame.
    pub(super) fn flame(&self, lamp: Entity) -> bool {
        self.fires.contains(&lamp)
    }

    /// The flames that the light `lamp` shines from in equal parts, and where, if it hangs far from them; else none.
    pub(super) fn hearths(&self, lamp: Entity) -> &[(Entity, Vec3)] {
        self.hearths.get(&lamp).map_or(&[], Vec::as_slice)
    }

    /// How far the fire's light `lamp` reaches at least; 0 for any other [observed: the Khans' large camp fires have a
    /// light of 300 units, as the smallest have].
    pub(super) fn fire_reach(&self, lamp: Entity) -> f32 {
        self.reaches.get(&lamp).copied().unwrap_or(0.0)
    }

    /// The fires that the game placed no light by.
    pub(super) fn lone_fires(&self) -> &[LoneFire] {
        &self.lone
    }

    /// The painted shines that the game placed no light by.
    pub(super) fn lone_shines(&self) -> &[LoneShine] {
        &self.lone_shines
    }

    /// Whether `lamp` is named as a filler.
    pub(super) fn filler(&self, lamp: Entity) -> bool {
        self.fillers.contains(&lamp)
    }

    /// Goes over to the shares wanted, by a frame of `dt` seconds. A light not judged before has its
    /// share at once: it came with its room.
    fn ease(&mut self, dt: f32) {
        let step = 1.0 - (-dt / EASE).exp();
        for (lamp, wanted) in &self.wanted {
            if let Some(given) = self.judged.get_mut(lamp) {
                given.share += (wanted - given.share) * step;
                if (wanted - given.share).abs() < 1e-3 {
                    given.share = *wanted;
                }
            }
        }
    }

    /// Judge `lamps` by the shapes that are `shown`. `open(from, to, reference not in the way)`: whether
    /// the way is free.
    fn judge(&mut self, lamps: &mut [Placed], kept: f32, shown: impl Fn(Entity) -> bool, mut open: impl FnMut(Vec3, Vec3, Option<u32>) -> bool) {
        let mut shapes: Vec<(Entity, &Stand)> = self.shapes.iter().filter(|(e, _)| shown(**e)).map(|(e, s)| (*e, s)).collect();
        shapes.sort_by(|a, b| a.1.centre.x.total_cmp(&b.1.centre.x));
        let widest = shapes.iter().map(|s| s.1.half.length()).fold(0.0, f32::max);
        let near = |at: Vec3, reach: f32| {
            let from = shapes.partition_point(|s| s.1.centre.x < at.x - reach - widest);
            shapes[from..].iter().take_while(move |s| s.1.centre.x <= at.x + reach + widest)
        };
        let seen = &mut self.seen;
        let mut sees = |a: Entity, b: Entity, from: Vec3, to: Vec3, own: Option<u32>| *seen.entry((a, b)).or_insert_with(|| open(from, to, own));

        for lamp in lamps.iter_mut().filter(|l| l.source == Source::Model && l.reference.is_some()) {
            let own = shapes.iter().filter(|(_, s)| s.reference == lamp.reference && s.kind != Kind::Halo);
            let d = |s: &Stand| s.nearest(lamp.at).distance_squared(lamp.at);
            lamp.fixture = own.min_by(|a, b| d(a.1).total_cmp(&d(b.1))).map(|(e, s)| (*e, s.centre));
        }
        for lamp in lamps.iter_mut().filter(|l| l.source == Source::None) {
            let mut found: Vec<(f32, Entity, Vec3, &Stand)> = near(lamp.at, FIXTURE_REACH)
                .filter_map(|&(e, s)| {
                    let to = s.nearest(lamp.at);
                    let d = to.distance(lamp.at);
                    (d <= s.kind.reach()).then_some((d, e, to, s))
                })
                .collect();
            found.sort_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((d, e, _, s)) = found.into_iter().find(|(_, e, to, s)| sees(lamp.entity, *e, lamp.at, *to, s.reference)) {
                (lamp.source, lamp.distance, lamp.fixture) = (s.kind.source(), d, Some((e, s.centre)));
            }
            lamp.stage |= lamp.source == Source::None;
        }
        // A lamp that plainly shines is a source, whatever its light is called.
        self.by_part.clear();
        for lamp in lamps.iter_mut() {
            let Some((at, reference)) = lamp.part.filter(|(at, _)| lamp.may_be_of(*at)) else { continue };
            // A light asks about itself for its own part.
            if sees(lamp.entity, lamp.entity, lamp.at, at, Some(reference)) {
                self.by_part.insert(lamp.entity);
                if lamp.stage {
                    (lamp.stage, lamp.fixture) = (false, None);
                }
            }
        }
        // Every flame goes to the nearest fire's light that sees it. One flame to a model: its fire where that is a
        // shape, else its emitter.
        let mut flames: Vec<(Entity, &Stand)> = shapes.iter().filter(|(e, s)| s.kind != Kind::Halo && self.flames.contains(e)).copied().collect();
        flames.sort_by_key(|(e, s)| (s.reference, !matches!(s.kind, Kind::Glow(_)), *e));
        flames.dedup_by(|a, b| a.1.reference.is_some() && a.1.reference == b.1.reference);
        self.hearths.clear();
        self.reaches.clear();
        let (mut lone, mut sized) = (Vec::new(), Vec::new());
        let reach = |size: f32| (size * LONE_REACH.0).clamp(LONE_REACH.1, LONE_REACH.2);
        for (e, s) in flames {
            let at = s.centre + Vec3::Y * OVER_FLAME;
            let mut near: Vec<(f32, usize)> = lamps.iter().enumerate().filter(|(_, l)| l.fire && !l.filler).map(|(i, l)| (l.at.distance(at), i)).filter(|(d, _)| *d <= FIRE_REACH).collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0));
            let own = |l: &Placed| l.source == Source::Model && l.reference.is_some() && l.reference == s.reference;
            let size = self.blazes.get(&e).copied().filter(|s| *s > 0.0);
            sized.extend(size.map(|size| (at, size)));
            if let Some((_, i)) = near.into_iter().find(|(_, i)| own(&lamps[*i]) || sees(lamps[*i].entity, e, lamps[*i].at, at, s.reference)) {
                self.hearths.entry(lamps[i].entity).or_default().push((e, at));
            } else if let Some(size) = size {
                // An emitter is at its flame's foot, which a bowl's rim keeps from the ground.
                let rise = if matches!(s.kind, Kind::Glow(_)) { 0.0 } else { (0.5 * reach(size) / LONE_REACH.0 - OVER_FLAME).max(0.0) };
                lone.push((size, LoneFire { flame: e, at: at + Vec3::Y * rise, range: reach(size) }));
            }
        }
        self.hearths.retain(|lamp, of| {
            let Some(l) = lamps.iter_mut().find(|l| l.entity == *lamp) else { return false };
            of.sort_by(|a, b| a.1.distance_squared(l.at).total_cmp(&b.1.distance_squared(l.at)));
            let (e, at) = of[0];
            let far = l.source != Source::Model && at.distance(l.at) > GLOW_REACH;
            if far {
                (l.source, l.distance, l.fixture, l.stage) = (Source::Flame, at.distance(l.at), Some((e, at)), false);
            }
            far
        });
        self.fires.clear();
        for l in lamps.iter() {
            // An oil lamp's may be any white; by a flame hang rooms' lights too.
            let of = l.fixture.filter(|(e, _)| self.flames.contains(e)).and_then(|(e, _)| self.shapes.get(&e));
            if l.named_fire || of.is_some_and(|s| s.kind == Kind::Fixture || l.fire_coloured) {
                self.fires.insert(l.entity);
            }
        }
        // Logs may lie between a camp fire's light and its flame.
        for l in lamps.iter().filter(|l| !l.filler && self.fires.contains(&l.entity)) {
            let own = sized.iter().filter(|(at, _)| at.distance(l.at) <= ONE_FIRE).map(|(_, size)| reach(*size)).fold(0.0, f32::max);
            if own > 0.0 {
                self.reaches.insert(l.entity, own);
            }
        }
        self.fillers = lamps.iter().filter(|l| l.filler).map(|l| l.entity).collect();
        // A fire's light need not flicker nor be named for it.
        let lit = |at: Vec3| lamps.iter().any(|l| !l.filler && self.fires.contains(&l.entity) && l.at.distance(at) <= FIXTURE_REACH);
        lone.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.flame.cmp(&b.1.flame)));
        self.lone.clear();
        for (_, fire) in lone {
            if !lit(fire.at) && self.lone.iter().all(|f| f.at.distance(fire.at) > ONE_FIRE) {
                self.lone.push(fire);
            }
        }
        // A lamp or a flame beside a painted shine gives light already, or is why it is there; a box that fills the room is a
        // lamp's dust.
        let shining = |s: &Stand| matches!(s.kind, Kind::Fixture | Kind::Flame) && s.sides()[1] <= FIXTURE_RADIUS;
        let mut cards: Vec<_> = self.shines.iter().collect();
        cards.sort_by_key(|(e, _)| **e);
        self.lone_shines.clear();
        for (&card, &(s, color)) in cards {
            let given = lamps.iter().any(|l| l.at.distance(s.centre) <= LONE_SHINE)
                || near(s.centre, ONE_FIRE).any(|(_, o)| shining(o) && o.nearest(s.centre).distance(s.centre) <= ONE_FIRE);
            if !given && self.lone_shines.iter().all(|o| o.at.distance(s.centre) > ONE_FIRE) {
                self.lone_shines.push(LoneShine { card, at: s.centre, range: reach(s.sides()[2]), color });
            }
        }

        let lit = |at: Vec3| lamps.iter().any(|l| l.at.distance(at) <= CONE.1);
        let hung = |at: Vec3| near(at, CONE.0).any(|(_, s)| s.kind == Kind::Fixture && s.nearest(at).distance(at) <= CONE.0);
        self.cones = self.beams.iter().filter(|(_, at)| lit(**at) && hung(**at)).map(|(e, _)| *e).collect();

        for (fixture, place) in lamps.iter_mut().filter_map(|l| l.fixture.as_mut()) {
            let Some(stand) = self.shapes.get(fixture) else { continue };
            let off = |h: &Stand| stand.nearest(h.centre).distance(h.centre);
            let halos = near(stand.centre, stand.half.length() + HALO_REACH).filter(|(_, h)| h.kind == Kind::Halo).map(|(_, h)| (off(h), h.centre));
            if let Some((_, at)) = halos.filter(|(d, _)| *d <= HALO_REACH).min_by(|a, b| a.0.total_cmp(&b.0)) {
                *place = at;
            }
        }

        self.wanted.clear();
        self.fixtures = lamps.iter().filter(|l| !l.stage).filter_map(|l| Some((l.entity, l.fixture?))).collect();
        // What a real lamp shines from gives no light besides the lamp's.
        let counted: HashSet<Entity> = self.fixtures.values().map(|f| f.0).collect();
        for i in 0..lamps.len() {
            let lamp = lamps[i];
            let mut given = Given { share: 1.0, stage: lamp.stage };
            if lamp.stage {
                let about = 0.5 * lamp.range;
                let (mut real, mut all) = (0.0, gives(lamp.power, 0.0, lamp.range, about));
                for (j, other) in lamps.iter().enumerate().filter(|(j, o)| *j != i && o.shown) {
                    let gets = gives(other.power, other.at.distance(lamp.at), other.range, about);
                    // Either way round it is one answer.
                    let (a, b) = if i < j { (&lamp, other) } else { (other, &lamp) };
                    if gets > 0.0 && sees(a.entity, b.entity, a.at, b.at, None) {
                        all += gets;
                        real += if other.stage { 0.0 } else { gets };
                    }
                }
                for &(e, s) in near(lamp.at, lamp.range + about) {
                    let Kind::Glow(power) = s.kind else { continue };
                    if counted.contains(&e) {
                        continue;
                    }
                    let to = s.nearest(lamp.at);
                    let gets = gives(power, to.distance(lamp.at), lamp.range, about);
                    if gets > 0.0 && sees(lamp.entity, e, lamp.at, to, s.reference) {
                        all += gets;
                        real += gets;
                    }
                }
                lamps[i].real_part = if all > 0.0 { real / all } else { 0.0 };
                given.share = share(lamps[i].real_part, kept);
            }
            self.wanted.insert(lamp.entity, given.share);
            let held = self.judged.entry(lamp.entity).or_insert(given);
            held.stage = given.stage;
        }
        let there: HashSet<Entity> = lamps.iter().map(|l| l.entity).collect();
        self.judged.retain(|e, _| there.contains(e));
        self.seen.retain(|(a, b), _| there.contains(a) && (there.contains(b) || self.shapes.contains_key(b)));
    }
}

/// How much light a glowing surface gives, or none: what the tracer lists as glowing (layout.rs
/// `FLAG_GLOWS`) and is no painted air, nor painted soot or shade: a hearth's own shape is a fire's by its name only
/// [observed: `NVCraftsmanFireplace`, `NV_FirePitA`].
fn glow(m: &NifMaterial, model: Option<&str>) -> Option<f32> {
    let b = &m.base;
    if matches!(b.alpha_mode, AlphaMode::Multiply) || m.extension.shade_card.is_some() {
        return None;
    }
    let most = |c: LinearRgba| c.red.max(c.green).max(c.blue);
    let through = matches!(b.alpha_mode, AlphaMode::Blend | AlphaMode::Add | AlphaMode::Premultiplied);
    let light = if b.unlit { most(b.base_color.to_linear()) } else { most(b.emissive) };
    if light < GLOWS_FROM || (through && b.unlit && model.is_some_and(|p| named(p, &NO_GLOW))) {
        return None;
    }
    // A flame's or a pane's see-through sheet is a source, but says little about the room.
    Some(if through { 0.0 } else { light })
}

type Shapes<'a> = (Entity, &'a MeshMaterial3d<NifMaterial>, &'a GlobalTransform, &'a Aabb, Has<LightFixture>, Option<&'a RefVisual>);
type NewShapes = (Or<(Changed<MeshMaterial3d<NifMaterial>>, Added<Aabb>, Added<LightFixture>)>, Without<super::shine::Bulb>);
type Lamps<'a> = (Entity, &'a GlobalTransform, &'a InheritedVisibility, &'a SessionLight, Option<&'a PointLight>, Option<&'a SpotLight>, Option<&'a RefVisual>);
type AnyLamp = (Or<(With<PointLight>, With<SpotLight>)>, Without<PlayerFlashlight>);
type NewLamps = (With<SessionLight>, Or<(Added<PointLight>, Added<SpotLight>, Changed<InheritedVisibility>)>);

#[derive(SystemParam)]
pub(super) struct Things<'w, 's> {
    shapes: Query<'w, 's, Shapes<'static>, NewShapes>,
    emitters: Query<'w, 's, (Entity, &'static GlobalTransform, &'static ModelEmitter, Option<&'static RefVisual>), Added<ModelEmitter>>,
    addons: Query<'w, 's, (Entity, &'static GlobalTransform, &'static AddonEmitter, Option<&'static RefVisual>), Added<AddonEmitter>>,
    burning: Query<'w, 's, (&'static GlobalTransform, Option<&'static ModelEmitter>, Option<&'static AddonEmitter>)>,
    effects: Option<Res<'w, nvf_play::sfx::Sfx>>,
    particles: Option<Res<'w, Particles>>,
    lamps: Query<'w, 's, Lamps<'static>, AnyLamp>,
    new_lamps: Query<'w, 's, (), NewLamps>,
    shown: Query<'w, 's, &'static InheritedVisibility>,
    camera: Query<'w, 's, Option<&'static Exposure>, crate::fly::WorldCamera>,
    materials: Res<'w, Assets<NifMaterial>>,
    emittance: Option<Res<'w, crate::emittance::EmittanceState>>,
    world: Option<Res<'w, WorldData>>,
    phys: Option<ResMut<'w, PhysState>>,
    pairs: Option<Res<'w, super::shine::Shines>>,
    time: Res<'w, Time<Real>>,
}

/// In `Last`, where the frame's transforms are settled.
pub(super) fn judge(
    mut sources: ResMut<LampSources>,
    mut things: Things,
    mut gone: RemovedComponents<MeshMaterial3d<NifMaterial>>,
    mut gone_emitters: RemovedComponents<ModelEmitter>,
    mut gone_addons: RemovedComponents<AddonEmitter>,
    mut gone_lamps: RemovedComponents<SessionLight>,
) {
    let sources = &mut *sources;
    let world = things.world.as_deref();
    for entity in gone.read().chain(gone_emitters.read()).chain(gone_addons.read()) {
        sources.dirty |= sources.shapes.remove(&entity).is_some();
        sources.flames.remove(&entity);
        sources.blazes.remove(&entity);
        sources.shines.remove(&entity);
        sources.beams.remove(&entity);
        sources.cones.remove(&entity);
    }
    sources.dirty |= gone_lamps.read().count() > 0;
    for (entity, material, at, aabb, fixture, reference) in &things.shapes {
        let reference = reference.map(|r| r.0);
        let model = reference.and_then(|r| {
            // Asked again while the world's data is not there: only its own word is kept.
            let w = world?;
            let model = sources.models.entry(r).or_insert_with(|| {
                let p = w.index.placement(w.lo, w.schema, r)?;
                fnv_world::placed::base_object(w.lo, w.schema, p.base?)?.model
            });
            model.as_deref()
        });
        // The lamp shadows' tag also takes in what is only called a light. A light's own model has its
        // light by its base.
        let lamp = fixture && model.is_none_or(|m| is_fixture_model(m) && !named(m, &NO_LAMP));
        if model.is_some_and(flame) {
            sources.flames.insert(entity);
        }
        let outside = things.emittance.as_ref().is_some_and(|e| e.drives(material.0.id()));
        let material = things.materials.get(&material.0);
        let shine = material.and_then(|m| m.extension.painted);
        let painted = shine.map(|p| p.kind);
        sources.dirty |= match painted {
            Some(PaintedLight::Beam) => sources.beams.insert(entity, at.translation()).is_none(),
            _ => sources.beams.remove(&entity).is_some(),
        };
        let lone = shine.filter(|p| p.kind != PaintedLight::Beam && !outside).and_then(|p| {
            let c = p.full;
            let most = c.red.max(c.green).max(c.blue);
            let card = Stand::of(at, aabb, Kind::Halo, reference)?;
            let [_, b, long] = card.sides();
            (most > 0.0 && long <= SHINE_CARD.0 && b >= SHINE_CARD.1 * long).then(|| (card, [c.red, c.green, c.blue].map(|v| v / most)))
        });
        sources.dirty |= match lone {
            Some(card) => sources.shines.insert(entity, card).is_none(),
            None => sources.shines.remove(&entity).is_some(),
        };
        let kind = match painted {
            Some(PaintedLight::Halo) => Some(Kind::Halo),
            Some(_) => None,
            None if lamp => Some(Kind::Fixture),
            None => material.and_then(|m| glow(m, model)).map(Kind::Glow),
        };
        let stand = kind.and_then(|k| Stand::of(at, aabb, k, reference)).and_then(|mut s| {
            let [_, b, c] = s.sides();
            if let Kind::Glow(light) = &mut s.kind {
                // A strip or a pane may be long, but a box that holds half the room says nothing.
                if b > FIXTURE_RADIUS {
                    return None;
                }
                *light *= GLOW_GAIN * 4.0 * b * c;
            }
            Some(s)
        });
        sources.dirty |= match stand {
            Some(s) => {
                // A flame's sheet: its light is counted as none (`glow`).
                if s.kind == Kind::Glow(0.0) && model.is_some_and(|m| burns(m) && !named(m, &NO_FIRE)) {
                    let [_, b, c] = s.sides();
                    sources.blazes.insert(entity, (b * 2.0 * c).sqrt());
                }
                sources.shapes.insert(entity, s);
                true
            }
            None => sources.shapes.remove(&entity).is_some(),
        };
    }
    for (entity, at, emitter, reference) in &things.emitters {
        if named(&emitter.path, &FLAMES) {
            sources.flames.insert(entity);
            let point = Aabb { center: Vec3::ZERO.into(), half_extents: Vec3::ZERO.into() };
            if let Some(s) = Stand::of(at, &point, Kind::Flame, reference.map(|r| r.0)) {
                sources.shapes.insert(entity, s);
                sources.dirty = true;
                if reference.is_some() && !named(&emitter.path, &NO_FIRE) {
                    sources.blazes.insert(entity, 0.0);
                }
            }
        }
    }
    // The game's own fires (fxfiresmall01, a barrel's) are add-on nodes: an effect's model shown there.
    for (entity, at, addon, reference) in &things.addons {
        let effect = things.effects.as_ref().and_then(|s| s.forms.addons.get(&addon.index)).and_then(|a| a.model.as_deref());
        let Some(reference) = reference.map(|r| r.0).or(addon.reference()).filter(|_| effect.is_some_and(burns)) else { continue };
        let point = Aabb { center: Vec3::ZERO.into(), half_extents: Vec3::ZERO.into() };
        if let Some(s) = Stand::of(at, &point, Kind::Flame, Some(reference)) {
            sources.flames.insert(entity);
            sources.shapes.insert(entity, s);
            sources.blazes.insert(entity, 0.0);
            sources.dirty = true;
        }
    }

    let pairs = things.pairs.as_ref().map_or(0, |p| p.state());
    if sources.pairs != pairs {
        (sources.pairs, sources.dirty) = (pairs, true);
        sources.seen.retain(|(a, b), _| a != b);
    }
    let kept = tuned("stage-lamp", SHARE);
    sources.dirty |= sources.kept != kept;
    let dt = things.time.delta_secs();
    sources.since += dt;
    let new = !things.new_lamps.is_empty();
    let late = !sources.dirty && AGAIN.get(sources.again).is_some_and(|t| sources.since >= *t);
    if new || late || (sources.dirty && sources.since >= PAUSE) {
        if late {
            sources.again += 1;
            // What is in the way has come since, or gone.
            sources.seen.clear();
        } else {
            (sources.since, sources.again) = (0.0, 0);
        }
        (sources.dirty, sources.kept) = (false, kept);
        look(sources, &mut things, kept, late && sources.again == AGAIN.len());
    }
    sources.ease(dt);
}

/// The cones of lamps are not drawn, whatever their colour, where no lit air is painted: their lamps light the air.
pub(super) fn hide_cones(mut commands: Commands, sources: Res<LampSources>, layers: Query<Has<RenderLayers>>, mut hidden: Local<HashSet<Entity>>) {
    let hides = super::on() && painted_share(PaintedLight::Beam) == Some(0.0);
    let cone = |e: &Entity| hides && sources.cones.contains(e);
    hidden.retain(|e| {
        let stays = cone(e);
        if let Some(mut shape) = (!stays).then(|| commands.get_entity(*e).ok()).flatten() {
            shape.try_remove::<RenderLayers>();
        }
        stays
    });
    for &e in sources.cones.iter().filter(|e| cone(e)) {
        if !hidden.contains(&e) && layers.get(e).is_ok_and(|other| !other) {
            commands.entity(e).try_insert(RenderLayers::none());
            hidden.insert(e);
        }
    }
}

/// What stands in a light's way: what stops a sound does, but for the game's see-through walls [observed: the gratings under
/// the Divide's ceiling lamps].
fn light_filter() -> fnv_phys::Filter {
    let mut filter = nvf_play::occlusion::sound_filter();
    filter.exclude_layers.insert(fnv_phys::layers::TRANSPARENT);
    filter
}

/// Collect the lights and judge them.
fn look(sources: &mut LampSources, things: &mut Things, kept: f32, tell: bool) {
    let exposure = things.camera.single().ok().flatten().copied().unwrap_or_default().exposure();
    // An emitter's place in its model is known once it has given birth.
    for (e, s) in sources.shapes.iter_mut().filter(|(_, s)| s.kind == Kind::Flame) {
        let (Ok((at, model, addon)), Some(particles)) = (things.burning.get(*e), &things.particles) else { continue };
        let hearth = model.and_then(|m| particles.hearth(*e, m)).or_else(|| addon.and_then(|a| particles.addon_hearth(a)));
        if let Some(hearth) = hearth {
            s.centre = at.transform_point(hearth.at);
            if let Some(size) = sources.blazes.get_mut(e) {
                *size = hearth.size;
            }
        }
    }
    let mut lamps = Vec::new();
    for (entity, at, shown, session, point, spot, reference) in &things.lamps {
        let (color, intensity, range) = match (point, spot) {
            (Some(p), _) => (p.color, p.intensity, p.range),
            (None, Some(s)) => (s.color, s.intensity, s.range),
            (None, None) => continue,
        };
        let base = sources.bases.entry(session.base()).or_insert_with(|| {
            let found = things.world.as_deref().and_then(|w| fnv_world::placed::base_object(w.lo, w.schema, session.base()));
            let (edid, model) = found.map(|b| (b.edid.unwrap_or_default(), b.model.is_some())).unwrap_or_default();
            Base { role: role(&edid), edid, model, flickers: matches!(session.motion(), Some(LightMotion::Flicker | LightMotion::FlickerSlow)) }
        });
        let srgb = color.to_srgba();
        let (named_fire, fire_coloured) = (fire_named(&base.edid), fire_coloured([srgb.red, srgb.green, srgb.blue]));
        let light = super::lights::luma(super::lights::lamp_light(color.to_linear(), intensity, exposure));
        lamps.push(Placed {
            entity,
            at: at.translation(),
            range,
            power: light * super::lights::LAMP_GAIN * 0.1222 * range * range,
            shown: shown.get(),
            stage: !base.model && base.role.is_some(),
            source: if base.model { Source::Model } else { Source::None },
            distance: 0.0,
            fixture: None,
            reference: reference.map(|r| r.0),
            filler: base.role.is_some(),
            fire: named_fire || (base.flickers && fire_coloured),
            named_fire,
            fire_coloured,
            part: things.pairs.as_ref().and_then(|p| p.part_of(entity)),
            sole: things.pairs.as_ref().is_some_and(|p| p.sole(entity)),
            real_part: 1.0,
        });
    }
    if things.world.is_none() {
        // Nothing was looked up: asked again.
        sources.bases.clear();
    }
    // The same order whatever the tables': which way round a pair is asked goes by it.
    lamps.sort_by_key(|l| l.entity);
    let filter = light_filter();
    let shown = &things.shown;
    let mut phys = things.phys.as_mut().map(|p| p.bypass_change_detection());
    let open = |from: Vec3, to: Vec3, own: Option<u32>| {
        let Some(phys) = phys.as_deref_mut() else { return true };
        let way = to - from;
        let length = way.length();
        if length <= 2.0 * SIGHT_GAP {
            return true;
        }
        let dir = way / length;
        let mut filter = filter.clone();
        filter.exclude.extend(own.map(Key::Ref));
        phys.ray(nvf_play::space::to_game(from + dir * SIGHT_GAP), nvf_play::space::to_game(dir), length - 2.0 * SIGHT_GAP, filter).is_none()
    };
    sources.judge(&mut lamps, kept, |e| shown.get(e).is_ok_and(|v| v.get()), open);
    if tell && crate::dev_aids::var(AID).is_some() {
        for f in &sources.lone {
            info!("path tracing lone fire at {:.0?} range {:.0}", nvf_play::space::to_game(f.at), f.range);
        }
        for s in &sources.lone_shines {
            info!("path tracing lone shine at {:.0?} range {:.0} colour {:.2?}", nvf_play::space::to_game(s.at), s.range, s.color);
        }
        for l in &lamps {
            let Ok((_, _, _, session, .., reference)) = things.lamps.get(l.entity) else { continue };
            let base = sources.bases.get(&session.base());
            let reference = reference.map_or(0, |r| r.0);
            info!(
                "path tracing lamp {reference:08X} base {:08X} {} fire {} from {:.0?} role {:?} source {:?} at {:.0} fixture {:?} pos {:.0?} range {:.0} power {:.0} shown {} real part {:.2} share {:.2}",
                session.base(),
                base.map_or("?", |b| b.edid.as_str()),
                sources.flame(l.entity),
                sources.hearths(l.entity).iter().map(|(_, at)| nvf_play::space::to_game(*at)).collect::<Vec<_>>(),
                base.and_then(|b| b.role),
                l.source,
                l.distance,
                sources.fixture_of(l.entity).map(|(_, at)| nvf_play::space::to_game(at).map(f32::round)),
                nvf_play::space::to_game(l.at),
                l.range,
                l.power,
                l.shown,
                l.real_part,
                sources.wanted.get(&l.entity).copied().unwrap_or(1.0),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_role_is_a_word_of_the_editor_id() {
        for (id, want) in [
            ("OurLadyHopeRedAmbient", Some(Role::Ambient)),
            ("Vault87RadiatedAmbi", Some(Role::Ambient)),
            ("MetroOfficeFluorescentAMB", Some(Role::Ambient)),
            ("LightFungusStalkYellowAMB", Some(Role::Ambient)),
            ("ShackLightFill02Warm", Some(Role::Fill)),
            ("VaultKickerBlue", Some(Role::Rim)),
            ("CaveRim", Some(Role::Rim)),
            ("ShackLightKeyWarm", None),
            ("FillmoreLamp", None),
            ("ChamberLight", None),
            ("PrimmTrimLight", None),
            ("", None),
        ] {
            assert_eq!(role(id), want, "{id}");
        }
    }

    #[test]
    fn a_hearths_painted_soot_is_no_flame() {
        let sheet = |alpha_mode, shade_card| {
            let mut m = NifMaterial::default();
            (m.base.unlit, m.base.alpha_mode, m.base.base_color) = (true, alpha_mode, Color::WHITE);
            m.extension.shade_card = shade_card;
            glow(&m, Some("nvcraftsmanfireplace.nif"))
        };
        assert_eq!(sheet(AlphaMode::Add, None), Some(0.0), "a flame's sheet");
        assert_eq!(sheet(AlphaMode::Blend, None), Some(0.0));
        assert_eq!(sheet(AlphaMode::Multiply, None), None, "the soot over a hearth");
        assert_eq!(sheet(AlphaMode::Blend, Some(1.0)), None, "the shade in a fire pit");
    }

    #[test]
    fn nothing_is_known_of_a_base_before_the_worlds_data_is_there() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<LampSources>();
        world.init_resource::<Assets<NifMaterial>>();
        world.init_resource::<Time<Real>>();
        world.spawn((MeshMaterial3d::<NifMaterial>::default(), GlobalTransform::IDENTITY, Aabb::default(), RefVisual(0x1234)));
        world.run_system_once(judge).unwrap();
        let sources = world.resource::<LampSources>();
        assert!(sources.models.is_empty() && sources.bases.is_empty(), "no answer is kept that nobody gave");
    }

    #[test]
    fn a_beam_or_a_switch_is_no_lamp_and_painted_air_no_glow() {
        for m in [r"effects\fxlightbeambrt04.nif", r"effects\ambient\fxlightdustparticles01.nif", r"clutter\lightswitch01.nif", r"effects\indfxlightrays01.nif"] {
            assert!(is_fixture_model(m) && named(m, &NO_LAMP), "{m}");
        }
        for m in [r"clutter\lights\nvvlightr01.nif", r"clutter\hotellamp.nif"] {
            assert!(is_fixture_model(m) && !named(m, &NO_LAMP), "{m}");
        }
    }

    struct Room {
        sources: LampSources,
        world: World,
        lamps: Vec<Placed>,
    }

    impl Room {
        fn new() -> Room {
            Room { sources: LampSources::default(), world: World::new(), lamps: Vec::new() }
        }

        fn shape(&mut self, at: Vec3, half: f32, kind: Kind) {
            let aabb = Aabb { center: Vec3::ZERO.into(), half_extents: Vec3::splat(half).into() };
            let s = Stand::of(&GlobalTransform::from_translation(at), &aabb, kind, None).unwrap();
            self.sources.shapes.insert(self.world.spawn_empty().id(), s);
        }

        fn lamp(&mut self, at: Vec3, power: f32, stage: bool) {
            self.lamps.push(Placed { entity: self.world.spawn_empty().id(), at, range: 400.0, power, shown: true, stage, source: Source::None, distance: 0.0, fixture: None, reference: None, filler: stage, fire: false, named_fire: false, fire_coloured: false, part: None, sole: false, real_part: 1.0 });
        }

        /// The lights as given, with a wall at x = `wall`.
        fn judge(&mut self, wall: f32) -> Vec<Given> {
            let mut lamps = self.lamps.clone();
            self.sources.judge(&mut lamps, 0.3, |_| true, |a, b, _| (a.x < wall) == (b.x < wall));
            lamps.iter().map(|l| self.sources.given(l.entity)).collect()
        }
    }

    const FAR: f32 = 1e9;

    #[test]
    fn a_light_with_a_shining_part_is_real_but_a_wide_filler_is_not() {
        let mut r = Room::new();
        for x in [0.0, 5000.0, 10_000.0, 15_000.0] {
            r.lamp(Vec3::new(x, 0.0, 0.0), 1000.0, x > 0.0);
        }
        for (lamp, up) in r.lamps.iter_mut().zip([300.0, 40.0, 40.0, 100.0]) {
            lamp.part = Some((lamp.at + Vec3::Y * up, 7));
        }
        // A key light under its tube; a wide filler; two small ones, near and not.
        (r.lamps[2].range, r.lamps[3].range) = (81.0, 81.0);
        let stage = |r: &mut Room| r.judge(FAR).iter().map(|g| g.stage).collect::<Vec<_>>();
        assert_eq!(stage(&mut r), [false, true, false, true]);
        assert!(r.sources.by_part(r.lamps[0].entity) && r.sources.fixture_of(r.lamps[0].entity).is_none());
        // Not through a wall.
        let mut r = Room::new();
        r.lamp(Vec3::ZERO, 1000.0, false);
        r.lamps[0].part = Some((Vec3::X * 50.0, 7));
        assert!(r.judge(10.0)[0].stage);
    }

    #[test]
    fn a_light_with_a_fixture_a_flame_or_a_glow_in_reach_is_real() {
        let mut r = Room::new();
        r.shape(Vec3::ZERO, 10.0, Kind::Fixture);
        r.shape(Vec3::new(2000.0, 0.0, 0.0), 10.0, Kind::Glow(0.0));
        r.shape(Vec3::new(4000.0, 0.0, 0.0), 0.0, Kind::Flame);
        for (x, y) in [(0.0, -170.0), (0.0, -171.0), (2000.0, 106.0), (2000.0, 107.0), (4000.0, 160.0), (6000.0, 0.0)] {
            r.lamp(Vec3::new(x, y, 0.0), 1.0, false);
        }
        assert_eq!(r.judge(FAR).iter().map(|g| g.stage).collect::<Vec<_>>(), [false, true, false, true, false, true]);
        let places: Vec<_> = r.lamps.iter().map(|l| r.sources.fixture_of(l.entity).map(|f| f.1.x)).collect();
        assert_eq!(places, [Some(0.0), None, Some(2000.0), None, Some(4000.0), None], "each with what it shines from");
    }

    #[test]
    fn a_beam_at_a_lamp_with_its_light_is_its_cone() {
        let mut r = Room::new();
        // A lamp with its light under it; a projector whose light is far off; a light by no lamp.
        for (x, down, lamp) in [(0.0, 85.0, true), (2000.0, 114.0, true), (4000.0, 0.0, false)] {
            if lamp {
                r.shape(Vec3::new(x, 0.0, 0.0), 10.0, Kind::Fixture);
            }
            r.lamp(Vec3::new(x, -down, 0.0), 1000.0, false);
            let beam = r.world.spawn_empty().id();
            r.sources.beams.insert(beam, Vec3::new(x, 0.0, 0.0));
        }
        r.judge(FAR);
        let cones: Vec<_> = r.sources.cones.iter().map(|e| r.sources.beams[e].x).collect();
        assert_eq!(cones, [0.0]);
    }

    #[test]
    fn a_fire_is_known_by_its_lights_name_or_colour() {
        for id in ["FireBrightOrange", "Fire420", "OVSewerProxyBarrel02Fire512", "RepConFire", "NVDLC04FireBrightOrangeKey", "FireAmbDark"] {
            assert!(fire_named(id), "{id}");
        }
        for id in ["CampSearchlightFirehouse", "LamplightInteriorWarm", "DecemberLight", "FirestationKey", ""] {
            assert!(!fire_named(id), "{id}");
        }
        let of = |c: [u8; 3]| fire_coloured(c.map(|v| v as f32 / 255.0));
        assert!([[255, 142, 17], [255, 159, 64], [174, 106, 38], [255, 75, 35], [70, 49, 21]].into_iter().all(of));
        assert!(![[222, 202, 141], [100, 134, 131], [255, 255, 221], [242, 209, 134], [0, 0, 0], [184, 79, 219]].into_iter().any(of));
    }

    #[test]
    fn a_fires_light_that_hangs_between_two_torches_shines_from_both() {
        let mut r = Room::new();
        for x in [0.0, 500.0] {
            r.shape(Vec3::new(x, 0.0, 0.0), 0.0, Kind::Flame);
        }
        r.sources.flames = r.sources.shapes.keys().copied().collect();
        for (x, fire) in [(220.0, true), (220.0, false), (1000.0, true), (40.0, false)] {
            r.lamp(Vec3::new(x, 0.0, 0.0), 1.0, false);
            let l = r.lamps.last_mut().unwrap();
            (l.fire, l.fire_coloured) = (fire, fire);
        }
        let stage: Vec<_> = r.judge(FAR).iter().map(|g| g.stage).collect();
        assert_eq!(stage, [false, true, true, false]);
        let from = |r: &Room, i: usize| r.sources.hearths(r.lamps[i].entity).iter().map(|h| h.1.x).collect::<Vec<_>>();
        assert_eq!((from(&r, 0), from(&r, 1), from(&r, 2), from(&r, 3)), (vec![0.0, 500.0], vec![], vec![], vec![]));
        let fires: Vec<_> = r.lamps.iter().map(|l| r.sources.flame(l.entity)).collect();
        assert_eq!(fires, [true, false, false, false], "a room's light by a flame is none of its");
        // Another fire's light by the first torch has that one, and stays where it is.
        r.lamp(Vec3::new(0.0, 50.0, 0.0), 1.0, false);
        let l = r.lamps.last_mut().unwrap();
        (l.fire, l.fire_coloured) = (true, true);
        r.judge(FAR);
        assert_eq!((from(&r, 0), from(&r, 4)), (vec![500.0], vec![]));
        assert!(r.sources.flame(r.lamps[4].entity));
        // Not through a wall.
        r.sources.seen.clear();
        r.judge(300.0);
        assert!(from(&r, 0).is_empty() && !r.sources.flame(r.lamps[0].entity));
    }

    /// The fire bowls and the camp fires of over 400 places lit nothing.
    #[test]
    fn a_fire_without_a_light_gets_one_by_its_flames_size() {
        let mut r = Room::new();
        for (x, size) in [(0.0, 50.0), (60.0, 100.0), (2000.0, 3.0), (4000.0, 500.0), (6000.0, 0.0), (8000.0, 50.0), (10_000.0, 50.0), (12_000.0, 80.0)] {
            r.shape(Vec3::new(x, 0.0, 0.0), 0.0, Kind::Flame);
            let e = *r.sources.shapes.iter().find(|(_, s)| s.centre.x == x).unwrap().0;
            r.sources.flames.insert(e);
            r.sources.blazes.insert(e, size);
        }
        // One is lit by a fire's light 300 units away, another only by the room's, the last by its own.
        for (x, fire) in [(8300.0, true), (10_050.0, false), (12_040.0, true)] {
            r.lamp(Vec3::new(x, 0.0, 0.0), 1.0, false);
            let l = r.lamps.last_mut().unwrap();
            (l.fire, l.fire_coloured) = (fire, fire);
        }
        r.judge(FAR);
        let lone: Vec<_> = r.sources.lone_fires().iter().map(|f| (f.at.x, f.range)).collect();
        assert_eq!(lone, [(4000.0, 1024.0), (60.0, 700.0), (10_000.0, 350.0), (2000.0, 120.0)], "the largest first, one for two flames of a fire, none before the size is known");
        assert_eq!(r.sources.lone_fires()[1].at.y, 50.0, "in the middle of its flame, as the game's hang 57 over a barrel's");
        assert_eq!(r.lamps.iter().map(|l| r.sources.fire_reach(l.entity)).collect::<Vec<_>>(), [0.0, 0.0, 560.0], "its own light reaches as far as one it would get");
    }

    /// The Divide's temple hangs its lamps over gratings.
    #[test]
    fn a_grating_does_not_hide_a_lamp_but_a_wall_does() {
        let skipped = light_filter().exclude_layers;
        assert!(skipped.contains(fnv_phys::layers::TRANSPARENT) && !skipped.contains(fnv_phys::layers::STATIC));
    }

    /// Big MT's weather machines.
    #[test]
    fn a_painted_shine_without_a_light_is_one() {
        let mut r = Room::new();
        for (x, own) in [(0.0, true), (75.0, true), (2000.0, true), (4000.0, true), (6000.0, false)] {
            r.shape(Vec3::new(x, 0.0, 0.0), 64.0, Kind::Halo);
            let (e, s) = r.sources.shapes.iter().find(|(_, s)| s.centre.x == x).map(|(e, s)| (*e, *s)).unwrap();
            if own {
                r.sources.shines.insert(e, (s, [1.0; 3]));
            }
        }
        r.shape(Vec3::ZERO, 1500.0, Kind::Fixture);
        r.lamp(Vec3::new(2300.0, 0.0, 0.0), 1.0, false);
        r.shape(Vec3::new(4100.0, 0.0, 0.0), 10.0, Kind::Fixture);
        r.judge(FAR);
        let lone: Vec<_> = r.sources.lone_shines().iter().map(|s| (s.at.x, s.range)).collect();
        assert_eq!(lone.len(), 1, "one for two cards of one shine; a light, a lamp or what colours it from outside is the source of the others: {lone:?}");
        assert!(lone[0].0 <= 75.0 && lone[0].1 == 448.0, "{lone:?}");
    }

    #[test]
    fn a_fixture_behind_a_wall_is_no_source() {
        let mut r = Room::new();
        r.shape(Vec3::ZERO, 10.0, Kind::Fixture);
        r.lamp(Vec3::new(100.0, 0.0, 0.0), 1.0, false);
        assert!(!r.judge(FAR)[0].stage);
        r.sources.seen.clear();
        assert!(r.judge(50.0)[0].stage);
    }

    #[test]
    fn a_role_makes_a_stage_light_beside_its_fixture_and_its_share_goes_by_the_real_light() {
        let mut r = Room::new();
        r.shape(Vec3::ZERO, 10.0, Kind::Fixture);
        r.lamp(Vec3::new(0.0, 20.0, 0.0), 1.0, true);
        assert_eq!(r.judge(FAR)[0], Given { share: 1.0, stage: true }, "nothing real: whole, but no lamp");
        // Another room's lamp changes nothing, this one's does.
        r.shape(Vec3::new(210.0, 0.0, 0.0), 10.0, Kind::Fixture);
        r.lamp(Vec3::new(200.0, 0.0, 0.0), 10.0, false);
        r.judge(100.0);
        assert_eq!(r.sources.wanted[&r.lamps[0].entity], 1.0);
        r.sources.seen.clear();
        r.judge(FAR);
        assert_eq!(r.sources.wanted[&r.lamps[0].entity], 0.3);
        assert_eq!(r.sources.wanted[&r.lamps[1].entity], 1.0);
    }

    #[test]
    fn a_painted_halo_is_no_source_and_tells_where_the_bulb_is() {
        let mut r = Room::new();
        r.shape(Vec3::ZERO, 10.0, Kind::Fixture);
        r.shape(Vec3::new(0.0, -30.0, 0.0), 0.0, Kind::Halo);
        r.shape(Vec3::new(2000.0, 0.0, 0.0), 0.0, Kind::Halo);
        r.lamp(Vec3::new(0.0, -60.0, 0.0), 1.0, false);
        r.lamp(Vec3::new(2000.0, 0.0, 0.0), 1.0, false);
        assert_eq!(r.judge(FAR).iter().map(|g| g.stage).collect::<Vec<_>>(), [false, true]);
        assert_eq!(r.sources.fixture_of(r.lamps[0].entity).map(|f| f.1), Some(Vec3::new(0.0, -30.0, 0.0)));
    }

    #[test]
    fn stage_lights_are_switched_off_or_given_as_placed() {
        let (stage, real) = (Given { share: 0.3, stage: true }, Given::WHOLE);
        assert_eq!([0.0, 1.0, 2.0].map(|f| stage.by(f)), [Given { share: 0.0, stage: true }, stage, real]);
        assert_eq!([0.0, 1.0, 2.0].map(|f| real.by(f)), [real; 3]);
    }

    #[test]
    fn a_glowing_surface_lights_a_room_too() {
        let mut r = Room::new();
        r.lamp(Vec3::ZERO, 1.0, true);
        r.shape(Vec3::new(300.0, 0.0, 0.0), 10.0, Kind::Glow(100.0));
        r.judge(FAR);
        assert_eq!(r.sources.wanted[&r.lamps[0].entity], 0.3);
    }

    #[test]
    fn the_share_is_whole_with_no_real_light_and_goes_over_without_a_step() {
        assert_eq!((share(0.0, 0.3), share(0.5, 0.3), share(1.0, 0.3), share(0.0, 2.0)), (1.0, 0.5, 0.3, 1.0));
        for i in 0..=100 {
            let real = i as f32 / 100.0;
            assert!(real + (1.0 - real) * share(real, 0.3) >= 0.75 - 1e-6, "{real}: no place loses more than a quarter");
        }

        let mut r = Room::new();
        r.lamp(Vec3::ZERO, 1.0, true);
        assert_eq!(r.judge(FAR)[0].share, 1.0, "its share at once");
        r.shape(Vec3::new(300.0, 0.0, 0.0), 10.0, Kind::Glow(100.0));
        assert_eq!(r.judge(FAR)[0].share, 1.0, "then slowly");
        r.sources.ease(1.0 / 60.0);
        let first = r.sources.given(r.lamps[0].entity).share;
        assert!(first < 1.0 && first > 0.97, "{first}");
        for _ in 0..600 {
            r.sources.ease(1.0 / 60.0);
        }
        assert_eq!(r.sources.given(r.lamps[0].entity).share, 0.3);
    }
}
