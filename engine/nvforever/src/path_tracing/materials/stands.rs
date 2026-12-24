//! Which materials glow for a placed lamp (`PT_FLAG_HAS_LAMP`) [design]. The game sets a light beside
//! nearly every fixture; a diffuse ray that met the fixture's glowing glass would count that light a
//! second time.
//!
//! Judged by where the shapes stand, as the lamp shadows find a lamp's housing (light_shadows.rs
//! `LightFixture`, `FIXTURE_MARGIN`, `FIXTURE_RADIUS`): a fixture's shape with a lamp within
//! [`FIXTURE_REACH`], or a small shape a lamp lies in or beside. A row is a material's, shared by all
//! its shapes, so it is marked when at least half of them have their lamp.

use crate::light_shadows::{LightFixture, ShadowSource, FIXTURE_MARGIN, FIXTURE_RADIUS};
use bevy::asset::UntypedAssetId;
use bevy::camera::primitives::Aabb;
use bevy::prelude::*;
use nvf_assets::NifMaterial;
use std::collections::{HashMap, HashSet};

/// How far a fixture's lamp hangs from it (light_shadows.rs `LightFixture`: half of the interiors'
/// lamps without a model lie within 89 units of a lamp model, more than half of all within 160)
/// [observed there].
const FIXTURE_REACH: f32 = 160.0;

struct Shape {
    material: AssetId<NifMaterial>,
    to_world: GlobalTransform,
    aabb: Aabb,
    fixture: bool,
}

#[derive(Resource, Default)]
pub(super) struct LampStands {
    shapes: HashMap<Entity, Shape>,
    marked: HashSet<AssetId<NifMaterial>>,
    version: u32,
}

impl LampStands {
    pub(super) fn version(&self) -> u32 {
        self.version
    }

    pub(super) fn materials(&self) -> HashSet<UntypedAssetId> {
        self.marked.iter().map(|id| id.untyped()).collect()
    }

    fn mark(&mut self, lamps: &[Vec3]) {
        let mut tally: HashMap<AssetId<NifMaterial>, (u32, u32)> = HashMap::new();
        for shape in self.shapes.values() {
            let (all, with) = tally.entry(shape.material).or_default();
            *all += 1;
            *with += u32::from(lamps.iter().any(|&l| stands_by(shape, l)));
        }
        let now: HashSet<_> = tally.into_iter().filter(|(_, (all, with))| 2 * with >= *all).map(|(id, _)| id).collect();
        if now != self.marked {
            self.marked = now;
            self.version = self.version.wrapping_add(1);
        }
    }
}

/// Whether `lamp` is the light of `shape`.
fn stands_by(shape: &Shape, lamp: Vec3) -> bool {
    let to_world = shape.to_world.affine();
    let m = to_world.matrix3;
    let scale = Vec3::new(m.x_axis.length(), m.y_axis.length(), m.z_axis.length());
    let half = Vec3::from(shape.aabb.half_extents) * scale;
    let centre = Vec3::from(to_world.transform_point3a(shape.aabb.center));
    let reach = if shape.fixture { FIXTURE_REACH } else { FIXTURE_MARGIN };
    if half.length() > FIXTURE_RADIUS && !shape.fixture || centre.distance(lamp) > half.length() + reach {
        return false;
    }
    if scale.min_element() <= 1e-6 {
        return false;
    }
    let local = Vec3::from(to_world.inverse().transform_point3a(lamp.into()) - shape.aabb.center) * scale;
    (local.abs() - half).max(Vec3::ZERO).length() <= reach
}

/// Whether a surface can send light: what it is now, or a glow map a controller may light.
fn glows(m: &NifMaterial) -> bool {
    let b = &m.base;
    b.unlit || b.emissive_texture.is_some() || b.emissive.red.max(b.emissive.green).max(b.emissive.blue) > 0.0
}

type Shapes<'a> = (Entity, &'a MeshMaterial3d<NifMaterial>, &'a GlobalTransform, &'a Aabb, Has<LightFixture>);
type NewShapes = Or<(Changed<MeshMaterial3d<NifMaterial>>, Added<Aabb>, Added<LightFixture>)>;
type Lamps = (Or<(With<PointLight>, With<SpotLight>)>, Without<ShadowSource>, Without<crate::flashlight::PlayerFlashlight>);
type NewLamps = (Lamps, Or<(Added<PointLight>, Added<SpotLight>)>);

/// In `Last`, where the frame's transforms are settled; nothing but the queries while nothing comes
/// or goes.
pub(super) fn judge(
    mut stands: ResMut<LampStands>,
    new: Query<Shapes, NewShapes>,
    mut gone: RemovedComponents<MeshMaterial3d<NifMaterial>>,
    lamps: Query<&GlobalTransform, Lamps>,
    new_lamps: Query<(), NewLamps>,
    materials: Res<Assets<NifMaterial>>,
) {
    let mut moved = !new_lamps.is_empty();
    for entity in gone.read() {
        moved |= stands.shapes.remove(&entity).is_some();
    }
    for (entity, material, at, aabb, fixture) in &new {
        if materials.get(&material.0).is_some_and(glows) {
            stands.shapes.insert(entity, Shape { material: material.0.id(), to_world: *at, aabb: *aabb, fixture });
            moved = true;
        } else {
            moved |= stands.shapes.remove(&entity).is_some();
        }
    }
    if moved {
        let lamps: Vec<Vec3> = lamps.iter().map(GlobalTransform::translation).collect();
        stands.mark(&lamps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::uuid::Uuid;

    fn shape(n: u128, at: Vec3, half: f32, fixture: bool) -> Shape {
        Shape {
            material: AssetId::Uuid { uuid: Uuid::from_u128(n) },
            to_world: GlobalTransform::from_translation(at),
            aabb: Aabb { center: Vec3::ZERO.into(), half_extents: Vec3::splat(half).into() },
            fixture,
        }
    }

    #[test]
    fn a_lamp_is_a_fixtures_from_afar_and_another_shapes_from_beside_it() {
        assert!(stands_by(&shape(1, Vec3::ZERO, 10.0, true), Vec3::new(0.0, -160.0, 0.0)));
        assert!(!stands_by(&shape(1, Vec3::ZERO, 10.0, true), Vec3::new(0.0, -171.0, 0.0)));
        assert!(stands_by(&shape(1, Vec3::ZERO, 10.0, false), Vec3::new(25.0, 0.0, 0.0)));
        assert!(!stands_by(&shape(1, Vec3::ZERO, 10.0, false), Vec3::new(27.0, 0.0, 0.0)));
        assert!(!stands_by(&shape(1, Vec3::ZERO, 200.0, false), Vec3::ZERO), "a wall is no housing");
        let mut big = shape(1, Vec3::ZERO, 10.0, false);
        big.to_world = GlobalTransform::from_scale(Vec3::splat(2.0));
        assert!(stands_by(&big, Vec3::new(36.0, 0.0, 0.0)), "the margin is in world units");
    }

    #[test]
    fn a_material_is_marked_when_half_its_shapes_have_their_lamp() {
        let mut s = LampStands::default();
        let mut world = World::new();
        for x in [0.0, 1000.0, 2000.0] {
            s.shapes.insert(world.spawn_empty().id(), shape(1, Vec3::new(x, 0.0, 0.0), 10.0, true));
        }
        s.mark(&[Vec3::ZERO]);
        assert_eq!((s.materials().len(), s.version()), (0, 0));
        s.mark(&[Vec3::ZERO, Vec3::new(1000.0, 50.0, 0.0)]);
        assert_eq!((s.materials().len(), s.version()), (1, 1));
        s.mark(&[Vec3::ZERO, Vec3::new(1000.0, 50.0, 0.0)]);
        assert_eq!(s.version(), 1, "nothing changed");
    }
}
