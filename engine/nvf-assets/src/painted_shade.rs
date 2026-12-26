//! Shade the game's models carry painted, which traced light makes by itself: the path tracer asks for
//! less of it, live. Nothing here acts in a run that did not ask for path tracing, and a share of 1 is the
//! model as it is stored.
//!
//! - **Cards** ([`is_card`]): soft black patches under furniture, and sheets that multiply what lies
//!   behind them. The share is their material's own alpha, so no shader knows of it.
//! - **Vertex colours** ([`pack_shade`]): the dark corners of a lit shape. What the shaders need of the
//!   shape goes with its material ([`crate::nif_material::NifSurface::shade`]); how much is lifted comes
//!   with the view (surface_pt.wesl `nvf_pt_lifted`, nvf-pathtrace material.wgsl `pt_lifted`).

use std::sync::atomic::{AtomicU32, Ordering};

use bevy::math::Vec3;
use bevy::mesh::{Mesh, VertexAttributeValues};
use bevy::prelude::{AlphaMode, Alpha};
use fnv_nif::Struct;

use crate::nif_spawn::{clean_vertex_color, shape_alpha_mode, Props};
use crate::surface_class::{pack, unpack, Class};
use crate::NifMaterial;

/// Alpha from which a black patch is the dark of a hole (a tunnel's mouth, a recessed lamp), not a
/// shadow [observed: 206 shapes of the archives reach 1, the patches under furniture 0.4 to 0.8].
const HOLE: f32 = 0.95;
/// A multiplied card's darkest and brightest vertex [observed: 0.2 to 0.4 and 1]; darker ones are
/// meant to be black.
const CARD: (f32, f32) = (0.1, 0.9);

/// The share of the light that reaches a vertex, over the shape's own bright level, below which the
/// difference is not worth a rule.
const LEAST_SHADE: f32 = 0.02;

const LUMA: Vec3 = Vec3::new(0.2126, 0.7152, 0.0722);

static CARDS: AtomicU32 = AtomicU32::new(1.0f32.to_bits());

/// The share of their shade the cards keep, for the materials made from now on ([`keep`] for the rest).
pub fn set_cards(share: f32) {
    CARDS.store(share.to_bits(), Ordering::Relaxed);
}

/// Whether a shape is a card of painted shade: a model of the world's (not of the interface, whose
/// scopes and slides are shaded so on purpose), unlit, without a picture and moved by no clip; black
/// with an alpha that varies and never is whole, or multiplied from a shade to white. Never told by its
/// own name [design].
pub(crate) fn is_card(path: &str, props: &Props, data: &Struct) -> bool {
    let path = path.to_ascii_lowercase().replace('/', "\\");
    if path.split('\\').any(|folder| folder == "interface") || !props.is_still() || !props.unlit_part() || !props.textures.iter().all(String::is_empty) {
        return false;
    }
    let colours = data.floats("vertex_colors").unwrap_or_default();
    if props.shadow_patch {
        return is_soft(colours.as_chunks::<4>().0);
    }
    shape_alpha_mode(props) == AlphaMode::Multiply && is_shade(colours.as_chunks::<4>().0)
}

/// Whether a black patch is a shadow through and through.
fn is_soft(colours: &[[f32; 4]]) -> bool {
    colours.iter().all(|c| clean_vertex_color(*c, true)[3] < HOLE)
}

/// Whether what these colours multiply by goes from white to a shade, and not to black.
fn is_shade(colours: &[[f32; 4]]) -> bool {
    let bright = || colours.iter().map(|c| clean_vertex_color(*c, false)).map(|c| c[0].max(c[1]).max(c[2]));
    bright().fold(0.0, f32::max) > CARD.1 && bright().fold(1.0, f32::min) >= CARD.0
}

/// Marks `material` as a card's, and has it keep the share set by [`set_cards`].
pub(crate) fn mark(material: &mut NifMaterial) {
    material.extension.shade_card = Some(material.base.base_color.alpha());
    keep(material, f32::from_bits(CARDS.load(Ordering::Relaxed)));
}

/// The alpha a card's material has where it keeps `share` of its shade; none for any other material.
pub fn alpha(material: &NifMaterial, share: f32) -> Option<f32> {
    material.extension.shade_card.map(|own| own * share)
}

pub fn keep(material: &mut NifMaterial, share: f32) {
    if let Some(alpha) = alpha(material, share) {
        material.base.base_color.set_alpha(alpha);
    }
}

/// The shade in the vertex colours of a lit shape of `class`, as the shaders take it: the bright level
/// that counts as unshaded (nine tenths of the vertices are no brighter) and the red and the blue
/// share of the mean colour, in three bytes; 0 where nothing varies. Not of plants, whose roots are
/// dark by design, nor of people.
pub(crate) fn pack_shade(mesh: &Mesh, class: Class) -> f32 {
    if matches!(class, Class::Foliage | Class::Brush | Class::Skin | Class::Hair | Class::Eye) {
        return 0.0;
    }
    let Some(VertexAttributeValues::Float32x4(colours)) = mesh.attribute(Mesh::ATTRIBUTE_COLOR) else { return 0.0 };
    let mut bright: Vec<f32> = colours.iter().map(|c| LUMA.dot(Vec3::new(c[0], c[1], c[2]))).collect();
    if bright.is_empty() {
        return 0.0;
    }
    bright.sort_by(f32::total_cmp);
    let level = bright[(bright.len() - 1) * 9 / 10];
    let mean: Vec3 = colours.iter().map(|c| Vec3::new(c[0], c[1], c[2])).sum();
    let sum = mean.element_sum();
    if level - bright[0] < LEAST_SHADE || sum <= 0.0 {
        return 0.0;
    }
    pack([level.max(1.0 / 255.0), mean.x / sum, mean.z / sum])
}

/// The CPU mirror of surface_pt.wesl `nvf_pt_lifted`.
pub fn lifted(colour: Vec3, shade: f32, lift: f32) -> Vec3 {
    if shade <= 0.0 || lift <= 0.0 {
        return colour;
    }
    let step = |low: f32, high: f32, x: f32| {
        let t = ((x - low) / (high - low)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let own = unpack(shade);
    let hue = Vec3::new(own[1], (1.0 - own[1] - own[2]).max(0.0), own[2]);
    let sum = colour.element_sum();
    let l = LUMA.dot(colour);
    let off = (colour / sum.max(1e-4) - hue).abs();
    let grey = 1.0 - step(0.02, 0.07, off.max_element() - 0.01 / sum.max(0.01));
    let tint = (hue / LUMA.dot(hue).max(1e-4)).lerp(colour / l.max(1e-4), step(0.0, 0.05, l));
    colour + tint * ((own[0] - l).max(0.0) * lift * grey)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::PrimitiveTopology;
    use bevy::prelude::StandardMaterial;

    fn shape(colours: &[[f32; 3]]) -> Mesh {
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::all());
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colours.iter().map(|c| [c[0], c[1], c[2], 1.0]).collect::<Vec<_>>());
        mesh
    }

    #[test]
    fn a_patch_that_is_black_somewhere_is_a_hole() {
        assert!(is_soft(&[[0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.8]]));
        assert!(!is_soft(&[[0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]]));
    }

    #[test]
    fn a_card_goes_from_white_to_a_shade() {
        let grey = |v: f32| [v, v, v, 1.0];
        assert!(is_shade(&[grey(1.0), grey(0.3)]));
        assert!(!is_shade(&[grey(1.0), grey(0.0)]), "black is meant");
        assert!(!is_shade(&[grey(0.6), grey(0.3)]), "a tint of all behind it");
        assert!(!is_shade(&[]));
    }

    #[test]
    fn a_card_keeps_its_own_alpha_to_come_back_to() {
        let mut card = crate::nif_material::nif_material(StandardMaterial::default());
        assert_eq!(alpha(&card, 0.0), None);
        keep(&mut card, 0.0);
        assert_eq!(card.base.base_color.alpha(), 1.0, "no card");
        card.base.base_color.set_alpha(0.8);
        mark(&mut card);
        assert_eq!(card.base.base_color.alpha(), 0.8);
        for (share, left) in [(0.0, 0.0), (0.5, 0.4), (1.0, 0.8)] {
            keep(&mut card, share);
            assert!((card.base.base_color.alpha() - left).abs() < 1e-6, "{share}");
        }
    }

    #[test]
    fn shade_is_lifted_part_way_and_nothing_else_moves() {
        let mut colours = vec![[0.9, 0.9, 0.9]; 8];
        colours.extend([[0.3, 0.3, 0.3], [0.0, 0.0, 0.0]]);
        let shade = pack_shade(&shape(&colours), Class::Mineral);
        let to = |v: f32, lift| lifted(Vec3::splat(v), shade, lift);
        assert_eq!(to(0.3, 0.0), Vec3::splat(0.3));
        assert!((to(0.3, 0.5) - Vec3::splat(0.6)).abs().max_element() < 0.01, "{}", to(0.3, 0.5));
        assert!((to(0.0, 0.5) - Vec3::splat(0.45)).abs().max_element() < 0.02, "black too: {}", to(0.0, 0.5));
        assert!((to(0.9, 1.0) - Vec3::splat(0.9)).abs().max_element() < 0.01);
        assert_eq!(to(1.0, 1.0), Vec3::ONE, "what is brighter stays");
        // Never past the level, never out of order.
        let mut last = 0.0;
        for k in 0..=90 {
            let now = to(k as f32 / 100.0, 0.6).x;
            assert!(now >= last - 1e-4 && now < 0.91, "{k}: {now} after {last}");
            last = now;
        }
    }

    #[test]
    fn a_shapes_own_colour_stays_and_paint_of_another_does_too() {
        // Red rock, darker in a cleft; and a green stain on it.
        let mut colours = vec![[0.9, 0.6, 0.45]; 9];
        colours.push([0.45, 0.3, 0.225]);
        let shade = pack_shade(&shape(&colours), Class::Mineral);
        let cleft = lifted(Vec3::new(0.45, 0.3, 0.225), shade, 1.0);
        assert!((cleft - Vec3::new(0.9, 0.6, 0.45)).abs().max_element() < 0.02, "{cleft}");
        let stain = Vec3::new(0.2, 0.4, 0.1);
        assert_eq!(lifted(stain, shade, 1.0), stain);
    }

    #[test]
    fn what_does_not_vary_and_plants_and_people_have_none() {
        assert_eq!(pack_shade(&shape(&[[0.5, 0.5, 0.5]; 4]), Class::Mineral), 0.0);
        assert_eq!(pack_shade(&shape(&[[0.0; 3]; 4]), Class::Mineral), 0.0);
        for class in [Class::Foliage, Class::Brush, Class::Skin, Class::Hair, Class::Eye] {
            assert_eq!(pack_shade(&shape(&[[1.0; 3], [0.1; 3]]), class), 0.0, "{class:?}");
        }
        assert_eq!(pack_shade(&Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::all()), Class::Mineral), 0.0);
    }
}
