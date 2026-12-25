//! The scene's own extraction [design]: every shape of the current place a ray may meet, whether or
//! not the eye sees it. It reads `InheritedVisibility`, never `ViewVisibility`, and undoes the rooms'
//! and the occlusion planes' hiding ([`super::judge`]), so light neither leaks through a wall that was
//! culled nor loses the lamp-lit wall behind the eye.
//!
//! Only what changed is looked at: shapes that moved ([`moves`]), shapes something about which
//! changed ([`gather`]), and, since not every reason can be watched (a reference's marks, a draw
//! distance), [`SWEEP`] of the known ones a frame in turn.

use super::judge::{self, Above, Meets, Verdict, Waiting};
use super::SceneOrigin;
use crate::grass::{GrassChunk, GrassInstancedMaterial};
use crate::limbs::ActorRig;
use crate::place_layers::{PlaceLayered, PlaceSlots};
use crate::rooms::RoomHidden;
use crate::terrain::TerrainMaterial;
use crate::tree::{BarkMaterial, BillboardMaterial, LeafMaterial, LeafOrder};
use crate::water::WaterMaterial;
use bevy::asset::UntypedAssetId;
use bevy::camera::visibility::{RenderLayers, VisibilityRange};
use bevy::ecs::entity::EntityHashMap;
use bevy::ecs::system::SystemParam;
use bevy::math::Affine3A;
use bevy::mesh::MeshTag;
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::mesh::RenderMesh;
use bevy::render::render_asset::RenderAssets;
use bevy::render::storage::ShaderBuffer;
use bevy::render::sync_world::RenderEntity;
use bevy::render::Extract;
use nvf_assets::nif_surface_blend::{source_material, BlendShape};
use nvf_assets::NifMaterial;
use nvf_pathtrace::layout::MASK_WATER;
use nvf_play::RefVisual;

type CodemodMaterial = crate::codemod_gltf_pbr::CodemodPbrMaterial;

/// Known shapes looked at again a frame, changed or not.
const SWEEP: usize = 256;
/// The most vertices skinned a frame, outside a loading screen.
const SKIN_VERTICES: u32 = 150_000;
/// How far from the eye grass is in the scene [design]: about all the picture has. The rays' cost hardly
/// grows with it (0.2 ms from 4000 to 8000 at 1080p, Goodsprings at noon); its vertices do, fourfold.
const GRASS_REACH: f32 = 8000.0;
/// Entities climbed above a shape for its actor or reference.
const DEEPEST: usize = 64;

/// How a shape's triangles come to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Form {
    /// Its mesh, placed.
    Rigid,
    /// Its mesh with the leaf cards spread, placed.
    Leaves,
    /// The same of upright cards, each a distant tree.
    Boards,
    /// Skinned into scene space.
    Skinned,
    /// A patch of grass: `plants` of its material's records from `first` on, grown in its cell's space.
    Grass { first: u32, plants: u32 },
}

/// A shape in the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Shape {
    pub(super) entity: Entity,
    pub(super) mesh: AssetId<Mesh>,
    pub(super) material: UntypedAssetId,
    pub(super) mask: u8,
    pub(super) form: Form,
    /// Mesh to world.
    pub(super) place: Affine3A,
    /// A patch of grass's middle in the world (elsewhere 0).
    pub(super) middle: Vec3,
    /// Glass that stands in a window.
    pub(super) pane: bool,
    /// How it shines as a lamp's part (shine.rs), 0 not.
    pub(super) shine: u32,
}

/// What a grass material's patches are grown with (grass.rs `GrassInstanced`).
#[derive(Clone, Copy, Debug)]
pub(super) struct GrassKind {
    pub(super) params: crate::grass::GrassParams,
    pub(super) model: AssetId<ShaderBuffer>,
    pub(super) plants: AssetId<ShaderBuffer>,
    pub(super) burn: AssetId<Image>,
}

/// A skinned shape to skin this frame, its joints' rows (three each) from `first_joint` on.
#[derive(Clone, Copy, Debug)]
pub(super) struct Skin {
    pub(super) slot: u32,
    pub(super) first_joint: u32,
    pub(super) joints: u32,
}

#[derive(Clone, Copy, Debug)]
struct Known {
    /// Its slot while it is in the scene.
    slot: Option<u32>,
    /// Its place in `Shapes::order`.
    at: u32,
    nif: Option<AssetId<NifMaterial>>,
    /// Why it is in no slot, for the log.
    why: &'static str,
}

/// When a skinned shape was last skinned, and by which joints.
#[derive(Clone, Copy, Debug, Default)]
struct Skinned {
    frame: Option<u32>,
    joints: u64,
}

/// Render world: the scene's shapes. A shape keeps its slot while it is in the scene; the slot is its
/// place in the top level structure and its row of `pt_instances`.
#[derive(Resource, Default)]
pub(super) struct Shapes {
    pub(super) slots: Vec<Option<Shape>>,
    free: Vec<u32>,
    known: EntityHashMap<Known>,
    order: Vec<Entity>,
    cursor: usize,
    skinned: HashMap<u32, Skinned>,
    verdicts: HashMap<AssetId<NifMaterial>, Verdict>,
    slots_of_places: Option<PlaceSlots>,
    frame: u32,
    /// Slots whose shape came, went or became another since the last [`super::Scene`] took them.
    pub(super) changed: HashSet<u32>,
    /// Slots whose shape moved.
    pub(super) moved: Vec<u32>,
    /// Meshes made or changed.
    pub(super) meshes: HashSet<AssetId<Mesh>>,
    pub(super) skins: Vec<Skin>,
    pub(super) joints: Vec<[f32; 4]>,
    pub(super) grass: HashMap<UntypedAssetId, GrassKind>,
    /// The world camera's view and its eye.
    pub(super) camera: Option<Entity>,
    pub(super) eye: Vec3,
    /// A loading screen is up.
    pub(super) loading: bool,
    /// The main thread's time this frame, milliseconds.
    pub(super) ms: f64,
}

impl Shapes {
    /// `entity` is `shape` now, or in no scene for a reason.
    fn set(&mut self, entity: Entity, nif: Option<AssetId<NifMaterial>>, shape: Result<Shape, &'static str>) {
        let (shape, why) = (shape.ok(), shape.err().unwrap_or_default());
        let at = self.order.len() as u32;
        let known = self.known.entry(entity).or_insert_with(|| {
            self.order.push(entity);
            Known { slot: None, at, nif, why }
        });
        (known.nif, known.why) = (nif, why);
        match (known.slot, shape) {
            (None, None) => {}
            (Some(slot), Some(shape)) => {
                let held = &mut self.slots[slot as usize];
                if let Some(was) = held {
                    if (Shape { place: was.place, shine: was.shine, ..shape }) != *was {
                        self.changed.insert(slot);
                    } else if was.place != shape.place || was.shine != shape.shine {
                        self.moved.push(slot);
                    }
                }
                *held = Some(shape);
            }
            (Some(slot), None) => {
                known.slot = None;
                self.release(slot);
            }
            (None, Some(shape)) => {
                let slot = self.free.pop().unwrap_or_else(|| {
                    self.slots.push(None);
                    self.slots.len() as u32 - 1
                });
                known.slot = Some(slot);
                self.slots[slot as usize] = Some(shape);
                self.changed.insert(slot);
            }
        }
        let skins = shape.is_some_and(|s| s.form == Form::Skinned);
        if let Some(slot) = self.known.get(&entity).and_then(|k| k.slot) {
            if !skins {
                self.skinned.remove(&slot);
            } else if self.changed.contains(&slot) {
                self.skinned.insert(slot, Skinned::default());
            }
        }
    }

    fn release(&mut self, slot: u32) {
        self.slots[slot as usize] = None;
        self.free.push(slot);
        self.changed.insert(slot);
        self.skinned.remove(&slot);
    }

    /// `entity` is gone, or no longer a mesh.
    fn forget(&mut self, entity: Entity) {
        let Some(known) = self.known.remove(&entity) else { return };
        if let Some(slot) = known.slot {
            self.release(slot);
        }
        self.order.swap_remove(known.at as usize);
        if let Some(moved) = self.order.get(known.at as usize) {
            if let Some(k) = self.known.get_mut(moved) {
                k.at = known.at;
            }
        }
    }

    /// The slot `entity` has, or why it has none; nothing of one that was never looked at.
    pub(super) fn fate(&self, entity: Entity) -> Option<Result<u32, &'static str>> {
        self.known.get(&entity).map(|k| k.slot.ok_or(k.why))
    }

    pub(super) fn known_entities(&self) -> usize {
        self.order.len()
    }

    /// The next entities of the sweep, in turn.
    fn sweep(&mut self) -> Vec<Entity> {
        let n = self.order.len();
        let from = if self.cursor < n { self.cursor } else { 0 };
        let to = (from + SWEEP).min(n);
        self.cursor = to;
        self.order[from..to].to_vec()
    }
}

type Drawn<'a> = (
    &'a Mesh3d,
    &'a GlobalTransform,
    &'a InheritedVisibility,
    (Option<&'a RenderLayers>, Option<&'a RoomHidden>, Option<&'a PlaceLayered>, Option<&'a VisibilityRange>),
    (
        Option<&'a MeshMaterial3d<NifMaterial>>,
        Option<&'a BlendShape>,
        Option<&'a MeshMaterial3d<TerrainMaterial>>,
        Option<&'a MeshMaterial3d<LeafMaterial>>,
        Option<&'a MeshMaterial3d<BarkMaterial>>,
        Option<&'a MeshMaterial3d<CodemodMaterial>>,
        Option<(&'a MeshMaterial3d<GrassInstancedMaterial>, &'a GrassChunk, &'a MeshTag)>,
        Option<&'a MeshMaterial3d<BillboardMaterial>>,
        Option<&'a MeshMaterial3d<WaterMaterial>>,
        Option<&'a MeshMaterial3d<StandardMaterial>>,
    ),
    (Has<SkinnedMesh>, Option<&'a LeafOrder>, Has<crate::light_shadows::LightFixture>, Option<&'a MeshTag>),
    (Option<&'static crate::solid_cores::SolidCore>, Has<crate::effect_shaders::Overlay>, Has<crate::fsr::FsrReactive>, Option<&'static bevy::camera::primitives::Aabb>),
);

type Touched = (
    With<Mesh3d>,
    Or<(
        Changed<Mesh3d>,
        Changed<InheritedVisibility>,
        Changed<RenderLayers>,
        Changed<RoomHidden>,
        Changed<PlaceLayered>,
        Changed<VisibilityRange>,
        Changed<SkinnedMesh>,
        Changed<MeshTag>,
        Or<(
            Changed<MeshMaterial3d<NifMaterial>>,
            Changed<BlendShape>,
            Changed<MeshMaterial3d<TerrainMaterial>>,
            Changed<MeshMaterial3d<LeafMaterial>>,
            Changed<MeshMaterial3d<BarkMaterial>>,
            Changed<MeshMaterial3d<CodemodMaterial>>,
            Changed<MeshMaterial3d<GrassInstancedMaterial>>,
            Changed<MeshMaterial3d<BillboardMaterial>>,
            Changed<MeshMaterial3d<WaterMaterial>>,
            Changed<MeshMaterial3d<StandardMaterial>>,
        )>,
    )>,
);

type Events<'w, 's, A> = Extract<'w, 's, MessageReader<'static, 'static, AssetEvent<A>>>;

/// A step of the climb in [`above`].
type Rung<'a> = (Option<&'a ChildOf>, Option<&'a RefVisual>, Has<ActorRig>);

type Moved = (With<Mesh3d>, Changed<GlobalTransform>);

/// What the main world tells of a shape.
#[derive(SystemParam)]
pub(super) struct MainWorld<'w, 's> {
    drawn: Extract<'w, 's, Query<'static, 'static, Drawn<'static>>>,
    touched: Extract<'w, 's, Query<'static, 'static, Entity, Touched>>,
    above: Extract<'w, 's, Query<'static, 'static, Rung<'static>>>,
    materials: Extract<'w, 's, Option<Res<'static, Assets<NifMaterial>>>>,
    grasses: Extract<'w, 's, Option<Res<'static, Assets<GrassInstancedMaterial>>>>,
    plains: Extract<'w, 's, Option<Res<'static, Assets<StandardMaterial>>>>,
    slots: Extract<'w, 's, Option<Res<'static, PlaceSlots>>>,
    loading: Extract<'w, 's, Option<Res<'static, nvf_play::loading::Loading>>>,
}

/// Components whose going is a change.
#[derive(SystemParam)]
pub(super) struct Gone<'w, 's> {
    mesh: Extract<'w, 's, RemovedComponents<'static, 'static, Mesh3d>>,
    layers: Extract<'w, 's, RemovedComponents<'static, 'static, RenderLayers>>,
    hidden: Extract<'w, 's, RemovedComponents<'static, 'static, RoomHidden>>,
    range: Extract<'w, 's, RemovedComponents<'static, 'static, VisibilityRange>>,
    nif: Extract<'w, 's, RemovedComponents<'static, 'static, MeshMaterial3d<NifMaterial>>>,
    blend: Extract<'w, 's, RemovedComponents<'static, 'static, BlendShape>>,
}

/// What a shape hangs under: the player's reference, an actor's rig.
fn above(world: &MainWorld, e: Entity) -> Above {
    let mut found = Above::default();
    let mut at = e;
    for _ in 0..DEEPEST {
        let Ok((parent, reference, rig)) = world.above.get(at) else { break };
        found.actor |= rig;
        found.player |= reference.is_some_and(|r| r.0 == fnv_sim::FormId::PLAYER_REF.0);
        match parent {
            Some(p) => at = p.parent(),
            None => break,
        }
    }
    found
}

impl Shapes {
    fn judge(&mut self, world: &MainWorld, slots: PlaceSlots, e: Entity) {
        let Ok((mesh, place, visible, (layers, hidden, placed, range), (nif, blend, land, leaf, bark, codemod, grass, board, water, plain), (skinned, orders, fixture, tag), (core, overlay, particles, bounds))) = world.drawn.get(e) else {
            self.forget(e);
            return;
        };
        let nif = source_material(nif, blend).map(Handle::id);
        let (material, foliage) = if let Some(id) = nif {
            (Some(id.untyped()), false)
        } else if let Some(m) = leaf {
            (Some(m.0.id().untyped()), true)
        } else if let Some(m) = bark {
            (Some(m.0.id().untyped()), true)
        } else if let Some((m, ..)) = grass {
            (Some(m.0.id().untyped()), true)
        } else if let Some(m) = board {
            (Some(m.0.id().untyped()), true)
        } else {
            let id = land.map(|m| m.0.id().untyped()).or_else(|| codemod.map(|m| m.0.id().untyped()));
            (id.or_else(|| water.map(|m| m.0.id().untyped())).or_else(|| plain.map(|m| m.0.id().untyped())), false)
        };
        let shape = material.ok_or("no material a ray knows").and_then(|material| {
            for (is, why) in [
                // The blend a lasting core belongs to is left out, and its core stands for it.
                (core.is_some_and(|c| !c.always()), "a solid core that comes and goes with the light in the air"),
                (overlay, "an effect over a shape that is there itself"),
                (particles, "particles"),
                (!visible.get(), judge::HIDDEN),
                (!place.affine().is_finite(), "nowhere"),
            ] {
                if is {
                    return Err(why);
                }
            }
            let (here, body) = judge::placed_in(slots.current, layers, hidden, placed, water.is_some());
            let arms = !here && judge::of_arms(layers, hidden, placed);
            if !here && !arms {
                return Err(judge::ELSEWHERE);
            }
            if !judge::shown(range, place.translation().distance(self.eye)) {
                return Err("another stands for it at this distance");
            }
            if let Some(m) = plain {
                let mode = world.plains.as_ref().and_then(|a| a.get(&m.0)).ok_or("its material is not there yet")?.alpha_mode;
                if !matches!(mode, AlphaMode::Opaque | AlphaMode::Mask(_) | AlphaMode::AlphaToCoverage) {
                    return Err("blended without a cut");
                }
            }
            let mut middle = Vec3::ZERO;
            let mut form = match (skinned, leaf.is_some(), board.is_some()) {
                (true, ..) => Form::Skinned,
                (_, true, _) => Form::Leaves,
                (.., true) => Form::Boards,
                _ => Form::Rigid,
            };
            if let Some((_, chunk, tag)) = grass {
                let (centre, radius, plants) = chunk.stand();
                middle = crate::world::game_to_bevy().transform_point(centre);
                if middle.distance(self.eye) - radius > super::super::settings::tuned("grass", GRASS_REACH) || plants == 0 {
                    return Err("grass beyond its reach");
                }
                form = Form::Grass { first: tag.value, plants };
            }
            let (mut foliage, mut glass, mut pane) = (foliage, false, false);
            let mut own = None;
            if nif.is_none() && arms {
                return Err(judge::ELSEWHERE);
            }
            if let Some(id) = nif {
                let held = match self.verdicts.get(&id) {
                    Some(v) => *v,
                    None => {
                        let v = judge::verdict(world.materials.as_ref().and_then(|m| m.get(id)).ok_or("its material is not there yet")?);
                        self.verdicts.insert(id, v);
                        v
                    }
                };
                own = judge::arms_mask(arms, held?)?;
                if let Meets::Glass { window } = held? {
                    glass = true;
                    pane = window && bounds.is_some_and(|b| judge::flat(b.half_extents.into()));
                }
                foliage = false;
            }
            Ok(Shape {
                entity: e,
                // A crown's meshes are its cards in several orders (tree.rs `LeafOrder`); a ray needs no
                // order, so it keeps one.
                mesh: orders.map_or(mesh.0.id(), |o| o.meshes[0].id()),
                material,
                mask: match () {
                    () if own.is_some() => own.unwrap_or_default(),
                    () if water.is_some() => MASK_WATER,
                    () if glass => judge::glass_mask(above(world, e), body, fixture, skinned)?,
                    () => judge::mask(above(world, e), body, fixture, foliage),
                },
                form,
                place: place.affine(),
                middle,
                pane,
                shine: tag.filter(|_| fixture && nif.is_some()).map_or(0, |t| t.value),
            })
        });
        self.set(e, nif, shape);
    }
}

/// `ExtractSchedule`: the shapes that came, went or changed, and the origin ([`SceneOrigin`]).
pub(super) fn gather(
    (mut shapes, mut origin): (ResMut<Shapes>, ResMut<SceneOrigin>),
    world: MainWorld,
    mut gone: Gone,
    (mut materials, mut meshes): (Events<NifMaterial>, Events<Mesh>),
    camera: Extract<Query<(RenderEntity, &GlobalTransform), crate::fly::WorldCamera>>,
    mut settled: Local<bool>,
) {
    let began = std::time::Instant::now();
    let shapes = &mut *shapes;
    shapes.frame = shapes.frame.wrapping_add(1);
    shapes.loading = world.loading.as_ref().is_some_and(|l| l.starting() || l.travelling());
    let camera = camera.iter().next();
    shapes.camera = camera.map(|c| c.0);
    if let Some((_, at)) = camera {
        shapes.eye = at.translation();
        let now = SceneOrigin(judge::origin(settled.then_some(origin.0), shapes.eye));
        *settled = true;
        if *origin != now {
            *origin = now;
            // Skinned vertices are kept in scene space, which moved: every actor again, a still one too.
            for state in shapes.skinned.values_mut() {
                state.frame = None;
            }
        }
    }

    for event in meshes.read() {
        match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } | AssetEvent::Unused { id } => {
                shapes.meshes.insert(*id);
            }
            _ => {}
        }
    }

    let slots = world.slots.as_ref().map(|s| **s).unwrap_or_default();
    for e in gone.mesh.read() {
        // Still a mesh: taken off and given again within the frame.
        if !world.drawn.contains(e) {
            shapes.forget(e);
        }
    }
    let mut look: Vec<Entity> = Vec::new();
    // What is a mesh's no longer is known no longer: `judge` forgets it, or never knew it.
    look.extend(gone.layers.read().chain(gone.hidden.read()).chain(gone.range.read()).chain(gone.nif.read()).chain(gone.blend.read()).filter(|e| shapes.known.contains_key(e)));

    shapes.grass.clear();
    if let Some(grasses) = world.grasses.as_ref() {
        shapes.grass.extend(grasses.iter().map(|(id, m)| {
            let x = &m.extension;
            (id.untyped(), GrassKind { params: x.params, model: x.proto.id(), plants: x.instances.id(), burn: x.burn.id() })
        }));
    }

    let mut turned: HashSet<AssetId<NifMaterial>> = HashSet::default();
    for event in materials.read() {
        match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                let now = world.materials.as_ref().and_then(|m| m.get(*id)).map(judge::verdict);
                if shapes.verdicts.get(id) != now.as_ref() {
                    turned.insert(*id);
                }
                match now {
                    Some(v) => shapes.verdicts.insert(*id, v),
                    None => shapes.verdicts.remove(id),
                };
            }
            AssetEvent::Unused { id } | AssetEvent::Removed { id } => {
                shapes.verdicts.remove(id);
            }
            AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }
    if !turned.is_empty() {
        look.extend(shapes.known.iter().filter(|(_, k)| k.nif.is_some_and(|id| turned.contains(&id))).map(|(e, _)| *e));
    }

    if shapes.slots_of_places != Some(slots) {
        // The player went through a door: every shape of both places is judged again.
        shapes.slots_of_places = Some(slots);
        look.extend(shapes.order.iter().copied());
    } else {
        look.extend(shapes.sweep());
    }
    for e in look {
        shapes.judge(&world, slots, e);
    }
    for e in &world.touched {
        shapes.judge(&world, slots, e);
    }
    shapes.ms = began.elapsed().as_secs_f64() * 1e3;
}

/// `ExtractSchedule`, after [`gather`]: shapes that moved, and the joints of the actors skinned now.
pub(super) fn moves(
    mut shapes: ResMut<Shapes>,
    origin: Res<SceneOrigin>,
    meshes: Res<RenderAssets<RenderMesh>>,
    moved: Extract<Query<(Entity, &GlobalTransform), Moved>>,
    skins: Extract<Query<&SkinnedMesh>>,
    transforms: Extract<Query<&GlobalTransform>>,
    poses: Extract<Option<Res<Assets<SkinnedMeshInverseBindposes>>>>,
) {
    let began = std::time::Instant::now();
    let shapes = &mut *shapes;
    for (e, place) in &moved {
        let Some(slot) = shapes.known.get(&e).and_then(|k| k.slot) else { continue };
        let Some(shape) = &mut shapes.slots[slot as usize] else { continue };
        // Every skinned vertex is placed by the joints.
        if shape.form != Form::Skinned && shape.place != place.affine() && place.affine().is_finite() {
            shape.place = place.affine();
            shapes.moved.push(slot);
        }
    }

    shapes.skins.clear();
    shapes.joints.clear();
    let Some(poses) = poses.as_ref() else { return };
    let candidates: Vec<u32> = shapes.skinned.keys().copied().collect();
    let waiting = candidates.iter().enumerate().filter_map(|(at, slot)| {
        let shape = shapes.slots[*slot as usize].as_ref()?;
        let first = transforms.get(*skins.get(shape.entity).ok()?.joints.first()?).ok()?;
        Some(Waiting {
            at,
            age: shapes.skinned.get(slot)?.frame.map(|f| shapes.frame.wrapping_sub(f)),
            distance: first.translation().distance(shapes.eye),
            vertices: meshes.get(shape.mesh)?.vertex_count,
        })
    });
    let order = judge::due_order(waiting.collect(), if shapes.loading { u32::MAX } else { SKIN_VERTICES }, judge::skin_every);
    let from_world = Affine3A::from_translation(-origin.0);
    for at in order {
        let slot = candidates[at];
        let Some(shape) = &shapes.slots[slot as usize] else { continue };
        let Some((skin, binds)) = skins.get(shape.entity).ok().and_then(|s| Some((s, poses.get(&s.inverse_bindposes)?))) else { continue };
        let first = shapes.joints.len();
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for (joint, bind) in skin.joints.iter().zip(binds.iter()) {
            // A joint gone: its vertices at the origin of the rig's bind pose, as Bevy leaves them.
            let world = transforms.get(*joint).map_or(Affine3A::IDENTITY, GlobalTransform::affine);
            let m = Mat4::from(world) * *bind;
            for v in m.to_cols_array() {
                hash = (hash ^ u64::from(v.to_bits())).wrapping_mul(0x0100_0000_01b3);
            }
            let m = Mat4::from(from_world * world) * *bind;
            shapes.joints.extend([m.row(0), m.row(1), m.row(2)].map(|r| r.to_array()));
        }
        let state = shapes.skinned.entry(slot).or_default();
        let still = state.frame.is_some() && state.joints == hash;
        *state = Skinned { frame: Some(shapes.frame), joints: hash };
        if still {
            // A corpse, a sitter between two breaths: its structure stands as it is.
            shapes.joints.truncate(first);
            continue;
        }
        shapes.skins.push(Skin { slot, first_joint: first as u32 / 3, joints: (shapes.joints.len() - first) as u32 / 3 });
    }
    shapes.ms += began.elapsed().as_secs_f64() * 1e3;
}

impl Shapes {
    /// A skinned shape could not be skinned after all (its mesh is not on the device yet): again next frame.
    pub(super) fn skin_again(&mut self, slot: u32) {
        if let Some(s) = self.skinned.get_mut(&slot) {
            s.frame = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: Result<Shape, &str> = Err("out");

    fn shape(entity: Entity, form: Form) -> Shape {
        Shape { entity, mesh: AssetId::default(), material: AssetId::<NifMaterial>::default().untyped(), mask: 1, form, place: Affine3A::IDENTITY, middle: Vec3::ZERO, pane: false, shine: 0 }
    }

    #[test]
    fn a_shape_keeps_its_slot_until_it_goes_and_the_slot_is_used_again() {
        let mut w = bevy::ecs::world::World::new();
        let [a, b, c] = std::array::from_fn(|_| w.spawn_empty().id());
        let mut s = Shapes::default();
        s.set(a, None, Ok(shape(a, Form::Rigid)));
        s.set(b, None, Ok(shape(b, Form::Skinned)));
        s.set(c, None, OUT);
        assert_eq!((s.fate(a), s.fate(c)), (Some(Ok(0)), Some(Err("out"))));
        assert_eq!((s.slots.len(), s.changed.len(), s.skinned.len(), s.order.len()), (2, 2, 1, 3));
        s.changed.clear();
        s.set(a, None, Ok(shape(a, Form::Rigid)));
        assert!(s.changed.is_empty() && s.moved.is_empty());
        s.set(a, None, Ok(Shape { place: Affine3A::from_translation(Vec3::X), ..shape(a, Form::Rigid) }));
        assert_eq!((s.moved.as_slice(), s.changed.len()), ([0].as_slice(), 0));
        s.forget(a);
        assert!(s.slots[0].is_none() && s.changed.contains(&0));
        s.set(c, None, Ok(shape(c, Form::Rigid)));
        assert_eq!(s.slots[0].map(|x| x.entity), Some(c));
        s.set(b, None, OUT);
        assert!(s.skinned.is_empty() && s.slots[1].is_none());
        // The order names each known entity once, where it says it is.
        assert_eq!(s.order.len(), 2);
        for (i, e) in s.order.iter().enumerate() {
            assert_eq!(s.known[e].at as usize, i);
        }
    }

    #[test]
    fn the_sweep_comes_round_to_every_known_entity() {
        let mut w = bevy::ecs::world::World::new();
        let mut s = Shapes::default();
        for _ in 0..600 {
            s.set(w.spawn_empty().id(), None, OUT);
        }
        let seen: HashSet<Entity> = (0..3).flat_map(|_| s.sweep()).collect();
        assert_eq!(seen.len(), 600);
        assert_eq!(s.sweep().len(), SWEEP);
    }
}
