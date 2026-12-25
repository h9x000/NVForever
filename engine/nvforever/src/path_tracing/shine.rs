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
//! where the light comes out. A lamp with none of these (the green street lights, the cloth shades, the
//! saloon's gooseneck lamps) stays as it is.
//!
//! **In the picture and to rays** the part takes the light's colour and a brightness from its strength
//! and the part's size, of this instance alone and of this frame: the word goes in the shape's `MeshTag`
//! (surface_pt.wesl `nvf_lamp_shine`) and in its `PtInstance` (material.wgsl `pt_shine`). The lamp stands
//! for its light, as for `PT_FLAG_HAS_LAMP`.
//!
//! **The light** is moved to the part's middle and takes its size ([`Shines::place`]).

use super::lamp_source::LampSources;
use super::lights::{greyed, lamp_light, luma, LAMP_WHITE};
use super::settings::tuned;
use crate::light_shadows::LightFixture;
use crate::lights::SessionLight;
use crate::world::WorldData;
use bevy::camera::primitives::Aabb;
use bevy::camera::Exposure;
use bevy::ecs::system::SystemParam;
use bevy::mesh::MeshTag;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use nvf_assets::NifMaterial;
use nvf_play::RefVisual;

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
const NEAR: f32 = 64.0;
/// Half the length from which a lit shape is a string of lights or a sign, and no one light's bulb. A pale
/// patch's shape is the whole lamp, stand and all.
const LONGEST: f32 = 96.0;
/// Frames between two looks for the lights' lamps.
const LOOKS: u32 = 30;
/// The size of a moved light's source: a filament's to a wide shade's.
const RADII: (f32, f32) = (2.0, 16.0);
/// The brightness of a part at its middle, in the picture's linear light [design, by eye]: past white,
/// under what the film curve makes a flat patch of.
const BRIGHTNESS: (f32, f32) = (2.0, 14.0);
/// And how it goes with the light's radiance on the part's surface.
const GAIN: f32 = 1.5;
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
}

fn named(path: &str) -> Named {
    if switched_off(path) {
        Named::Off
    } else if path.to_ascii_lowercase().contains("floodlight") {
        Named::Flood
    } else {
        Named::Lamp
    }
}

/// The word of surface_pt.wesl `nvf_lamp_shine`: `colour` by its brightest channel, `strength` in steps of
/// a 32nd of a doubling, so that a steady lamp's word does not change; 0 for no light.
fn word(rule: Rule, colour: [f32; 3], strength: f32) -> u32 {
    let most = colour.into_iter().fold(0.0, f32::max);
    if !(most > 0.0 && strength.is_finite()) || strength < 1.0 / 128.0 {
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
    (GAIN * radiance.max(0.0).sqrt()).clamp(BRIGHTNESS.0, BRIGHTNESS.1) * (on / 0.05).min(1.0)
}

/// Where a moved light stands: the part's `middle`, but on its side toward the light's own place `at` by
/// no more than its `depth`, so that a flat lens sunk into a ceiling lights the room; none out of reach.
fn moved(at: Vec3, middle: Vec3, depth: f32) -> Option<Vec3> {
    let way = at - middle;
    (way.length() <= SNAP_REACH).then(|| middle + way.clamp_length_max(depth))
}

/// A shape of a lamp's model with a shining part.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    reference: u32,
    rule: Rule,
}

/// The lamps' shining parts.
#[derive(Resource, Default)]
pub(super) struct Shines {
    pieces: HashMap<Entity, Piece>,
    /// The pieces of a reference that count: those that are lit, or else the pale ones and the cards.
    of: HashMap<u32, Vec<(Entity, Rule)>>,
    models: HashMap<u32, Named>,
    /// The lamp each light shines from, and the frames until it is asked again.
    lamps: HashMap<Entity, u32>,
    wait: u32,
    /// A light's place and the size of its source.
    places: HashMap<Entity, (Vec3, f32)>,
    /// The words given last.
    words: HashMap<Entity, u32>,
}

impl Shines {
    /// Where the light `lamp` stands and how large it is, if it was moved into its lamp.
    pub(super) fn place(&self, lamp: Entity) -> Option<(Vec3, f32)> {
        self.places.get(&lamp).copied()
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
    }
}

type Shape<'a> = (Entity, &'a MeshMaterial3d<NifMaterial>, &'a RefVisual);
type NewShape = (With<LightFixture>, Or<(Changed<MeshMaterial3d<NifMaterial>>, Added<LightFixture>)>);
type LampParts<'a> = (Entity, &'a GlobalTransform, &'a InheritedVisibility, Option<&'a PointLight>, Option<&'a SpotLight>);

#[derive(SystemParam)]
pub(super) struct Things<'w, 's> {
    new: Query<'w, 's, Shape<'static>, NewShape>,
    boxes: Query<'w, 's, (&'static GlobalTransform, &'static Aabb), With<LightFixture>>,
    references: Query<'w, 's, &'static RefVisual>,
    lamps: Query<'w, 's, LampParts<'static>, With<SessionLight>>,
    tags: Query<'w, 's, &'static mut MeshTag, With<LightFixture>>,
    camera: Query<'w, 's, Option<&'static Exposure>, crate::fly::WorldCamera>,
    materials: Res<'w, Assets<NifMaterial>>,
    world: Option<Res<'w, WorldData>>,
    sources: Res<'w, LampSources>,
}

/// A box's middle in the world and its half sides, the shortest first.
fn stand(at: &GlobalTransform, aabb: &Aabb) -> (Vec3, [f32; 3]) {
    let to_world = at.affine();
    let m = to_world.matrix3;
    let mut half = (Vec3::from(aabb.half_extents) * Vec3::new(m.x_axis.length(), m.y_axis.length(), m.z_axis.length())).to_array();
    half.sort_by(f32::total_cmp);
    (to_world.transform_point3(aabb.center.into()), half)
}

impl Shines {
    /// Finds each light's lamp: the one whose shining part is nearest, within [`SNAP_REACH`] of a light
    /// with a fixture and [`NEAR`] of one without, or else its fixture. Not `fixture_of`'s own shape first: that is as often the
    /// painted glow set beside the lamp, or the porch's string of lights in place of the bulb in it.
    fn pair(&mut self, things: &Things) {
        self.lamps.clear();
        let mut parts = Vec::new();
        for (reference, shapes) in &self.of {
            for (shape, rule) in shapes.iter().filter(|(_, rule)| *rule != Rule::Card) {
                let Ok((to_world, aabb)) = things.boxes.get(*shape) else { continue };
                let (middle, half) = stand(to_world, aabb);
                if fits(*rule, half) {
                    parts.push((middle, *reference));
                }
            }
        }
        for (lamp, at, ..) in &things.lamps {
            let fixture = things.sources.fixture_of(lamp).and_then(|(e, _)| things.references.get(e).ok()).map(|r| r.0);
            let reach = if things.sources.fixture_of(lamp).is_some() { SNAP_REACH } else { NEAR };
            if let Some(reference) = nearest(at.translation(), reach, &parts).or(fixture) {
                self.lamps.insert(lamp, reference);
            }
        }
    }
}

/// Whether a shape with these half sides can be one light's shining part.
fn fits(rule: Rule, half: [f32; 3]) -> bool {
    half[1] <= LARGEST && (rule != Rule::Lit || half[2] <= LONGEST)
}

/// The lamp of the part nearest to `at` within `reach`; of two as near the first by its number, so that
/// it stays the same.
fn nearest(at: Vec3, reach: f32, parts: &[(Vec3, u32)]) -> Option<u32> {
    let near = parts.iter().map(|(middle, reference)| (middle.distance(at), *reference)).filter(|(d, _)| *d <= reach);
    near.min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))).map(|(_, reference)| reference)
}

/// In `Last`, after the lights have their fixtures.
pub(super) fn judge(mut shines: ResMut<Shines>, mut things: Things, mut gone: RemovedComponents<MeshMaterial3d<NifMaterial>>, mut commands: Commands) {
    let shines = &mut *shines;
    let mut turned = false;
    for entity in gone.read() {
        turned |= shines.pieces.remove(&entity).is_some();
        shines.words.remove(&entity);
    }
    for (entity, material, reference) in &things.new {
        let name = *shines.models.entry(reference.0).or_insert_with(|| {
            let model = things.world.as_deref().and_then(|w| {
                let placed = w.index.placement(w.lo, w.schema, reference.0)?;
                fnv_world::placed::base_object(w.lo, w.schema, placed.base?)?.model
            });
            model.map_or(Named::Lamp, |m| named(&m))
        });
        let rule = things.materials.get(&material.0).and_then(part).and_then(|rule| counts(rule, name));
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
    let lamp_white = tuned("lamp-white", LAMP_WHITE);
    let exposure = things.camera.single().ok().flatten().copied().unwrap_or_default().exposure();
    shines.places.clear();
    let mut now: HashMap<Entity, (f32, u32)> = HashMap::default();
    for (lamp, at, shown, point, spot) in &things.lamps {
        let (color, intensity, range) = match (point, spot) {
            (Some(p), _) => (p.color, p.intensity, p.range),
            (None, Some(s)) => (s.color, s.intensity, s.range),
            (None, None) => continue,
        };
        let Some(shapes) = shines.lamps.get(&lamp).filter(|_| shown.get()).and_then(|r| shines.of.get(r)) else { continue };
        // The colour the tracer gives it (lights.rs).
        let light = greyed(lamp_light(color.to_linear(), intensity, exposure), lamp_white);
        let bright = luma(light);
        // light.wgsl `pt_lamp_natural`, times the distance squared.
        let power = bright * 0.1222 * range * range;
        let most = light.into_iter().fold(0.0, f32::max);
        let colour = light.map(|c| c + (most - c) * WHITE);
        // Where the light comes out: of the lit parts, or a card, or a pale part so small that it says where.
        let (mut low, mut high, mut size) = (Vec3::INFINITY, Vec3::NEG_INFINITY, [f32::MAX; 3]);
        let carded = shapes.iter().any(|(_, r)| *r == Rule::Card);
        for &(shape, rule) in shapes {
            let Ok((to_world, aabb)) = things.boxes.get(shape) else { continue };
            let (middle, half) = stand(to_world, aabb);
            if !fits(rule, half) {
                continue;
            }
            if rule != Rule::Card {
                let strength = brightness(power / shapes.len() as f32, half[1].max(RADII.0), bright) * shine;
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
        if snap && low.is_finite() {
            let middle = 0.5 * (low + high);
            if let Some(place) = moved(at.translation(), middle, size[0].min(RADII.1)) {
                shines.places.insert(lamp, (place, size[1].clamp(RADII.0, RADII.1)));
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
    fn the_word_holds_rule_colour_and_strength() {
        let w = word(Rule::Pale, [2.0, 1.0, 0.0], 8.0);
        assert_eq!((w >> 30, w & 127, (w >> 7) & 127, (w >> 14) & 127), (2, 127, 64, 0));
        // As the shader reads it.
        assert_eq!((((w >> 21) & 511) as f32 / 32.0 - 8.0).exp2(), 8.0);
        assert_eq!(word(Rule::Lit, [1.0; 3], 8.0), word(Rule::Lit, [1.0; 3], 8.02), "no new word for a trifle");
        assert_eq!((word(Rule::Lit, [0.0; 3], 8.0), word(Rule::Lit, [1.0; 3], 0.0)), (0, 0));
    }

    #[test]
    fn a_small_bulb_is_hotter_than_a_tube_and_a_dying_lamp_goes_out() {
        let (bulb, tube) = (brightness(10_000.0, 4.0, 1.0), brightness(10_000.0, 20.0, 1.0));
        assert!(bulb > tube && bulb <= BRIGHTNESS.1 && tube >= BRIGHTNESS.0);
        assert_eq!(brightness(0.0, 4.0, 0.0), 0.0);
        assert!(brightness(1.0, 4.0, 0.01) < BRIGHTNESS.0);
    }

    #[test]
    fn a_light_goes_into_its_lamp_on_the_side_it_came_from() {
        let at = Vec3::new(0.0, -50.0, 0.0);
        assert_eq!(moved(at, Vec3::ZERO, 6.0), Some(Vec3::new(0.0, -6.0, 0.0)));
        assert_eq!(moved(Vec3::new(0.0, -2.0, 0.0), Vec3::ZERO, 6.0), Some(Vec3::new(0.0, -2.0, 0.0)));
        assert_eq!(moved(Vec3::new(0.0, -161.0, 0.0), Vec3::ZERO, 6.0), None);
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
        assert_eq!((counts(Rule::Painted, Named::Flood), counts(Rule::Painted, Named::Lamp)), (Some(Rule::Pale), None));
        assert_eq!((counts(Rule::Pale, Named::Off), counts(Rule::Pale, Named::Lamp)), (None, Some(Rule::Pale)));
        assert_eq!(counts(Rule::Lit, Named::Off), Some(Rule::Lit), "what gives light in the file does so whatever its name");
    }

    #[test]
    fn a_light_has_the_nearest_lamp_in_reach() {
        let parts = [(Vec3::X * 100.0, 1), (Vec3::X * 40.0, 2), (Vec3::X * -40.0, 3)];
        assert_eq!(nearest(Vec3::ZERO, SNAP_REACH, &parts), Some(2));
        assert_eq!(nearest(Vec3::X * 90.0, NEAR, &parts), Some(1));
        assert_eq!(nearest(Vec3::Y * 100.0, NEAR, &parts), None);
        assert!(!fits(Rule::Lit, [1.0, 4.0, 200.0]), "a string of lights");
        assert!(fits(Rule::Pale, [20.0, 30.0, 100.0]), "a floodlight on its stand");
    }
}
