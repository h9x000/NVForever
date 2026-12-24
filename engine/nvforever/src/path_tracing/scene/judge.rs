//! What a ray may meet, and as what: the rules of the scene's extraction ([`super::gather`]) on
//! plain values [design].

use crate::place_layers::{self, PlaceLayered, Slot};
use crate::rooms::RoomHidden;
use bevy::camera::visibility::{RenderLayers, VisibilityRange};
use bevy::prelude::*;
use nvf_assets::NifMaterial;
use nvf_pathtrace::layout::{MASK_ACTOR, MASK_FIXTURE, MASK_FOLIAGE, MASK_PLAYER, MASK_WORLD};

/// What a NIF material is to a ray.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Verdict {
    /// A ray stops at it: at its whole triangles or its cut-out ones.
    pub(super) solid: bool,
}

/// Solid nearly by the bounce light's rule (rtgi_collect/capture.rs `material`): added, multiplied,
/// plainly blended and refracting shapes are passed; blended shapes with a cut stop a ray at it, those
/// that write depth (hair) too, as the material table cuts them. Left out besides: blended decals (they lie in the surface
/// under them, which holds their place; the roads are cut-out decal shapes with a height of their own,
/// [observed: Goodsprings' road against the raster depth, 2026-12-24]), the first person's own copies, and the Pip-Boy's screen.
pub(super) fn verdict(m: &NifMaterial) -> Verdict {
    let (b, x) = (&m.base, &m.extension);
    let stops = match b.alpha_mode {
        AlphaMode::Add | AlphaMode::Multiply => false,
        AlphaMode::Blend | AlphaMode::Premultiplied => x.alpha_cut > 0.0,
        _ => true,
    };
    Verdict { solid: stops && !x.refract && (!x.decal || !matches!(b.alpha_mode, AlphaMode::Blend | AlphaMode::Premultiplied)) && !x.first_person && !x.pipboy_screen }
}

/// The layers an entity would be drawn on if no room or occlusion plane hid it: light comes round the
/// corner from what the eye cannot see.
fn unhidden(layers: Option<&RenderLayers>, hidden: Option<&RoomHidden>, placed: Option<&PlaceLayered>) -> RenderLayers {
    match hidden {
        Some(RoomHidden(before)) => place_layers::restored(placed, before.as_ref()).unwrap_or_default(),
        None => layers.cloned().unwrap_or_default(),
    }
}

/// Whether an entity stands in the current place's light: on the place's own layer (never the staged
/// place's, nor a menu's), or of the player's body, as the lamps' shadows take their casters
/// (light_shadows.rs). The second: it is of the player's body.
pub(super) fn placed_in(current: Slot, layers: Option<&RenderLayers>, hidden: Option<&RoomHidden>, placed: Option<&PlaceLayered>) -> (bool, bool) {
    let layers = unhidden(layers, hidden, placed);
    let body = layers.intersects(&RenderLayers::from_layers(&[crate::sky::SHADOW_LAYER, crate::sky::BODY_LAYER]));
    (body || layers.intersects(&RenderLayers::layer(current.place())), body)
}

/// Whether a mesh with a visibility range stands in the scene at `distance` from the eye. A range is a
/// dither (fade.rs): a cell fading in and the distant mesh that stands for it share the pixels, but a
/// ray would meet both, so whichever has the larger share stands, the one coming in at a tie.
pub(super) fn shown(range: Option<&VisibilityRange>, distance: f32) -> bool {
    let Some(r) = range else { return true };
    let share = |from: f32, to: f32| if to > from { ((distance - from) / (to - from)).clamp(0.0, 1.0) } else { f32::from(distance >= from) };
    share(r.start_margin.start, r.start_margin.end) >= 0.5 && share(r.end_margin.start, r.end_margin.end) < 0.5
}

/// What a shape hangs under.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Above {
    pub(super) actor: bool,
    pub(super) player: bool,
}

/// The shape's one mask bit: the player's body before any actor's, a lamp's housing before foliage.
pub(super) fn mask(above: Above, body: bool, fixture: bool, foliage: bool) -> u8 {
    if body || above.player {
        MASK_PLAYER
    } else if above.actor {
        MASK_ACTOR
    } else if fixture {
        MASK_FIXTURE
    } else if foliage {
        MASK_FOLIAGE
    } else {
        MASK_WORLD
    }
}

/// The scene's origin for an eye at `eye`: the nearest multiple of [`super::ORIGIN_STEP`], kept until
/// the eye is well past half way to the next, so that standing on the line does not move the whole
/// scene each frame.
pub(super) fn origin(was: Option<Vec3>, eye: Vec3) -> Vec3 {
    const STEP: f32 = super::ORIGIN_STEP;
    match was {
        Some(o) if (eye - o).abs().max_element() <= 0.75 * STEP => o,
        _ if eye.is_finite() => (eye / STEP).round() * STEP,
        was => was.unwrap_or_default(),
    }
}

/// Frames between two skinnings of an actor `distance` away.
pub(super) fn skin_every(distance: f32) -> u32 {
    match distance {
        d if d < 1024.0 => 1,
        d if d < 2048.0 => 2,
        d if d < 4096.0 => 4,
        _ => 8,
    }
}

/// A skinned shape waiting: its place in the caller's list, frames since it was skinned (none: never),
/// its distance and its vertices.
#[derive(Clone, Copy, Debug)]
pub(super) struct Waiting {
    pub(super) at: usize,
    pub(super) age: Option<u32>,
    pub(super) distance: f32,
    pub(super) vertices: u32,
}

/// Frames between two growings of a patch of grass `distance` away: near the eye its blades and their
/// shadows sway with the picture's; far off a blade is a few pixels and its sway less than one.
pub(super) fn grass_every(distance: f32) -> u32 {
    match distance {
        d if d < 768.0 => 1,
        d if d < 1536.0 => 2,
        d if d < 3072.0 => 6,
        _ => 20,
    }
}

/// Which shapes are moved this frame, each due `every` so many frames by its distance, within `most`
/// vertices (one is always taken): those never moved first, nearest first, then the ones furthest past
/// their time.
pub(super) fn due_order(mut waiting: Vec<Waiting>, most: u32, every: fn(f32) -> u32) -> Vec<usize> {
    waiting.retain(|w| w.age.is_none_or(|a| a >= every(w.distance)));
    let late = |w: &Waiting| w.age.map_or(f32::INFINITY, |a| a as f32 / every(w.distance) as f32);
    waiting.sort_by(|a, b| late(b).total_cmp(&late(a)).then(a.distance.total_cmp(&b.distance)));
    let mut spent = 0u32;
    let mut out = Vec::new();
    for w in waiting {
        if spent > 0 && spent.saturating_add(w.vertices) > most {
            continue;
        }
        spent = spent.saturating_add(w.vertices);
        out.push(w.at);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fade;
    use crate::rooms::CULL_LAYER;

    #[test]
    fn a_ray_passes_what_is_blended_and_stops_at_what_is_cut_out() {
        let of = |mode, f: fn(&mut NifMaterial)| {
            let mut m = NifMaterial { base: StandardMaterial { alpha_mode: mode, ..default() }, extension: default() };
            f(&mut m);
            verdict(&m).solid
        };
        assert!(of(AlphaMode::Opaque, |_| {}) && of(AlphaMode::Mask(0.5), |_| {}));
        assert!(of(AlphaMode::Blend, |m| m.extension.alpha_cut = 0.5));
        // Hair.
        assert!(of(AlphaMode::Blend, |m| (m.extension.alpha_cut, m.extension.depth_write) = (0.1, true)));
        for mode in [AlphaMode::Blend, AlphaMode::Add, AlphaMode::Multiply, AlphaMode::Premultiplied] {
            assert!(!of(mode, |_| {}), "{mode:?}");
        }
        assert!(!of(AlphaMode::Opaque, |m| m.extension.refract = true));
        // A road is a decal shape that stands above the land; a stain blended over a wall is not one.
        assert!(of(AlphaMode::Opaque, |m| m.extension.decal = true) && of(AlphaMode::Mask(0.5), |m| m.extension.decal = true));
        assert!(!of(AlphaMode::Blend, |m| (m.extension.decal, m.extension.alpha_cut) = (true, 0.1)));
        assert!(!of(AlphaMode::Opaque, |m| m.extension.first_person = true));
    }

    #[test]
    fn a_wall_in_a_culled_room_still_stops_light_and_another_place_does_not() {
        let layer = RenderLayers::layer;
        assert_eq!(placed_in(Slot::A, None, None, None), (true, false));
        // Hidden by its room or behind an occlusion plane.
        assert_eq!(placed_in(Slot::A, Some(&layer(CULL_LAYER)), Some(&RoomHidden(None)), None), (true, false));
        let b = PlaceLayered(Slot::B);
        assert_eq!(placed_in(Slot::B, Some(&layer(CULL_LAYER)), Some(&RoomHidden(Some(layer(5)))), Some(&b)), (true, false));
        // The staged place, and the place left behind.
        assert_eq!(placed_in(Slot::A, Some(&layer(5)), None, Some(&b)), (false, false));
        assert_eq!(placed_in(Slot::A, Some(&layer(CULL_LAYER)), Some(&RoomHidden(Some(layer(5)))), Some(&b)), (false, false));
        assert_eq!(placed_in(Slot::B, None, None, None), (false, false));
        // The player's body, seen or not, in any place; the first person's arms and a menu never.
        for l in [crate::sky::SHADOW_LAYER, crate::sky::BODY_LAYER] {
            assert_eq!(placed_in(Slot::B, Some(&layer(l)), None, None), (true, true));
        }
        for l in [crate::sky::ARMS_LAYER, crate::reflection::WATER_LAYER, 40] {
            assert_eq!(placed_in(Slot::A, Some(&layer(l)), None, None), (false, false));
        }
    }

    #[test]
    fn of_a_cell_and_what_stands_for_it_one_is_in_the_scene_at_every_step() {
        for k in 0..=fade::STEPS {
            for distance in [0.0, 3000.0, 200_000.0] {
                let (cell, far) = (shown(Some(&fade::drawn(k)), distance), shown(Some(&fade::complement(k)), distance));
                assert_eq!((cell, far), (k >= 8, k < 8), "step {k} at {distance}");
            }
        }
        let within = fade::drawn_within(Some(1000.0), 0.2);
        assert!(shown(Some(&within), 1050.0) && !shown(Some(&within), 1150.0) && shown(None, 1e9));
    }

    #[test]
    fn each_shape_has_one_mask() {
        let (none, actor, player) = (Above::default(), Above { actor: true, player: false }, Above { actor: true, player: true });
        assert_eq!(mask(none, false, false, false), MASK_WORLD);
        assert_eq!(mask(none, false, true, true), MASK_FIXTURE);
        assert_eq!(mask(none, false, false, true), MASK_FOLIAGE);
        assert_eq!(mask(actor, false, true, false), MASK_ACTOR);
        assert_eq!(mask(player, false, false, false), MASK_PLAYER);
        assert_eq!(mask(none, true, false, false), MASK_PLAYER);
    }

    #[test]
    fn the_origin_stays_while_the_eye_is_near_it() {
        let step = super::super::ORIGIN_STEP;
        assert_eq!(origin(None, Vec3::new(-67_000.0, 8000.0, 1500.0)), Vec3::new(-16.0, 2.0, 0.0) * step);
        let at = Vec3::new(step, 0.0, 0.0);
        assert_eq!(origin(Some(at), Vec3::new(1.7 * step, 0.0, 0.0)), at);
        assert_eq!(origin(Some(at), Vec3::new(1.8 * step, 0.0, 0.0)), Vec3::new(2.0 * step, 0.0, 0.0));
        assert_eq!(origin(Some(at), Vec3::NAN), at);
    }

    #[test]
    fn near_actors_are_skinned_each_frame_and_new_ones_first() {
        let w = |at, age, distance, vertices| Waiting { at, age, distance, vertices };
        let all = vec![w(0, Some(1), 500.0, 10), w(1, Some(1), 3000.0, 10), w(2, Some(4), 3000.0, 10), w(3, None, 9000.0, 10), w(4, Some(16), 5000.0, 10)];
        assert_eq!(due_order(all.clone(), 1000, skin_every), [3, 4, 0, 2]);
        assert_eq!(due_order(all, 20, skin_every), [3, 4]);
        assert_eq!(due_order(vec![w(7, Some(1), 0.0, 5000)], 20, skin_every), [7]);
    }
}
