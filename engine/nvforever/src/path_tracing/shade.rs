//! Less of the shade the models carry painted (nvf-assets painted_shade.rs), for as long as path tracing
//! acts: the traced light makes its own, and both together are black corners.
//!
//! - The tune `shade-cards`: the share the cards keep, the soft black patches under furniture and the
//!   sheets that darken walls and floors.
//! - The tune `baked-shade`: the share kept of the shade in the models' vertex colours. It reaches the
//!   picture with the fog ([`crate::fog::falloff`]) and the rays in `pt_extra` (materials.rs).
//!
//! Both are asked every frame, and 1 while path tracing does not act: nothing is missing then.

use super::settings::tuned;
use bevy::prelude::*;
use nvf_assets::painted_shade::{alpha, keep, set_cards};
use nvf_assets::NifMaterial;

/// The shares kept [design].
pub(super) const CARDS: f32 = 0.0;
pub(super) const BAKED: f32 = 0.4;

fn share(on: bool, tuned: f32) -> f32 {
    if on { tuned.clamp(0.0, 1.0) } else { 1.0 }
}

fn cards() -> f32 {
    share(super::on(), tuned("shade-cards", CARDS))
}

/// How much of the shade in vertex colours is lifted now.
pub(crate) fn lift() -> f32 {
    1.0 - share(super::on(), tuned("baked-shade", BAKED))
}

/// The cards' materials keep the share as it is now: all when it changes, and those that come (a model
/// may have been read before it did).
fn follow(mut materials: ResMut<Assets<NifMaterial>>, mut events: MessageReader<AssetEvent<NifMaterial>>, mut last: Local<Option<f32>>) {
    let share = cards();
    set_cards(share);
    let stale = |materials: &Assets<NifMaterial>, id| materials.get(id).is_some_and(|m| alpha(m, share).is_some_and(|a| a != m.base.base_color.alpha()));
    let ids: Vec<AssetId<NifMaterial>> = if last.replace(share) == Some(share) {
        events.read().filter_map(|e| if let AssetEvent::Added { id } = e { Some(*id) } else { None }).filter(|id| stale(&materials, *id)).collect()
    } else {
        events.clear();
        materials.ids().filter(|id| stale(&materials, *id)).collect()
    };
    for id in ids {
        if let Some(mut material) = materials.get_mut(id) {
            keep(&mut material, share);
        }
    }
}

pub(super) fn build(app: &mut App) {
    set_cards(cards());
    app.add_systems(Update, follow);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_missing_while_path_tracing_does_not_act() {
        assert_eq!(share(false, 0.0), 1.0);
        assert_eq!((share(true, 0.4), share(true, 7.0)), (0.4, 1.0));
        assert_eq!(lift(), 0.0, "a test run asks for no path tracing");
    }

    #[test]
    fn the_cards_follow_the_share_and_what_comes_later_too() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default())).init_asset::<NifMaterial>().add_systems(Update, follow);
        let mut material = nvf_assets::nif_material::nif_material(StandardMaterial { base_color: Color::srgba(1.0, 1.0, 1.0, 0.2), ..default() });
        let plain = app.world_mut().resource_mut::<Assets<NifMaterial>>().add(material.clone());
        // As a model read under another share: its own alpha is 0.8.
        material.extension.shade_card = Some(0.8);
        let first = app.world_mut().resource_mut::<Assets<NifMaterial>>().add(material.clone());
        app.update();
        let later = app.world_mut().resource_mut::<Assets<NifMaterial>>().add(material);
        app.update();
        app.update();
        let at = |id: &Handle<NifMaterial>| app.world().resource::<Assets<NifMaterial>>().get(id).unwrap().base.base_color.alpha();
        assert_eq!((at(&plain), at(&first), at(&later)), (0.2, 0.8, 0.8));
    }
}
