//! Shade the game's models carry painted, which traced light makes by itself: the path tracer asks for
//! less of it, live. Nothing here acts in a run that did not ask for path tracing, and a share of 1 is the
//! model as it is stored.
//!
//! **Cards** ([`is_card`]): soft black patches under furniture, and sheets that multiply what lies
//! behind them. The share is their material's own alpha, so no shader knows of it.

use std::sync::atomic::{AtomicU32, Ordering};

use bevy::prelude::{AlphaMode, Alpha};
use fnv_nif::Struct;

use crate::nif_spawn::{clean_vertex_color, shape_alpha_mode, Props};
use crate::NifMaterial;

/// Alpha from which a black patch is the dark of a hole (a tunnel's mouth, a recessed lamp), not a
/// shadow [observed: 206 shapes of the archives reach 1, the patches under furniture 0.4 to 0.8].
const HOLE: f32 = 0.95;
/// A multiplied card's darkest and brightest vertex [observed: 0.2 to 0.4 and 1]; darker ones are
/// meant to be black.
const CARD: (f32, f32) = (0.1, 0.9);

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

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::StandardMaterial;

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
}
