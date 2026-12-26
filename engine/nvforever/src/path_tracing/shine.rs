//! Lamps that shine [design]: the part of a lit lamp's model that its light comes from is drawn as the
//! source it is, and the light stands in it.
//!
//! The game's lamps are models with a light set near them by hand: the glass is painted bright at best,
//! and the light hangs beside, under or over it. Each light has the lamp whose shining part is nearest
//! ([`Shines::pair`]); the shining ones of a lamp's shapes are found by what they are ([`part`]):
//!
//! - what gives light in the file: a glow map, an emissive colour, an unlit solid shape. Of the lights
//!   with a lamp beside them some three in four have one of these [observed: FalloutNV.esm, the
//!   interiors, and the models named in light_shadows.rs `FIXTURE_WORDS`];
//! - else a floodlight's painted tubes, or a bright pale patch of the shape's own picture: a lens in a painted housing (nvf-assets
//!   texture.rs `TexelStats::lens`).
//!
//! A model named as switched off has no such lens, whatever its picture. A blended unlit card never
//! shines: that is the painted glow round a lamp, not its glass; but beside a large pale lens it says
//! where the light comes out.
//!
//! **A bulb** ([`hang`]) for a lamp with none of these (the saloon's gooseneck lamps, the green street
//! lights, the hotels' desk lamps): a small sphere in the hollow of its shade, or under the head it holds
//! out, where the mesh has such a place (nvf-assets lamp_hollow.rs) and the light hangs before it. A lamp
//! without a place, or without a light, has none; one whose light is off hides it.
//!
//! **In the picture and to rays** the part takes the light's colour and a brightness from its strength
//! and the part's size, of this instance alone and of this frame: the word goes in the shape's `MeshTag`
//! (surface_pt.wesl `nvf_lamp_shine`) and in its `PtInstance` (material.wgsl `pt_shine`). The lamp stands
//! for its light, as for `PT_FLAG_HAS_LAMP`.
//!
//! **The light** is moved to the part's middle and takes its size ([`Shines::place`]). Where the lamp's own
//! housing closes one side (nvf-assets lamp_outlook.rs), it goes before the opening instead and shines only
//! on what that faces, in a cone: rays toward a lamp pass its fixture, and from within the light would fall
//! through the metal on the housing's own outside and the ceiling. Where the mesh does not tell, or the
//! light hangs behind the opening, it stays where the game has it ([`stands`]). One that hangs far
//! below its lamp, right under it, goes up into it outdoors, as a street light shines from its head and not out of
//! the air beside its pole ([`lifted`]); lights.rs then gives it the range and the strength to light the ground as
//! before. A hall's ceiling tubes' stays where it is.
//!
//! **A painted beam** that falls from a lamp outdoors tells by its top where the bulb is: it is the place for one
//! where the lamp's own mesh has none ([`beam_top`]). A light with a shining part is no stage light
//! (lamp_source.rs).

use super::lamp_source::LampSources;
use super::kelvin::Source;
use super::lights::{lamp_light, luma};
use super::settings::tuned;
use crate::light_shadows::LightFixture;
use crate::lights::SessionLight;
use crate::world::WorldData;
use bevy::camera::primitives::Aabb;
use bevy::camera::Exposure;
use bevy::ecs::system::SystemParam;
use bevy::mesh::MeshTag;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::light::NotShadowCaster;
use bevy::math::Affine3A;
use bevy::prelude::*;
use bevy::render::view::ColorGrading;
use nvf_assets::lamp_hollow::Spot;
use nvf_assets::lamp_outlook::{Body, Outlook};
use nvf_assets::room_rays::PaintedLight;
use nvf_assets::NifMaterial;
use nvf_play::RefVisual;
use std::sync::Arc;

/// An emissive colour below this is a tint, no light (lamp_source.rs `GLOWS_FROM`).
const GLOWS_FROM: f32 = 0.05;
/// A metal housing whose picture is as bright as this in the mean has no painted tubes that stand out.
const PAINTED_BELOW: f32 = 0.3;
/// The middle side of a shape's half box: past it a picture's pale texels are a wall's, and a part is no
/// lamp's.
const LARGEST: f32 = 64.0;
/// How far a light is moved, game units (lamp_source.rs `FIXTURE_REACH`).
const SNAP_REACH: f32 = 160.0;
/// How far a lamp may be from a light that has no fixture (lamp_source.rs): the saloon's small lights named
/// as ambient hang 28 to 57 units over the lanterns on its tables [observed].
pub(super) const NEAR: f32 = 64.0;
/// Half the length from which a lit shape is a string of lights or a sign, and no one light's bulb. A pale
/// patch's shape is the whole lamp, stand and all.
const LONGEST: f32 = 96.0;
/// A tube is as thin as the first and may be as long as the second [observed: offrmlight02b.nif 121 and 9;
/// signs of that length are 34 and more].
const TUBE: (f32, f32) = (16.0, 128.0);
/// A light that hangs this near to the line straight down from a lamp, and no farther below it, is the
/// lamp's [observed: McCarran's lights hang 145 to 327 under their tubes, the street lights' 230 to 330
/// under their heads]; whether anything is between is lamp_source.rs's to say.
const UNDER: (f32, f32) = (24.0, 360.0);
/// How far under the top of a painted beam its light hangs [observed: the Strip's 334 to 400 units, Freeside's 222].
const IN_BEAM: f32 = 450.0;
/// How near to a beam's top a lamp's own part or place for a bulb is the beam's.
const SAME: f32 = 64.0;
/// The radius of a bulb at a beam's top.
const BEAM_BULB: f32 = 5.0;
/// How near to the place found for a bulb a bulb that is an object of its own takes it [observed: the saloon's
/// gooseneck lamps have lightbulbOnNV or lightbulbOffNV in their shades, 5 units from the place].
const TAKES: f32 = 16.0;
/// Frames between two looks for the lights' lamps.
const LOOKS: u32 = 30;
/// The size of a moved light's source: a filament's to a wide shade's.
const RADII: (f32, f32) = (2.0, 16.0);
/// How far aside a light stands off its lamp's glass at most, toward where the game hangs it: in the
/// glass of a lamp on a wall it skims the wall, and every dent there throws a hard edge [observed: the
/// corridor in Doc Mitchell's house]. Never up or down: over a lantern it would leave the table's gleam
/// [observed: the bar of the Prospector Saloon]. Tune `lamp-off`.
pub(super) const STANDS_OFF: f32 = 40.0;
/// The brightness of a part at its middle, in the picture's linear light [design, by eye]: past white,
/// under what the film curve makes a flat patch of.
const BRIGHTNESS: (f32, f32) = (2.0, 14.0);
/// A part smaller than the first has the more of the least brightness, to the second times: a flame or a
/// filament is hotter than a shade, and has to be told in a lit room by few pixels [design, by eye].
const SMALL: (f32, f32) = (18.0, 2.5);
/// How fast a light's steady brightness is forgotten, by frame: by it a flicker is told from a dim lamp.
const FORGETS: f32 = 0.002;
/// And how it goes with the light's radiance on the part's surface.
const GAIN: f32 = 1.5;
/// The brightness and colour of a lit bulb set into a lamp that no light belongs to: it was put there as
/// one that is on [observed: 0010A400 over the saloon's bar].
const ALONE: (f32, [f32; 3]) = (8.0, [1.0, 0.93, 0.8]);
/// The light such a bulb then gives (tune `lone-bulbs`): that of the nearest lamp with a bulb and a light no
/// further away than the first, cut at the second at most, or else this many times a light of the game's
/// strength 1, cut at the last [design: the game's own beside its lamps are 1 to 2, cut at 160 to 256].
const KIN: (f32, f32) = (2000.0, 256.0);
const NO_KIN: (f32, f32) = (1.5, 200.0);
/// How strong a light is out of its housing's opening, beside the same light all round [design]. Tune
/// `lamp-hood`.
pub(super) const HOOD: f32 = 1.0;
/// And how much further it reaches, as strong near the lamp. The game cuts a light at its range, often where a
/// room's walls begin, and what lit these was the ceiling right over the lamp, by its bounce. Out of a housing
/// that light goes to the walls and the floor itself [design: the walls of a low room come out some 1.3 times
/// as bright as before, and without this at 0.4]. Tune `lamp-far`.
pub(super) const FAR: f32 = 1.4;
/// How far behind a lamp's opening a light may hang and still be the one that shines out of it: many are set
/// into the housing, and some a little over it [design].
const BEHIND: f32 = 24.0;
/// The most outlooks kept: the game has some 200 lamp models.
const OUTLOOKS: usize = 512;
/// How far a part's colour goes from the light's to white.
const WHITE: f32 = 0.35;

/// How a shape's shining part is found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    /// What it emits.
    Lit = 1,
    /// The bright pale texels of its picture.
    Pale = 2,
    /// Not at all: a painted glow, which says where the light comes out.
    Card = 3,
    /// As [`Rule::Pale`], but only in a floodlight ([`Named::Flood`]): its painted tubes. Elsewhere such
    /// texels are the scratches of a lamp's paint.
    Painted = 4,
}

/// The rule for a lamp's shape, or none.
fn part(m: &NifMaterial) -> Option<Rule> {
    let b = &m.base;
    let blended = matches!(b.alpha_mode, AlphaMode::Blend | AlphaMode::Add | AlphaMode::Multiply | AlphaMode::Premultiplied);
    if blended && (b.unlit || matches!(b.alpha_mode, AlphaMode::Add | AlphaMode::Multiply)) {
        // The painted shadow behind a wall plate is a card too: black, and without a picture [observed: the
        // saloon's gooseneck lamps, dlc04bwalklight01.nif].
        let glows = b.base_color_texture.is_some() && b.emissive.red.max(b.emissive.green).max(b.emissive.blue) > 0.0;
        return (b.unlit && glows).then_some(Rule::Card);
    }
    // A glow map without a colour is there for a clip that lights it (nif_spawn.rs `bind_glow`).
    if b.unlit || b.emissive_texture.is_some() || b.emissive.red.max(b.emissive.green).max(b.emissive.blue) > GLOWS_FROM {
        return Some(Rule::Lit);
    }
    let class = m.extension.class.as_ref()?;
    if blended {
        return None;
    }
    // The mean is known of the metals only (`Class::measured`), and 1 for the rest.
    if class.lens { Some(Rule::Pale) } else { (class.luminance < PAINTED_BELOW).then_some(Rule::Painted) }
}

/// `rule` as it counts in a lamp of this name.
fn counts(rule: Rule, name: Named) -> Option<Rule> {
    match (rule, name) {
        (Rule::Painted, Named::Flood) => Some(Rule::Pale),
        (Rule::Painted, _) | (Rule::Pale, Named::Off) => None,
        _ => Some(rule),
    }
}

/// Whether the file name of a lamp's model says that it is switched off: `offrmlightoff01`,
/// `dlc04lightwall01off`, `nvstripstreetlamp02bulboff`, but not `offrmlight01`.
fn switched_off(path: &str) -> bool {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path).to_ascii_lowercase();
    let stem = file.strip_suffix(".nif").unwrap_or(&file).trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    stem.len() > 3 && stem.ends_with("off")
}

/// What a lamp's model is by its file name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Named {
    Lamp,
    Flood,
    Off,
    /// A fire, such as the burning barrels: its light is the flames', and it has no bulb.
    Burns,
}

/// Whether the file name of a model says that it is a bulb.
fn is_bulb(path: &str) -> bool {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_ascii_lowercase().contains("bulb")
}

fn named(path: &str) -> Named {
    if switched_off(path) {
        Named::Off
    } else if path.to_ascii_lowercase().contains("floodlight") {
        Named::Flood
    } else if super::lamp_source::burns(path) {
        Named::Burns
    } else {
        Named::Lamp
    }
}

/// The least strength that has a [`word`].
const LEAST: f32 = 1.0 / 128.0;

/// The `word` of a part of `rule`, where the lamps are `off` by day never 0: to the shader that is no part of a lamp,
/// whose painted glow then shows in full, so a lamp that flickers on its way out would flash.
fn dark(word: u32, rule: Rule, off: bool) -> u32 {
    if word == 0 && off { self::word(rule, [1.0; 3], LEAST) } else { word }
}

/// The word of surface_pt.wesl `nvf_lamp_shine`: `colour` by its brightest channel, `strength` in steps of
/// a 32nd of a doubling, so that a steady lamp's word does not change; 0 for no light.
fn word(rule: Rule, colour: [f32; 3], strength: f32) -> u32 {
    let most = colour.into_iter().fold(0.0, f32::max);
    if !(most > 0.0 && strength.is_finite()) || strength < LEAST {
        return 0;
    }
    let [r, g, b] = colour.map(|c| (c.max(0.0) / most * 127.0).round() as u32);
    let steps = ((strength.log2() + 8.0) * 32.0).round().clamp(0.0, 511.0) as u32;
    (rule as u32) << 30 | steps << 21 | b << 14 | g << 7 | r
}

/// How bright a part of `size` is at its middle under a light of `power` (irradiance x distance squared):
/// by the root of its radiance, held between [`BRIGHTNESS`]; `on`: the light's own brightness, which
/// takes a dying lamp down to nothing.
fn brightness(power: f32, size: f32, on: f32) -> f32 {
    let radiance = power / (std::f32::consts::PI * size * size);
    let least = BRIGHTNESS.0 * (SMALL.0 / size).clamp(1.0, SMALL.1);
    (GAIN * radiance.max(0.0).sqrt()).clamp(least, BRIGHTNESS.1) * (on / 0.05).min(1.0)
}

/// Where a moved light stands: the part's `middle`, but on its side toward the light's own place `at` by
/// no more than its `depth`, so that a flat lens sunk into a ceiling lights the room; none out of reach.
fn moved(at: Vec3, middle: Vec3, depth: f32) -> Option<Vec3> {
    let way = at - middle;
    (way.length() <= SNAP_REACH).then(|| middle + way.clamp_length_max(depth))
}

/// `place`, near a lamp's `middle`, further aside toward the light's own place `at`: `off` at most.
fn aside(place: Vec3, at: Vec3, middle: Vec3, off: f32) -> Vec3 {
    let level = Vec3::new(1.0, 0.0, 1.0);
    let way = ((at - middle) * level).clamp_length_max(off);
    if way.length() > ((place - middle) * level).length() { Vec3::new(middle.x + way.x, place.y, middle.z + way.z) } else { place }
}

/// How far below a lamp a light at `at` hangs, if right under it; `wide`: how far the lamp reaches from its
/// `middle` along the world's axes.
fn below(at: Vec3, middle: Vec3, wide: Vec3, deep: f32) -> Option<f32> {
    let off = at - middle;
    let aside = Vec2::new((off.x.abs() - wide.x).max(0.0), (off.z.abs() - wide.z).max(0.0)).length();
    (aside <= UNDER.0 && (0.0..=deep).contains(&-off.y)).then_some(-off.y)
}

/// The place for a bulb at the top of a painted beam in its shape's own space, if the beam falls: its box in the world
/// is taller than it is wide.
fn beam_top(to_world: &GlobalTransform, aabb: &Aabb) -> Option<Spot> {
    let (half, middle) = (wide(to_world, aabb), to_world.transform_point(aabb.center.into()));
    if half.y <= 1.2 * half.x.max(half.z) {
        return None;
    }
    let back = to_world.affine().inverse();
    let size = to_world.affine().matrix3.y_axis.length().max(1e-3);
    let at = back.transform_point3(middle + Vec3::Y * (half.y - BEAM_BULB));
    Some(Spot { at, out: back.transform_vector3(Vec3::NEG_Y).normalize_or_zero(), radius: BEAM_BULB / size, under: true })
}

/// Whether a light at `at` hangs before the open side of a bulb's place, or in it.
fn before(at: Vec3, spot: &Spot) -> bool {
    let way = at - spot.at;
    let d = way.length();
    d <= 3.0 * spot.radius || way.dot(spot.out) > 0.25 * d
}

/// A place for a bulb: its shape, its number there and where it is in the world.
type Place = (Entity, usize, Spot);

/// A part that can be a light's, in the world.
#[derive(Clone, Copy, Debug)]
struct Part {
    middle: Vec3,
    wide: Vec3,
    reference: u32,
    /// Its number of the shape's bulbs' places, if it is one of those.
    spot: Option<Place>,
    /// The lit bulb there, an object of its own.
    glass: Option<u32>,
    /// A long tube.
    long: bool,
    /// How far under it a light may hang and be its own.
    deep: f32,
}

/// What a light was given.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pair {
    reference: u32,
    /// The middle of the part.
    at: Vec3,
    /// The bulb: its shape and its number there.
    bulb: Option<Place>,
    /// The lit bulb of its own in the shade: it shines with the lamp.
    glass: Option<u32>,
    /// Far under it: only if nothing is between.
    far: bool,
    /// The light is named as a filler, but it is the only one that this lamp has.
    sole: bool,
    long: bool,
}

/// The part for a light at `at`: the nearest within `reach`, or else, for one that is no `filler`, the
/// lowest that it hangs right under. Of two as near the first by its number, so that it stays the same.
fn choose(at: Vec3, reach: f32, filler: bool, parts: &[Part]) -> Option<Pair> {
    let first = |a: &(f32, &Part), b: &(f32, &Part)| a.0.total_cmp(&b.0).then(a.1.reference.cmp(&b.1.reference));
    let open = |p: &Part| p.spot.as_ref().is_none_or(|(.., s)| before(at, s));
    let near = parts.iter().map(|p| (p.middle.distance(at), p)).filter(|(d, p)| *d <= reach && open(p)).min_by(first);
    let over = || {
        let down = |p: &&Part| p.spot.as_ref().is_none_or(|(.., s)| s.out.y < -0.8);
        parts.iter().filter(down).filter_map(|p| Some((below(at, p.middle, p.wide, p.deep)?, p))).min_by(first)
    };
    let pair = |p: &Part, far: bool| Pair { reference: p.reference, at: p.middle, bulb: p.spot, glass: p.glass, far, sole: false, long: p.long };
    near.map(|(_, p)| pair(p, false)).or_else(|| if filler { None } else { over().map(|(_, p)| pair(p, true)) })
}

/// Of the fillers by lamps that have no other light, with their distance: the nearest to each lamp.
fn soles(mut fillers: Vec<(f32, Entity, Pair)>) -> Vec<(Entity, Pair)> {
    fillers.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut has = HashSet::new();
    fillers.into_iter().filter(|(.., p)| has.insert(p.reference)).map(|(_, lamp, p)| (lamp, Pair { sole: true, ..p })).collect()
}

/// Whether a part of these half sides is a long tube.
fn long(mut half: [f32; 3]) -> bool {
    half.sort_by(f32::total_cmp);
    half[2] > TUBE.0 && half[2] > 3.0 * half[1]
}

/// A shape of a lamp's model with a shining part.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    reference: u32,
    rule: Rule,
}

/// How wide a light shines out of its housing: about `out`, whole within the angle of `inner`, none past
/// that of `outer`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Cone {
    pub(super) out: Vec3,
    pub(super) outer: f32,
    pub(super) inner: f32,
}

/// Where a light stands in its lamp, how large its source is, and its cone if the housing closes a side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Stands {
    pub(super) at: Vec3,
    pub(super) radius: f32,
    pub(super) cone: Option<Cone>,
    /// How far up it was moved from where the game has it, for one far under its lamp.
    pub(super) lift: f32,
}

/// How a light that hangs far under its lamp, at `at`, stands in it: before its opening if that looks down, else
/// under `middle`, the underside of what shines there.
fn lifted(at: Vec3, outlook: Outlook, radius: f32, middle: Vec3) -> Stands {
    let (at_lamp, cone) = match outlook {
        Outlook::Cone { at, out, cos_outer, cos_inner } if out.y < -0.5 => (at, Some(Cone { out, outer: cos_outer, inner: cos_inner })),
        _ => (middle, None),
    };
    Stands { at: at_lamp, radius, cone, lift: (at_lamp.y - at.y).max(0.0) }
}

/// How a light of the game's at `at` stands in a lamp of this `outlook`: before its opening; as `round` says
/// if it shines all round; or none where the lamp does not tell or the light hangs behind the opening.
fn stands(at: Vec3, outlook: Outlook, radius: f32, round: impl FnOnce() -> Option<Vec3>) -> Option<Stands> {
    match outlook {
        Outlook::Round => Some(Stands { at: round()?, radius, cone: None, lift: 0.0 }),
        Outlook::Cone { at: opening, out, cos_outer, cos_inner } => {
            let way = at - opening;
            let its = way.dot(out) > -BEHIND && way.length() <= SNAP_REACH;
            its.then_some(Stands { at: opening, radius, cone: Some(Cone { out, outer: cos_outer, inner: cos_inner }), lift: 0.0 })
        }
        Outlook::Unsure => None,
    }
}

/// What shines on a lamp: its shining shapes, or a bulb hung into it.
enum Glass<'a> {
    Shapes(&'a [(Entity, Rule)]),
    Bulb(Place),
}

/// The outlooks found, in the space of the lamp's first shining shape, or of the bulb's: by that shape's
/// triangles, the bulb's number and how many shapes the lamp has. The triangles are held, so that no
/// others get their address.
#[derive(Default)]
struct Outlooks(HashMap<(usize, usize, usize), (Arc<Body>, Outlook)>);

/// The light of a lit bulb the game placed none beside.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Lone {
    /// The bulb's shape.
    pub(super) shape: Entity,
    pub(super) stands: Stands,
    /// As lights.rs has a lamp's, before its gain.
    pub(super) light: [f32; 3],
    pub(super) range: f32,
}

/// The brightness and range of the light nearest to `at` of those of `kin` in reach, or else of `none`.
fn as_kin(at: Vec3, kin: &[(Vec3, f32, f32)], none: f32) -> (f32, f32) {
    let near = kin.iter().map(|k| (k.0.distance(at), k)).filter(|(d, _)| *d <= KIN.0).min_by(|a, b| a.0.total_cmp(&b.0));
    near.map_or((none, NO_KIN.1), |(_, k)| (k.1, k.2.min(KIN.1)))
}

/// The lamps' shining parts.
#[derive(Resource, Default)]
pub(super) struct Shines {
    pieces: HashMap<Entity, Piece>,
    /// The pieces of a reference that count: those that are lit, or else the pale ones and the cards.
    of: HashMap<u32, Vec<(Entity, Rule)>>,
    /// By reference: what its model is, whether it is a bulb, and whether it burns.
    models: HashMap<u32, (Named, bool, bool)>,
    /// The shapes of models named for a bulb, and their references.
    glass: HashMap<Entity, u32>,
    /// The places for a bulb of the shapes of lamps that have none, and the shape's reference.
    spots: HashMap<Entity, (u32, Arc<[Spot]>)>,
    /// The painted beams among the lamps' shapes, and their references.
    beams: HashMap<Entity, u32>,
    /// The triangles of the lamps' shapes, and each lamp's shapes that have them.
    bodies: HashMap<Entity, (u32, Arc<Body>)>,
    bodies_of: HashMap<u32, Vec<Entity>>,
    outlooks: Outlooks,
    /// The lit bulbs that stand in a lamp's shade, and the place there.
    lit: Vec<(u32, Place)>,
    /// The lamp each light shines from, and the frames until it is asked again.
    lamps: HashMap<Entity, Pair>,
    wait: u32,
    /// How often `lamps` changed.
    state: u32,
    /// Each light's steady brightness.
    steady: HashMap<Entity, f32>,
    /// The bulbs asked for, with their words, and those there are.
    wanted: HashMap<(Entity, usize), (Spot, u32)>,
    bulbs: HashMap<(Entity, usize), Entity>,
    look: Option<(Handle<Mesh>, Handle<NifMaterial>)>,
    /// How each moved light stands in its lamp.
    places: HashMap<Entity, Stands>,
    /// The words given last.
    words: HashMap<Entity, u32>,
    lone: Vec<Lone>,
}

impl Shines {
    /// How the light `lamp` stands in its lamp, if it was moved there.
    pub(super) fn place(&self, lamp: Entity) -> Option<Stands> {
        self.places.get(&lamp).copied()
    }

    /// The lights of lit bulbs that have none of the game's.
    pub(super) fn lone(&self) -> &[Lone] {
        &self.lone
    }

    /// What kind of lamp was found for the light `lamp`.
    pub(super) fn source(&self, lamp: Entity) -> Source {
        self.lamps.get(&lamp).map_or(Source::Unknown, |p| if p.long { Source::Tube } else { Source::Bulb })
    }

    /// Whether the lamp found for the light `lamp` is a flame's: an oil lamp's light can hang too far over it for
    /// lamp_source.rs.
    pub(super) fn burns(&self, lamp: Entity) -> bool {
        self.lamps.get(&lamp).and_then(|p| self.models.get(&p.reference)).is_some_and(|m| m.2)
    }

    /// The middle of the part found for `lamp`, and that lamp's reference.
    pub(super) fn part_of(&self, lamp: Entity) -> Option<(Vec3, u32)> {
        self.lamps.get(&lamp).map(|p| (p.at, p.reference))
    }

    /// Whether `lamp` is the only light of the lamp found for it, though it is named as a filler.
    pub(super) fn sole(&self, lamp: Entity) -> bool {
        self.lamps.get(&lamp).is_some_and(|p| p.sole)
    }

    /// Another number when the pairs changed.
    pub(super) fn state(&self) -> u32 {
        self.state
    }

    fn sort(&mut self) {
        self.of.clear();
        for (entity, piece) in &self.pieces {
            self.of.entry(piece.reference).or_default().push((*entity, piece.rule));
        }
        for shapes in self.of.values_mut() {
            let any = |rule: Rule| shapes.iter().any(|(_, r)| *r == rule);
            if any(Rule::Lit) {
                shapes.retain(|(_, r)| *r == Rule::Lit);
            }
            shapes.sort_by_key(|(e, _)| *e);
        }
        self.bodies_of.clear();
        for (entity, (reference, _)) in &self.bodies {
            self.bodies_of.entry(*reference).or_default().push(*entity);
        }
    }

    /// How `glass` sees the world past the housing of the lamp `reference`, in the world.
    fn outlook(&mut self, reference: u32, glass: &Glass, to_world: impl Fn(Entity) -> Option<Affine3A>) -> Outlook {
        let bodies = &self.bodies;
        let all = self.bodies_of.get(&reference).map_or(&[][..], Vec::as_slice);
        // The same shape first in every lamp of a model.
        let first = match glass {
            Glass::Shapes(shapes) => shapes.iter().filter_map(|(e, _)| Some((*e, &bodies.get(e)?.1))).min_by_key(|(_, b)| Arc::as_ptr(b) as usize),
            Glass::Bulb((shape, ..)) => bodies.get(shape).map(|b| (*shape, &b.1)),
        };
        let Some((first, body)) = first else { return Outlook::Unsure };
        let Some(own) = to_world(first).filter(|t| t.matrix3.determinant().abs() > 1e-9) else { return Outlook::Unsure };
        let number = if let Glass::Bulb((_, number, _)) = glass { *number } else { usize::MAX };
        let key = (Arc::as_ptr(body) as usize, number, all.len());
        if let Some((_, found)) = self.outlooks.0.get(&key) {
            return found.under(&own);
        }
        let back = own.inverse();
        let of = |e: &Entity| Some((&*bodies.get(e)?.1, back * to_world(*e)?));
        let housing: Vec<(&Body, Affine3A)> = all.iter().filter_map(of).collect();
        let (found, told) = match glass {
            Glass::Shapes(shapes) => Outlook::of(shapes.iter().all(|(_, r)| *r != Rule::Lit), &shapes.iter().filter_map(|(e, _)| of(e)).collect::<Vec<_>>(), &housing),
            Glass::Bulb((.., spot)) => Outlook::of_bulb(back.transform_point3(spot.at), spot.radius * back.matrix3.determinant().abs().cbrt(), &housing),
        };
        if crate::dev_aids::var(super::lamp_source::AID).is_some() {
            info!("path tracing: the lamp {reference:08X} looks out {found:?} {told:?}");
        }
        if self.outlooks.0.len() >= OUTLOOKS {
            self.outlooks.0.clear();
        }
        self.outlooks.0.insert(key, (body.clone(), found));
        found.under(&own)
    }
}

type Shape<'a> = (Entity, &'a MeshMaterial3d<NifMaterial>, &'a RefVisual);
type NewShape = (With<LightFixture>, Or<(Changed<MeshMaterial3d<NifMaterial>>, Added<LightFixture>)>);
type LampParts<'a> = (Entity, &'a GlobalTransform, &'a InheritedVisibility, Option<&'a PointLight>, Option<&'a SpotLight>);

#[derive(SystemParam)]
pub(super) struct Things<'w, 's> {
    new: Query<'w, 's, Shape<'static>, NewShape>,
    boxes: Query<'w, 's, (&'static GlobalTransform, &'static Aabb), With<LightFixture>>,
    made_of: Query<'w, 's, &'static MeshMaterial3d<NifMaterial>, With<LightFixture>>,
    references: Query<'w, 's, &'static RefVisual>,
    lamps: Query<'w, 's, LampParts<'static>, With<SessionLight>>,
    tags: Query<'w, 's, &'static mut MeshTag, With<LightFixture>>,
    camera: Query<'w, 's, (Option<&'static Exposure>, Option<&'static ColorGrading>), crate::fly::WorldCamera>,
    materials: Res<'w, Assets<NifMaterial>>,
    world: Option<Res<'w, WorldData>>,
    sources: Res<'w, LampSources>,
    sky: Option<Res<'w, crate::sky::SkyState>>,
    emittance: Option<Res<'w, crate::emittance::EmittanceState>>,
}

impl Things<'_, '_> {
    fn outdoors(&self) -> bool {
        self.sky.as_ref().is_some_and(|s| s.interior.is_none())
    }
}

/// On a bulb that [`hang`] put into a lamp: it is no shape of the game's.
#[derive(Component)]
pub(super) struct Bulb;

/// A box's middle in the world and its half sides, the shortest first.
fn stand(at: &GlobalTransform, aabb: &Aabb) -> (Vec3, [f32; 3]) {
    let to_world = at.affine();
    let m = to_world.matrix3;
    let mut half = (Vec3::from(aabb.half_extents) * Vec3::new(m.x_axis.length(), m.y_axis.length(), m.z_axis.length())).to_array();
    half.sort_by(f32::total_cmp);
    (to_world.transform_point3(aabb.center.into()), half)
}

/// How far a shape's box reaches from its middle along the world's axes.
fn wide(at: &GlobalTransform, aabb: &Aabb) -> Vec3 {
    let m = at.affine().matrix3;
    (m.x_axis.abs() * aabb.half_extents.x + m.y_axis.abs() * aabb.half_extents.y + m.z_axis.abs() * aabb.half_extents.z).into()
}

impl Shines {
    /// Finds each light's lamp: the one whose shining part, or place for a bulb, is nearest, within
    /// [`SNAP_REACH`] of a light with a fixture and [`NEAR`] of one without; else the one it hangs right
    /// under ([`UNDER`]); else its fixture. Not `fixture_of`'s own shape first: that is as often the
    /// painted glow set beside the lamp, or the porch's string of lights in place of the bulb in it.
    fn pair(&mut self, things: &Things) {
        let before = std::mem::take(&mut self.lamps);
        let mut parts = Vec::new();
        let boxes: Vec<(Vec3, u32)> = self.glass.iter().filter_map(|(e, r)| things.boxes.get(*e).ok().map(|(to_world, aabb)| (stand(to_world, aabb).0, *r))).collect();
        for (reference, shapes) in &self.of {
            for (shape, rule) in shapes.iter().filter(|(_, rule)| *rule != Rule::Card) {
                let Ok((to_world, aabb)) = things.boxes.get(*shape) else { continue };
                let (middle, half) = stand(to_world, aabb);
                if fits(*rule, half) {
                    parts.push(Part { middle, wide: wide(to_world, aabb), reference: *reference, spot: None, glass: None, long: long(half), deep: UNDER.1 });
                }
            }
        }
        for (shape, (reference, spots)) in &self.spots {
            if self.of.get(reference).is_some_and(|s| s.iter().any(|(_, rule)| *rule != Rule::Card)) {
                continue;
            }
            let Ok((to_world, _)) = things.boxes.get(*shape) else { continue };
            for (i, s) in spots.iter().enumerate() {
                let spot = placed(s, to_world);
                let there = boxes.iter().filter(|(at, r)| r != reference && at.distance(spot.at) < TAKES).map(|g| g.1);
                let lit = |r: &u32| self.of.get(r).is_some_and(|s| s.iter().any(|(_, rule)| *rule == Rule::Lit));
                let there: Vec<u32> = there.collect();
                let glass = there.iter().copied().filter(lit).min();
                // One that is switched off or broken: the lamp is out.
                if glass.is_none() && !there.is_empty() {
                    continue;
                }
                let spot = glass.and_then(|own| boxes.iter().find(|b| b.1 == own)).map_or(spot, |b| about(spot, b.0));
                parts.push(Part { middle: spot.at, wide: Vec3::ZERO, reference: *reference, spot: Some((*shape, i, spot)), glass, long: false, deep: UNDER.1 });
            }
        }
        // A beam's top, where the lamp itself has nothing that shines.
        if things.outdoors() {
            let own = parts.len();
            for (shape, reference) in &self.beams {
                let Some(spot) = things.boxes.get(*shape).ok().and_then(|(to_world, aabb)| Some(placed(&beam_top(to_world, aabb)?, to_world))) else { continue };
                if !parts[..own].iter().any(|p| p.middle.distance(spot.at) < SAME) {
                    parts.push(Part { middle: spot.at, wide: Vec3::ZERO, reference: *reference, spot: Some((*shape, 0, spot)), glass: None, long: false, deep: IN_BEAM });
                }
            }
        }
        // A bulb in a shade is a light's through its lamp.
        self.lit = parts.iter().filter_map(|p| Some((p.glass?, p.spot?))).collect();
        parts.retain(|p| p.spot.is_some() || !self.lit.iter().any(|l| l.0 == p.reference));
        for (lamp, at, ..) in &things.lamps {
            let fixture = things.sources.fixture_of(lamp);
            let reach = if fixture.is_some() { SNAP_REACH } else { NEAR };
            let own = || {
                let (shape, at) = fixture?;
                let reference = things.references.get(shape).ok()?.0;
                self.of.contains_key(&reference).then(|| Pair { reference, at, bulb: None, glass: None, far: false, sole: false, long: parts.iter().any(|p| p.reference == reference && p.long) })
            };
            if let Some(pair) = choose(at.translation(), reach, things.sources.filler(lamp), &parts).or_else(own) {
                self.lamps.insert(lamp, pair);
            }
        }
        // A lamp that shines and has no other light has the filler right by or under it [observed: 654 of the interiors'
        // ceiling lamps, the Divide's hospital lamps among them].
        let taken: HashSet<u32> = self.lamps.iter().filter(|(lamp, _)| !things.sources.filler(**lamp)).map(|(_, p)| p.reference).collect();
        let fillers = things.lamps.iter().filter(|(lamp, ..)| things.sources.filler(*lamp)).filter_map(|(lamp, at, ..)| {
            let at = at.translation();
            let pair = choose(at, NEAR, false, &parts).filter(|p| !taken.contains(&p.reference))?;
            Some((at.distance(pair.at), lamp, pair))
        });
        for (lamp, pair) in soles(fillers.collect()) {
            self.lamps.insert(lamp, pair);
        }
        if self.lamps != before {
            self.state = self.state.wrapping_add(1);
            if crate::dev_aids::var(super::lamp_source::AID).is_some() {
                info!("path tracing: of {} lights {} have a lamp", things.lamps.iter().len(), self.lamps.len());
                for (lamp, p) in &self.lamps {
                    let [light, at] = [things.lamps.get(*lamp).map_or(Vec3::NAN, |l| l.1.translation()), p.at].map(|v| nvf_play::space::to_game(v).map(f32::round));
                    info!("path tracing: the light at {light:?} has {:08X} at {at:?}, bulb {:?}, far under it {}", p.reference, p.bulb.map(|b| b.2.radius), p.far);
                }
            }
        }
    }
}

/// The place moved aside, not in or out, to the axis of the game's own bulb with its middle at `own`: beside
/// it the two would be seen as two.
fn about(spot: Spot, own: Vec3) -> Spot {
    let off = own - spot.at;
    Spot { at: spot.at + off - spot.out * off.dot(spot.out), ..spot }
}

/// Whether a shape with these half sides can be one light's shining part.
fn fits(rule: Rule, half: [f32; 3]) -> bool {
    let longest = if half[1] <= TUBE.0 { TUBE.1 } else { LONGEST };
    half[1] <= LARGEST && (rule != Rule::Lit || half[2] <= longest)
}

/// A shape's place for a bulb, in the world.
fn placed(spot: &Spot, to_world: &GlobalTransform) -> Spot {
    let to_world = to_world.affine();
    let scale = to_world.matrix3.determinant().abs().cbrt();
    Spot { at: to_world.transform_point3(spot.at), out: to_world.transform_vector3(spot.out).normalize_or_zero(), radius: spot.radius * scale, ..*spot }
}

/// In `Last`, after the lights have their fixtures.
pub(super) fn judge(mut shines: ResMut<Shines>, mut things: Things, mut gone: RemovedComponents<MeshMaterial3d<NifMaterial>>, mut commands: Commands) {
    let shines = &mut *shines;
    let mut turned = false;
    for entity in gone.read() {
        turned |= shines.pieces.remove(&entity).is_some();
        shines.words.remove(&entity);
        turned |= shines.spots.remove(&entity).is_some();
        turned |= shines.beams.remove(&entity).is_some();
        turned |= shines.glass.remove(&entity).is_some();
        turned |= shines.bodies.remove(&entity).is_some();
        // A bulb goes with its shape.
        shines.bulbs.retain(|(shape, _), _| *shape != entity);
    }
    for (entity, material, reference) in &things.new {
        let (name, bulb, _) = *shines.models.entry(reference.0).or_insert_with(|| {
            let model = things.world.as_deref().and_then(|w| {
                let placed = w.index.placement(w.lo, w.schema, reference.0)?;
                fnv_world::placed::base_object(w.lo, w.schema, placed.base?)?.model
            });
            model.map_or((Named::Lamp, false, false), |m| (named(&m), is_bulb(&m), super::lamp_source::flame(&m)))
        });
        if bulb {
            turned |= shines.glass.insert(entity, reference.0).is_none();
        }
        let material = things.materials.get(&material.0);
        if let Some(body) = material.and_then(|m| m.extension.lamp_body.clone()) {
            turned |= shines.bodies.insert(entity, (reference.0, body)).is_none();
        }
        turned |= match material.and_then(|m| m.extension.painted).filter(|p| p.kind == PaintedLight::Beam) {
            Some(_) => shines.beams.insert(entity, reference.0) != Some(reference.0),
            None => shines.beams.remove(&entity).is_some(),
        };
        let spots = material.map(|m| m.extension.bulbs.clone()).filter(|s| !s.is_empty() && !matches!(name, Named::Off | Named::Burns));
        turned |= match spots {
            Some(s) => shines.spots.insert(entity, (reference.0, s)).is_none(),
            None => shines.spots.remove(&entity).is_some(),
        };
        let rule = material.and_then(part).and_then(|rule| counts(rule, name));
        let piece = rule.map(|rule| Piece { reference: reference.0, rule });
        turned |= match piece {
            Some(p) => shines.pieces.insert(entity, p) != Some(p),
            None => shines.pieces.remove(&entity).is_some(),
        };
    }
    if turned {
        shines.sort();
    }

    shines.wait = shines.wait.saturating_sub(1);
    if turned || shines.wait == 0 {
        shines.wait = LOOKS;
        shines.pair(&things);
    }
    let (shine, snap) = (tuned("lamp-shine", 1.0), tuned("lamp-snap", 1.0) > 0.0);
    let off = tuned("lamp-off", STANDS_OFF);
    let whites = super::lights::Whites::now();
    let (exposure, grading) = things.camera.single().unwrap_or_default();
    let exposure = exposure.copied().unwrap_or_default().exposure();
    // As bright on the screen whatever the look's own exposure for this place and hour.
    let shine = shine * (-grading.map_or(0.0, |g| g.global.exposure).clamp(-2.0, 2.0)).exp2();
    // Dark glass where the lamps are off by day, but for flames (lights.rs).
    let by_day = super::lights::ByDay::now(super::lights::room_day(things.sky.as_deref(), things.emittance.as_deref())).bulbs;
    let flames = shine;
    let shine = shine * by_day;
    shines.places.clear();
    shines.wanted.clear();
    shines.steady.retain(|lamp, _| things.lamps.contains(*lamp));
    let mut now: HashMap<Entity, (f32, u32)> = HashMap::default();
    let mut kin = Vec::new();
    let to_world = |e: Entity| things.boxes.get(e).ok().map(|(t, _)| t.affine());
    // Far under its lamp a light stays indoors.
    let lifts = things.outdoors() && tuned("lamp-lift", 1.0) > 0.0;
    for (lamp, at, shown, point, spot) in &things.lamps {
        let (color, intensity, range) = match (point, spot) {
            (Some(p), _) => (p.color, p.intensity, p.range),
            (None, Some(s)) => (s.color, s.intensity, s.range),
            (None, None) => continue,
        };
        let Some(pair) = shines.lamps.get(&lamp).copied().filter(|p| !p.far || things.sources.by_part(lamp)) else { continue };
        // A lamp's only light shines from it in rooms too.
        let lifts = lifts || (pair.sole && tuned("lamp-lift", 1.0) > 0.0);
        let shine = if things.sources.flame(lamp) || shines.burns(lamp) { flames } else { shine };
        // The colour the tracer gives it (lights.rs).
        let light = whites.lamp(lamp_light(color.to_linear(), intensity, exposure), if things.sources.flame(lamp) { Source::Flame } else { shines.source(lamp) });
        let bright = if shown.get() { luma(light) } else { 0.0 };
        // Its strength goes by the light at its steadiest, and a flicker takes it down in proportion.
        let steady = shines.steady.entry(lamp).or_insert(bright);
        *steady = bright.max(*steady * (1.0 - FORGETS));
        let share = if *steady > 0.0 { bright / *steady } else { 0.0 };
        // light.wgsl `pt_lamp_natural`, times the distance squared.
        let power = *steady * 0.1222 * range * range;
        let most = light.into_iter().fold(0.0, f32::max);
        let colour = light.map(|c| c + (most - c) * WHITE);
        if bright > 0.0 && !pair.far && (pair.bulb.is_some() || shines.glass.values().any(|r| *r == pair.reference)) {
            kin.push((pair.at, *steady, range));
        }
        if let Some((shape, number, spot)) = pair.bulb {
            let glass: Vec<(Entity, Rule)> = pair.glass.and_then(|r| shines.of.get(&r)).into_iter().flatten().copied().filter(|(_, r)| *r == Rule::Lit).collect();
            // Also where the shade holds a bulb of the game's own, which may be hidden in it: they are as one.
            let word = word(Rule::Lit, colour, brightness(power, spot.radius, bright) * share * shine);
            let held = shines.wanted.entry((shape, number)).or_insert((spot, word));
            held.1 = held.1.max(word);
            if snap && pair.far && lifts {
                let outlook = shines.outlook(pair.reference, &Glass::Bulb((shape, number, spot)), to_world);
                let stands = lifted(at.translation(), outlook, spot.radius.clamp(RADII.0, RADII.1), spot.at + spot.out * spot.radius);
                shines.places.insert(lamp, stands);
            } else if snap && !pair.far {
                let outlook = shines.outlook(pair.reference, &Glass::Bulb((shape, number, spot)), to_world);
                let at = at.translation();
                if let Some(stands) = stands(at, outlook, spot.radius.clamp(RADII.0, RADII.1), || moved(at, spot.at, spot.radius)) {
                    shines.places.insert(lamp, stands);
                }
            }
            for (glass, rule) in glass {
                let held = now.entry(glass).or_insert((0.0, 0));
                let strength = brightness(power, 2.0 * spot.radius, bright) * share * shine;
                if strength > held.0 {
                    *held = (strength, self::word(rule, colour, strength));
                }
            }
            continue;
        }
        let Some(shapes) = shines.of.get(&pair.reference).filter(|_| shown.get()).cloned() else { continue };
        // Where the light comes out: of the lit parts, or a card, or a pale part so small that it says where.
        let (mut low, mut high, mut size) = (Vec3::INFINITY, Vec3::NEG_INFINITY, [f32::MAX; 3]);
        let carded = shapes.iter().any(|(_, r)| *r == Rule::Card);
        for &(shape, rule) in &shapes {
            let Ok((to_world, aabb)) = things.boxes.get(shape) else { continue };
            let (middle, half) = stand(to_world, aabb);
            if !fits(rule, half) {
                continue;
            }
            if rule != Rule::Card {
                let strength = brightness(power / shapes.len() as f32, half[1].max(RADII.0), bright) * share * shine;
                let held = now.entry(shape).or_insert((0.0, 0));
                // Two lights in one lamp: the stronger one's.
                if strength > held.0 {
                    *held = (strength, word(rule, colour, strength));
                }
            }
            if rule != Rule::Pale || (half[2] <= RADII.1 && !carded) {
                (low, high) = (low.min(middle), high.max(middle));
                size = if half[1] < size[1] { half } else { size };
            }
        }
        if snap && (!pair.far || lifts) && low.is_finite() {
            let (at, middle) = (at.translation(), 0.5 * (low + high));
            let glass: Vec<(Entity, Rule)> = shapes.iter().copied().filter(|(_, r)| *r != Rule::Card).collect();
            let outlook = shines.outlook(pair.reference, &Glass::Shapes(&glass), to_world);
            if pair.far {
                shines.places.insert(lamp, lifted(at, outlook, size[1].clamp(RADII.0, RADII.1), middle - Vec3::Y * size[0].min(RADII.1)));
                continue;
            }
            let round = || moved(at, middle, size[0].min(RADII.1)).map(|p| aside(p, at, middle, off));
            if let Some(stands) = stands(at, outlook, size[1].clamp(RADII.0, RADII.1), round) {
                shines.places.insert(lamp, stands);
            }
        }
    }

    let warm = whites.lamp(ALONE.1, Source::Bulb);
    let none = luma(lamp_light(LinearRgba::WHITE, NO_KIN.0 * crate::lights::lumens(1.0, crate::sky::light_unit()), exposure));
    let lone = |shape: Entity, at: Vec3, radius: f32, outlook: Outlook| {
        let (bright, range) = as_kin(at, &kin, none);
        let radius = radius.clamp(RADII.0, RADII.1);
        // The game has no light to leave where it is.
        let stands = stands(at, outlook, radius, || Some(at)).unwrap_or(Stands { at, radius, cone: None, lift: 0.0 });
        Lone { shape, stands, light: warm.map(|v| v * bright / luma(warm).max(1e-6)), range }
    };
    // Bare bulbs, in no lamp's shade.
    let mut lones = Vec::new();
    for (&shape, reference) in &shines.glass {
        let lit = shines.pieces.get(&shape).is_some_and(|p| p.rule == Rule::Lit);
        if !lit || shines.lit.iter().any(|l| l.0 == *reference) || shines.lamps.values().any(|p| p.reference == *reference) {
            continue;
        }
        let Ok((to_world, aabb)) = things.boxes.get(shape) else { continue };
        let (middle, half) = stand(to_world, aabb);
        if fits(Rule::Lit, half) {
            lones.push(lone(shape, middle - Vec3::Y * half[1], half[1], Outlook::Round));
        }
    }

    // The bulbs set in as lit that no light has taken.
    for (glass, (shape, number, spot)) in &shines.lit.clone() {
        if shines.lamps.values().any(|p| p.glass == Some(*glass)) {
            continue;
        }
        let reference = shines.spots.get(shape).map_or(0, |s| s.0);
        let outlook = shines.outlook(reference, &Glass::Bulb((*shape, *number, *spot)), to_world);
        lones.push(lone(*shape, spot.at + spot.out * spot.radius, spot.radius, outlook));
        let word = word(Rule::Lit, warm, ALONE.0 * shine);
        shines.wanted.insert((*shape, *number), (*spot, word));
        for &(glass, _) in shines.of.get(glass).into_iter().flatten().filter(|(_, r)| *r == Rule::Lit) {
            now.insert(glass, (ALONE.0 * shine, word));
        }
    }

    shines.lone = lones;
    // And where the lamps are off, those that glow by their own paint alone: a hall's long tubes, a lamp no light
    // stands near. Not what burns, and no pane the daylight lights.
    if by_day < 0.5 {
        let word = word(Rule::Lit, warm, ALONE.0 * shine);
        for (&shape, piece) in &shines.pieces {
            let burns = shines.models.get(&piece.reference).is_some_and(|m| m.2);
            let pane = || things.made_of.get(shape).is_ok_and(|m| things.emittance.as_ref().is_some_and(|e| e.drives(m.0.id())));
            if piece.rule == Rule::Lit && !burns && !now.contains_key(&shape) && !pane() {
                now.insert(shape, (ALONE.0 * shine, word));
            }
        }
    }

    // Off now, or without its light.
    for (shape, _) in shines.words.iter().filter(|(e, w)| **w != 0 && !now.contains_key(*e)) {
        if let Ok(mut tag) = things.tags.get_mut(*shape) {
            tag.value = 0;
        }
    }
    shines.words.retain(|e, _| now.contains_key(e));
    for (shape, (_, word)) in now {
        let piece = shines.pieces.get(&shape).filter(|p| !shines.models.get(&p.reference).is_some_and(|m| m.2));
        let word = piece.map_or(word, |p| dark(word, p.rule, by_day < 0.5));
        if shines.words.insert(shape, word) == Some(word) {
            continue;
        }
        match things.tags.get_mut(shape) {
            Ok(mut tag) => tag.value = word,
            Err(_) => {
                commands.entity(shape).try_insert(MeshTag::new(word));
            }
        }
    }
}

/// Puts the bulbs asked for into their shades, and takes away those no light asks for any more. In `Last`
/// after [`judge`]; a new one is drawn from the next frame on.
pub(super) fn hang(
    mut shines: ResMut<Shines>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<NifMaterial>>,
    shapes: Query<&GlobalTransform, With<LightFixture>>,
    mut there: Query<(&mut MeshTag, &mut Visibility), With<Bulb>>,
    mut commands: Commands,
) {
    let shines = &mut *shines;
    shines.bulbs.retain(|key, bulb| {
        let kept = shines.wanted.contains_key(key);
        if !kept {
            commands.entity(*bulb).try_despawn();
        }
        kept
    });
    for (&(shape, number), (spot, word)) in &shines.wanted {
        if let Some(bulb) = shines.bulbs.get(&(shape, number)) {
            if let Ok((mut tag, mut seen)) = there.get_mut(*bulb) {
                if tag.value != *word {
                    tag.value = *word;
                }
                seen.set_if_neq(if *word == 0 { Visibility::Hidden } else { Visibility::Inherited });
            }
            continue;
        }
        let Ok(to_world) = shapes.get(shape) else { continue };
        let (mesh, material) = shines.look.get_or_insert_with(|| {
            let glass = StandardMaterial { emissive: LinearRgba::WHITE, perceptual_roughness: 0.3, ..default() };
            (meshes.add(Sphere::new(1.0).mesh().uv(24, 12)), materials.add(NifMaterial { base: glass, extension: default() }))
        });
        // Round in the world, whatever the shape's own space.
        let own = to_world.affine().inverse() * Affine3A::from_scale_rotation_translation(Vec3::splat(spot.radius), Quat::IDENTITY, spot.at);
        let own = Transform::from_matrix(Mat4::from(own));
        let bulb = (Bulb, Mesh3d(mesh.clone()), MeshMaterial3d(material.clone()), own, Visibility::Inherited, MeshTag::new(*word), LightFixture, NotShadowCaster, ChildOf(shape));
        if crate::dev_aids::var(super::lamp_source::AID).is_some() {
            let at = nvf_play::space::to_game(spot.at).map(f32::round);
            info!("path tracing: a bulb at {at:?}, radius {}, strength 2^{}, colour {:?}", spot.radius, (*word >> 21 & 511) as f32 / 32.0 - 8.0, [0, 7, 14].map(|by| *word >> by & 127));
        }
        shines.bulbs.insert((shape, number), commands.spawn(bulb).id());
    }
}

/// While path tracing rests the lamps are the game's own.
pub(super) fn take_down(mut shines: ResMut<Shines>, bulbs: Query<Entity, With<Bulb>>, mut commands: Commands) {
    if bulbs.is_empty() {
        return;
    }
    shines.bulbs.clear();
    for bulb in &bulbs {
        commands.entity(bulb).try_despawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lamp_named_off_is_off_and_one_of_an_office_is_not() {
        for m in ["meshes\\offrmlightoff01.nif", "a\\DLC04LightWall01off.nif", "nvstripstreetlamp02bulboff.nif", "x_off_02.nif"] {
            assert!(switched_off(m), "{m}");
        }
        for m in ["offrmlight01.nif", "a\\off\\vlightr02.nif", "lightceilingvaultr02on.nif", "off.nif"] {
            assert!(!switched_off(m), "{m}");
        }
    }

    #[test]
    fn a_bulb_stands_on_the_axis_of_the_games_own_at_its_own_depth() {
        let spot = Spot { at: Vec3::new(2.0, 100.0, 0.0), out: Vec3::NEG_Y, radius: 4.0, under: false };
        assert_eq!(about(spot, Vec3::new(0.0, 106.0, 1.0)), Spot { at: Vec3::new(0.0, 100.0, 1.0), ..spot });
    }

    #[test]
    fn a_tube_is_long_and_a_shade_or_a_panel_is_not() {
        assert!(long([60.0, 3.0, 4.0]) && long([5.0, 40.0, 12.0]));
        assert!(!long([12.0, 14.0, 9.0]) && !long([60.0, 40.0, 2.0]) && !long([6.0, 1.0, 1.0]), "a shade, a panel, a filament");
    }

    #[test]
    fn a_part_is_what_gives_light_and_never_a_glow_card() {
        let of = |f: fn(&mut NifMaterial)| {
            let mut m = NifMaterial { base: StandardMaterial::default(), extension: default() };
            f(&mut m);
            part(&m)
        };
        assert_eq!(of(|_| {}), None);
        assert_eq!(of(|m| m.base.unlit = true), Some(Rule::Lit));
        assert_eq!(of(|m| m.base.emissive = LinearRgba::rgb(0.3, 0.2, 0.0)), Some(Rule::Lit));
        for mode in [AlphaMode::Blend, AlphaMode::Add] {
            let mut card = NifMaterial { base: StandardMaterial { unlit: true, alpha_mode: mode, ..default() }, extension: default() };
            assert_eq!(part(&card), None, "{mode:?}: a painted shadow");
            (card.base.base_color_texture, card.base.emissive) = (Some(Handle::default()), LinearRgba::WHITE);
            assert_eq!(part(&card), Some(Rule::Card), "{mode:?}");
            (card.base.unlit, card.base.emissive) = (false, LinearRgba::BLACK);
            assert_eq!(part(&card), None, "{mode:?}: glass that is not lit");
        }
        assert_eq!(of(|m| (m.base.emissive, m.base.alpha_mode) = (LinearRgba::WHITE, AlphaMode::Blend)), Some(Rule::Lit), "a lit glass globe");
    }

    #[test]
    fn a_light_right_under_a_lamp_is_its_own_unless_a_filler() {
        let tube = Part { middle: Vec3::Y * 300.0, wide: Vec3::new(120.0, 8.0, 10.0), reference: 9, spot: None, glass: None, long: true, deep: UNDER.1 };
        let of = |at: Vec3, filler: bool| choose(at, NEAR, filler, &[tube]);
        assert!(of(Vec3::X * 130.0, false).is_some_and(|p| p.far && p.reference == 9));
        assert_eq!(of(Vec3::X * 130.0, true), None);
        for at in [Vec3::X * 160.0, Vec3::Y * -100.0, Vec3::Y * 500.0] {
            assert_eq!(of(at, false), None, "{at}");
        }
    }

    /// The Divide's hospital lamps have a light named as a fill, and gave a third of it.
    #[test]
    fn a_lamps_only_light_is_its_own_though_named_a_filler() {
        let tube = Part { middle: Vec3::Y * 300.0, wide: Vec3::new(120.0, 8.0, 10.0), reference: 9, spot: None, glass: None, long: true, deep: UNDER.1 };
        let [near, far] = [1, 2].map(|i| Entity::from_raw_u32(i).unwrap());
        let of = |y: f32| choose(Vec3::Y * y, NEAR, false, &[tube]).unwrap();
        assert_eq!(soles(vec![(200.0, far, of(100.0)), (140.0, near, of(160.0))]), [(near, Pair { sole: true, ..of(160.0) })]);
    }

    #[test]
    fn a_bulb_is_for_a_light_before_the_open_side() {
        let shape = Entity::from_raw_u32(1).unwrap();
        let spot = Spot { at: Vec3::ZERO, out: Vec3::NEG_Y, radius: 4.0, under: false };
        let part = Part { middle: Vec3::ZERO, wide: Vec3::ZERO, reference: 9, spot: Some((shape, 0, spot)), glass: None, long: false, deep: UNDER.1 };
        let of = |at: Vec3| choose(at, NEAR, true, &[part]).and_then(|p| p.bulb);
        assert_eq!(of(Vec3::new(10.0, -40.0, 0.0)), Some((shape, 0, spot)));
        assert_eq!(of(Vec3::Y * 40.0), None, "over the shade");
        assert!(of(Vec3::Y * 5.0).is_some(), "in it");
    }

    #[test]
    fn a_place_for_a_bulb_goes_into_the_world() {
        let to_world = GlobalTransform::from(Transform::from_xyz(5.0, 0.0, 0.0).with_scale(Vec3::splat(2.0)));
        let s = placed(&Spot { at: Vec3::X, out: Vec3::NEG_Z, radius: 3.0, under: true }, &to_world);
        assert_eq!((s.at, s.out, s.radius), (Vec3::X * 7.0, Vec3::NEG_Z, 6.0));
    }

    #[test]
    fn the_word_holds_rule_colour_and_strength() {
        let w = word(Rule::Pale, [2.0, 1.0, 0.0], 8.0);
        assert_eq!((w >> 30, w & 127, (w >> 7) & 127, (w >> 14) & 127), (2, 127, 64, 0));
        // As the shader reads it.
        assert_eq!((((w >> 21) & 511) as f32 / 32.0 - 8.0).exp2(), 8.0);
        assert_eq!(word(Rule::Lit, [1.0; 3], 8.0), word(Rule::Lit, [1.0; 3], 8.02), "no new word for a trifle");
        assert_eq!((word(Rule::Lit, [0.0; 3], 8.0), word(Rule::Lit, [1.0; 3], 0.0)), (0, 0));
    }

    #[test]
    fn a_lamp_that_is_off_by_day_never_shows_its_painted_glow() {
        for strength in [0.0, 0.004, 0.05] {
            let own = word(Rule::Pale, [1.0, 0.8, 0.5], strength);
            assert_eq!(own == 0, strength < LEAST);
            let held = dark(own, Rule::Pale, true);
            assert!(held >> 30 == Rule::Pale as u32 && ((held >> 21) & 511) as f32 / 32.0 - 8.0 <= 0.05f32.log2() + 0.1, "{strength}: {held}");
            assert_eq!(dark(own, Rule::Pale, false), own, "a lamp that goes out at night is as before");
        }
    }

    #[test]
    fn a_small_bulb_is_hotter_than_a_tube_and_a_dying_lamp_goes_out() {
        let (bulb, tube) = (brightness(10_000.0, 4.0, 1.0), brightness(10_000.0, 20.0, 1.0));
        assert!(bulb > tube && bulb <= BRIGHTNESS.1 && tube >= BRIGHTNESS.0);
        assert_eq!(brightness(0.0, 4.0, 0.0), 0.0);
        assert!(brightness(1.0, 4.0, 0.01) < BRIGHTNESS.0);
        // A lantern's weak light still makes a core past white; a wide shade's need not.
        assert_eq!((brightness(1.0, 5.0, 1.0), brightness(1.0, 40.0, 1.0)), (SMALL.1 * BRIGHTNESS.0, BRIGHTNESS.0));
    }

    #[test]
    fn a_bulb_without_a_light_shines_as_the_nearest_lamp_of_its_kind() {
        let kin = [(Vec3::X * 260.0, 3.0, 176.0), (Vec3::X * -900.0, 9.0, 800.0)];
        assert_eq!(as_kin(Vec3::ZERO, &kin, 1.0), (3.0, 176.0));
        assert_eq!(as_kin(Vec3::X * -900.0, &kin, 1.0), (9.0, KIN.1), "not a whole hall's");
        assert_eq!(as_kin(Vec3::Y * 5000.0, &kin, 1.0), (1.0, NO_KIN.1), "none in reach");
    }

    #[test]
    fn a_light_goes_into_its_lamp_on_the_side_it_came_from() {
        let at = Vec3::new(0.0, -50.0, 0.0);
        assert_eq!(moved(at, Vec3::ZERO, 6.0), Some(Vec3::new(0.0, -6.0, 0.0)));
        assert_eq!(moved(Vec3::new(0.0, -2.0, 0.0), Vec3::ZERO, 6.0), Some(Vec3::new(0.0, -2.0, 0.0)));
        assert_eq!(moved(Vec3::new(0.0, -161.0, 0.0), Vec3::ZERO, 6.0), None);
    }

    #[test]
    fn a_light_goes_before_the_opening_of_its_housing_or_stays() {
        let down = Outlook::Cone { at: Vec3::Y * -8.0, out: Vec3::NEG_Y, cos_outer: 0.1, cos_inner: 0.7 };
        let never = || panic!("only a lamp that shines all round is asked");
        // The lights of the Goodsprings store's tube lamp: one far aside, over the counter.
        for at in [Vec3::new(11.0, -60.0, 14.0), Vec3::new(26.0, -108.0, 91.0), Vec3::Y * 10.0] {
            let s = stands(at, down, 6.0, never).unwrap();
            assert_eq!((s.at, s.cone), (Vec3::Y * -8.0, Some(Cone { out: Vec3::NEG_Y, outer: 0.1, inner: 0.7 })), "{at}");
        }
        assert_eq!(stands(Vec3::Y * 40.0, down, 6.0, never), None, "over the housing: it lights the ceiling");
        assert_eq!(stands(Vec3::Y * -200.0, down, 6.0, never), None, "too far");
        assert_eq!(stands(Vec3::ZERO, Outlook::Unsure, 6.0, never), None);
        assert_eq!(stands(Vec3::ZERO, Outlook::Round, 6.0, || Some(Vec3::X)), Some(Stands { at: Vec3::X, radius: 6.0, cone: None, lift: 0.0 }));
    }

    #[test]
    fn a_street_lights_light_goes_up_into_its_head() {
        let (at, head) = (Vec3::new(5.0, 256.0, 0.0), Vec3::Y * 500.0);
        let round = Stands { at: head, radius: 6.0, cone: None, lift: 244.0 };
        assert_eq!(lifted(at, Outlook::Round, 6.0, head), round);
        assert_eq!(lifted(at, Outlook::Unsure, 6.0, head), round, "the lamp does not tell: under what shines");
        let looks = |out: Vec3| Outlook::Cone { at: Vec3::Y * 490.0, out, cos_outer: 0.1, cos_inner: 0.7 };
        let down = lifted(at, looks(Vec3::NEG_Y), 6.0, head);
        assert_eq!((down.at.y, down.lift, down.cone.map(|c| c.out)), (490.0, 234.0, Some(Vec3::NEG_Y)));
        assert_eq!(lifted(at, looks(Vec3::X), 6.0, head), round, "an opening aside says nothing of the ground");
    }

    #[test]
    fn a_falling_beam_has_a_place_for_a_bulb_at_its_top() {
        let turned = GlobalTransform::from(Transform::from_xyz(10.0, 300.0, 0.0).with_rotation(Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2)).with_scale(Vec3::splat(2.0)));
        // Along the model's own z, as the game's are, 400 long in the world.
        let beam = |half: Vec3| Aabb { center: Vec3::ZERO.into(), half_extents: half.into() };
        let spot = placed(&beam_top(&turned, &beam(Vec3::new(30.0, 30.0, 100.0))).unwrap(), &turned);
        assert!(spot.at.distance(Vec3::new(10.0, 500.0 - BEAM_BULB, 0.0)) < 1e-2 && spot.out.distance(Vec3::NEG_Y) < 1e-3, "{spot:?}");
        assert!((spot.radius - BEAM_BULB).abs() < 1e-3);
        assert_eq!(beam_top(&turned, &beam(Vec3::new(30.0, 100.0, 30.0))), None, "it lies level");
        let part = Part { middle: spot.at, wide: Vec3::ZERO, reference: 9, spot: Some((Entity::from_raw_u32(1).unwrap(), 0, spot)), glass: None, long: false, deep: IN_BEAM };
        assert!(choose(Vec3::new(10.0, 110.0, 0.0), NEAR, false, &[part]).is_some_and(|p| p.far));
        assert_eq!(choose(Vec3::new(90.0, 110.0, 0.0), NEAR, false, &[part]), None, "beside the beam");
    }

    #[test]
    fn a_lamp_is_asked_for_its_outlook_once_and_turns_with_its_reference() {
        let mut world = World::new();
        let [a, b] = std::array::from_fn(|_| world.spawn_empty().id());
        let plate = |y: f32| [[Vec3::new(-30.0, y, -30.0), Vec3::new(30.0, y, -30.0), Vec3::new(0.0, y, 30.0)]];
        let body = Arc::new(Body { triangles: plate(0.0).to_vec(), solid: true, holes: Vec::new(), two_sided: false, pale: Vec::new() });
        let mut s = Shines::default();
        for (e, r) in [(a, 1), (b, 2)] {
            s.pieces.insert(e, Piece { reference: r, rule: Rule::Lit });
            s.bodies.insert(e, (r, body.clone()));
        }
        s.sort();
        let turned = Affine3A::from_rotation_x(std::f32::consts::PI);
        let to_world = |e: Entity| Some(if e == a { Affine3A::IDENTITY } else { turned });
        let of = |s: &mut Shines, e: Entity, r: u32| match s.outlook(r, &Glass::Shapes(&[(e, Rule::Lit)]), to_world) {
            Outlook::Cone { out, .. } => out,
            o => panic!("{o:?}"),
        };
        let (one, two) = (of(&mut s, a, 1), of(&mut s, b, 2));
        assert!((one + two).length() < 1e-3 && one.y.abs() > 0.99, "{one} {two}");
        assert_eq!(s.outlooks.0.len(), 1);
        assert_eq!(s.outlook(3, &Glass::Shapes(&[]), to_world), Outlook::Unsure, "no shape that is known");
    }

    #[test]
    fn a_light_stands_off_a_wall_lamp_and_stays_in_a_lantern() {
        let (wall, over) = (Vec3::new(118.0, -42.0, 0.0), Vec3::new(0.0, 28.0, 0.0));
        let stands = |at: Vec3, off: f32| aside(moved(at, Vec3::ZERO, 6.0).unwrap(), at, Vec3::ZERO, off);
        let far = stands(wall, 40.0);
        assert!((far.x - 40.0).abs() < 1e-3 && (-6.0..0.0).contains(&far.y) && far.z == 0.0, "{far}");
        assert_eq!(stands(over, 40.0), Vec3::new(0.0, 6.0, 0.0));
        assert_eq!(stands(wall, 0.0), moved(wall, Vec3::ZERO, 6.0).unwrap());
        assert_eq!(stands(Vec3::new(20.0, -30.0, 0.0), 40.0).x, 20.0, "no further than the game has it");
    }

    #[test]
    fn only_the_lit_shapes_of_a_lamp_shine_where_it_has_any() {
        let mut world = World::new();
        let [a, b, c, d] = std::array::from_fn(|_| world.spawn_empty().id());
        let mut s = Shines::default();
        for (e, reference, rule) in [(a, 1, Rule::Lit), (b, 1, Rule::Pale), (c, 2, Rule::Pale), (d, 2, Rule::Card)] {
            s.pieces.insert(e, Piece { reference, rule });
        }
        s.sort();
        assert_eq!(s.of[&1], [(a, Rule::Lit)]);
        assert!(s.of[&2].len() == 2 && s.of[&2].contains(&(c, Rule::Pale)) && s.of[&2].contains(&(d, Rule::Card)));
    }

    #[test]
    fn painted_tubes_count_in_a_floodlight_and_are_scratches_elsewhere() {
        assert_eq!((named("Clutter\\FloodLight\\FloodLight01.NIF"), named("a\\dlc04bwalklight01.nif"), named("a\\llamp01off.nif")), (Named::Flood, Named::Lamp, Named::Off));
        assert_eq!(named("clutter\\barrel02firelight.nif"), Named::Burns, "a barrel's hollow is no shade");
        assert!(is_bulb("clutter\\lighthousebulb\\DLC04LighthouseBulbOff.nif") && !is_bulb("clutter\\lighthousebulb\\lamp.nif"));
        assert_eq!((counts(Rule::Painted, Named::Flood), counts(Rule::Painted, Named::Lamp)), (Some(Rule::Pale), None));
        assert_eq!((counts(Rule::Pale, Named::Off), counts(Rule::Pale, Named::Lamp)), (None, Some(Rule::Pale)));
        assert_eq!(counts(Rule::Lit, Named::Off), Some(Rule::Lit), "what gives light in the file does so whatever its name");
    }

    #[test]
    fn a_light_has_the_nearest_lamp_in_reach() {
        let part = |x: f32, reference| Part { middle: Vec3::X * x, wide: Vec3::splat(4.0), reference, spot: None, glass: None, long: false, deep: UNDER.1 };
        let parts = [part(100.0, 1), part(40.0, 2), part(-40.0, 3)];
        let lamp = |at: Vec3, reach: f32| choose(at, reach, true, &parts).map(|p| p.reference);
        assert_eq!(lamp(Vec3::ZERO, SNAP_REACH), Some(2));
        assert_eq!(lamp(Vec3::X * 90.0, NEAR), Some(1));
        assert_eq!(lamp(Vec3::Y * 100.0, NEAR), None);
        assert!(!fits(Rule::Lit, [1.0, 4.0, 200.0]), "a string of lights");
        assert!(fits(Rule::Lit, [5.0, 9.0, 121.0]) && !fits(Rule::Lit, [2.0, 41.0, 124.0]), "a tube, and a sign");
        assert!(fits(Rule::Pale, [20.0, 30.0, 100.0]), "a floodlight on its stand");
    }
}
