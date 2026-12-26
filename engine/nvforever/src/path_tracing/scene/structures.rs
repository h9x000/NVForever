//! The acceleration structures and tables of the scene on the device [design]: one bottom level
//! structure a mesh (and one a skinned shape), one top level structure over the shapes, the two
//! tables a ray's hit is read through, and the bind groups.
//!
//! [`Scene::prepare`] decides, writes buffers and makes what is missing, once a frame before the
//! passes; [`Scene::record`] puts the frame's work into an encoder ahead of the first ray.
//!
//! - A mesh's structure is keyed by the mesh and whether its triangles are opaque: a ray asks the
//!   shader about every other triangle. It is built from the mesh allocator's own slabs, nearest
//!   first within [`BUDGET`], and stays valid when a slab grows: the structure holds the triangles
//!   itself, the slab is only read again for what a hit needs, at the same ranges.
//! - Dropping a structure is enough to retire it: wgpu keeps what a submission used until the device
//!   is done with it [documented: wgpu, resource lifetimes].
//! - The top level structure is built again only in a frame where something in it changed.

use super::gather::{Form, Shape, Shapes};
use super::judge::{self, Waiting};
use super::tables::{Ranges, Rows, Slabs, Source, Table};
use super::{CloudTable, LightTable, MaterialTable, SceneBindings};
use bevy::math::{Affine3A, Vec3A};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::asset::UntypedAssetId;
use bevy::prelude::*;
use bevy::render::mesh::allocator::MeshAllocator;
use bevy::render::mesh::RenderMesh;
use bevy::render::render_asset::RenderAssets;
use bevy::render::storage::GpuShaderBuffer;
use bevy::render::texture::GpuImage;
use nvf_pathtrace::aim::{Emitter, Emitters, Listed};
use nvf_pathtrace::layout::{Instance, FLAG_ALPHA_TEST, FLAG_GLASS, FLAG_GLOWS, FLAG_HAS_LAMP, FLAG_PANE, FLAG_THIN, GEOMETRY_WORDS, INSTANCE_WORDS, MASK_ARMS, MASK_GLASS};
use nvf_pathtrace::scene::{Deformer, Grower, Job, JobKind, Patch, DEFORMED_STRIDE, DEFORMED_WORDS, JOB_STRIDE, WHOLE_WORDS};
use nvf_pathtrace::{SceneLayouts, MOST_SLABS, MOST_TEXTURES, SAMPLERS};
use std::ops::Range;
use wgpu::{AccelerationStructureFlags, AccelerationStructureGeometryFlags, AccelerationStructureUpdateMode, BlasTriangleGeometrySizeDescriptor};

/// Vertices whose structures are built in a frame of play.
const BUDGET: u32 = 400_000;
/// The same under a loading screen, where a long frame is not seen.
const BUDGET_LOADING: u32 = 2_500_000;
/// Vertices built by one call: its builds share one scratch buffer of all their sizes together.
const BATCH: u32 = 500_000;
/// Frames a structure no shape uses is kept, for one that comes back.
const IDLE: u32 = 240;
/// Vertices of grass grown in a frame of play.
const GRASS_VERTICES: u32 = 250_000;
/// Vertices of all the grass in the scene: the patches farthest from the eye are left out past it.
const GRASS_MOST: u32 = 1_000_000;
/// Bytes of a record of grass.rs (`RECORD_BYTES`), one a vertex of the model.
const GRASS_RECORD: u64 = 48;
/// Rows of the moved vertices' slab a whole vertex takes.
const WHOLE_ROWS: u32 = WHOLE_WORDS / DEFORMED_WORDS;
/// The moved vertices' slab: element 0 of the vertex slabs.
const DEFORMED: u32 = 0;
/// The least vertices that slab holds.
const DEFORMED_LEAST: u32 = 1 << 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    mesh: AssetId<Mesh>,
    opaque: bool,
    cards: Cards,
}

/// Cards the picture turns to the eye, which the scene stands in planes of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Cards {
    No,
    Leaves,
    /// A shrub's leaves, few of which a ray meets.
    Twigs,
    Boards,
}

/// What a structure is built for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Built {
    Mesh(Key),
    Skin(u32),
    Grass(u32),
}

/// What the scene keeps of a mesh's vertices itself, in the moved vertices' slab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Moves {
    Nothing,
    /// Position and normal; the rest stays with the mesh.
    Place,
    /// Whole vertices: a row is not enough to align them, so a range has one row to spare.
    Whole,
}

impl Moves {
    fn rows(self, vertices: u32) -> u32 {
        match self {
            Moves::Nothing => 0,
            Moves::Place => vertices,
            Moves::Whole => vertices * WHOLE_ROWS + 1,
        }
    }
}

/// The first whole vertex in `rows`, in whole vertices.
fn first_whole(rows: &Range<u32>) -> u32 {
    rows.start.div_ceil(WHOLE_ROWS)
}

/// A structure and all that belongs to it.
struct Made {
    source: Source,
    blas: wgpu::Blas,
    size: BlasTriangleGeometrySizeDescriptor,
    /// Its row of `pt_geometries`.
    geometry: u32,
    /// Its moved vertices, in rows of that slab, and what of them is there.
    moved: Option<Range<u32>>,
    moves: Moves,
    built: bool,
    /// The structure that stands in until this one is built.
    before: Option<wgpu::Blas>,
}

impl Made {
    fn standing(&self) -> Option<&wgpu::Blas> {
        if self.built { Some(&self.blas) } else { self.before.as_ref() }
    }
}

#[derive(Default)]
struct Bottom {
    made: Option<Made>,
    /// Slots that show it.
    users: Vec<u32>,
    /// No structure is made of such a mesh.
    barred: Option<&'static str>,
    idle: u32,
}

struct Skinned {
    mesh: AssetId<Mesh>,
    opaque: bool,
    made: Option<Made>,
    /// The scene's origin its vertices were placed against.
    origin: Vec3,
    /// Why it is in no ray's way while `made` is none, for the log.
    why: &'static str,
}

struct Grass {
    opaque: bool,
    made: Option<Made>,
    /// When it was last grown.
    frame: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stands {
    Nothing,
    Mesh(Key),
    Skin,
    Grass,
}

#[derive(Clone, Copy, Debug)]
struct Slot {
    stands: Stands,
    material: Option<UntypedAssetId>,
}

#[derive(Clone, Copy, Debug)]
struct Held {
    row: u32,
    flags: u32,
    users: u32,
}

/// What the frame's encoder is to do.
#[derive(Default)]
struct Work {
    grown: Option<(wgpu::Buffer, u64)>,
    jobs: Vec<(Job, u32)>,
    /// Patches to grow, each with its model's place in `models`.
    patches: Vec<(Patch, usize)>,
    models: Vec<Model>,
    builds: Vec<Built>,
    top: bool,
}

/// What a model's patches are grown from.
struct Model {
    material: UntypedAssetId,
    vertices: wgpu::Buffer,
    plants: wgpu::Buffer,
    burn: wgpu::TextureView,
}

/// For the log.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Counts {
    pub(super) shapes: usize,
    pub(super) structures: usize,
    pub(super) skinned: usize,
    pub(super) grass: usize,
    pub(super) grass_vertices: u32,
    pub(super) grown_vertices: u32,
    pub(super) waiting: usize,
    pub(super) barred: usize,
    pub(super) built: usize,
    pub(super) built_vertices: u32,
    pub(super) moved_vertices: u32,
    pub(super) top: bool,
    pub(super) ms: f64,
}

/// What the bind groups were made of.
#[derive(PartialEq)]
struct Bound {
    /// Which of the top level structures made so far.
    tlas: u32,
    buffers: [wgpu::Buffer; 6],
    sky: (wgpu::TextureView, wgpu::Sampler),
    cloud: (wgpu::Buffer, wgpu::TextureView, wgpu::Sampler),
}

#[derive(PartialEq, Default)]
struct BoundArrays {
    vertices: Vec<wgpu::Buffer>,
    indices: Vec<wgpu::Buffer>,
    textures: Vec<wgpu::TextureView>,
    samplers: Vec<wgpu::Sampler>,
}

/// What [`Scene::prepare`] reads.
pub(super) struct Given<'a> {
    pub(super) device: &'a wgpu::Device,
    pub(super) queue: &'a wgpu::Queue,
    pub(super) origin: Vec3,
    pub(super) meshes: &'a RenderAssets<RenderMesh>,
    pub(super) allocator: &'a MeshAllocator,
    pub(super) materials: &'a MaterialTable,
    pub(super) lights: &'a LightTable,
    pub(super) clouds: &'a CloudTable,
    pub(super) buffers: &'a RenderAssets<GpuShaderBuffer>,
    pub(super) images: &'a RenderAssets<GpuImage>,
    /// The picture's own time (Bevy's `Globals::time`).
    pub(super) seconds: f32,
}

/// Render world: the scene on the device. Made where the device is admitted, and so absent wherever
/// path tracing does not act.
#[derive(Resource)]
pub(super) struct Scene {
    layouts: SceneLayouts,
    deformer: Deformer,
    grower: Grower,
    slots: Vec<Slot>,
    bottoms: HashMap<Key, Bottom>,
    skinned: HashMap<u32, Skinned>,
    grass: HashMap<u32, Grass>,
    materials: HashMap<UntypedAssetId, Held>,
    /// Keys whose mesh is not on the device yet, or changed there.
    todo: HashSet<Key>,
    /// Keys whose structure is to be built.
    due: HashSet<Key>,
    dirty: Vec<u32>,
    origin: Vec3,
    frame: u32,
    instances: Table,
    geometries: Table,
    /// The shapes in the top level structure whose glow no lamp stands for.
    emitters: Emitters,
    rows: Rows,
    vertex_slabs: Slabs,
    index_slabs: Slabs,
    ranges: Ranges,
    deformed: wgpu::Buffer,
    deformed_holds: u32,
    jobs: wgpu::Buffer,
    joints: wgpu::Buffer,
    patches: wgpu::Buffer,
    tlas: wgpu::Tlas,
    holds: u32,
    tlas_made: u32,
    /// The top level structure was built once.
    standing: bool,
    most_primitives: u32,
    work: Work,
    empty: wgpu::Buffer,
    blank: wgpu::TextureView,
    bound: Option<(Bound, BoundArrays)>,
    pub(super) counts: Counts,
}

fn buffer(device: &wgpu::Device, label: &str, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
}

fn deformed_buffer(device: &wgpu::Device, vertices: u32) -> wgpu::Buffer {
    use wgpu::BufferUsages as U;
    buffer(device, "pt_deformed", DEFORMED_STRIDE * u64::from(vertices), U::STORAGE | U::BLAS_INPUT | U::COPY_SRC | U::COPY_DST)
}

fn top(device: &wgpu::Device, most: u32) -> wgpu::Tlas {
    device.create_tlas(&wgpu::CreateTlasDescriptor {
        label: Some("pt_scene"),
        max_instances: most,
        flags: AccelerationStructureFlags::PREFER_FAST_TRACE,
        update_mode: AccelerationStructureUpdateMode::Build,
    })
}

/// A transform's three rows, as an instance takes them.
fn rows_of(place: &Affine3A) -> [f32; 12] {
    let m = Mat4::from(*place);
    let mut out = [0.0; 12];
    for (i, v) in out.iter_mut().enumerate() {
        *v = m.row(i / 4)[i % 4];
    }
    out
}

/// The nearest of `due` (their distance, their vertices) within `most` vertices; one always.
fn within_budget<T: Copy>(mut due: Vec<(f32, u32, T)>, most: u32) -> Vec<T> {
    due.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut spent = 0u32;
    let mut out = Vec::new();
    for (_, vertices, what) in due {
        if spent > 0 && spent.saturating_add(vertices) > most {
            break;
        }
        spent = spent.saturating_add(vertices);
        out.push(what);
    }
    out
}

impl Scene {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Scene, String> {
        let deformer = Deformer::new(device)?;
        let grower = Grower::new(device)?;
        nvf_pathtrace::scoped(device, "the scene", || {
            use wgpu::BufferUsages as U;
            let blank = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pt_blank"),
                size: wgpu::Extent3d::default(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(blank.as_image_copy(), &[255; 4], wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: None }, wgpu::Extent3d::default());
            const FIRST: u32 = 1024;
            Scene {
                layouts: SceneLayouts::new(device),
                deformer,
                grower,
                slots: Vec::new(),
                bottoms: HashMap::default(),
                skinned: HashMap::default(),
                grass: HashMap::default(),
                materials: HashMap::default(),
                todo: HashSet::default(),
                due: HashSet::default(),
                dirty: Vec::new(),
                origin: Vec3::ZERO,
                frame: 0,
                instances: Table::new(device, "pt_instances", INSTANCE_WORDS, FIRST as usize),
                geometries: Table::new(device, "pt_geometries", GEOMETRY_WORDS, FIRST as usize),
                emitters: Emitters::new(device),
                rows: Rows::default(),
                vertex_slabs: Slabs::default(),
                index_slabs: Slabs::default(),
                ranges: Ranges::default(),
                deformed: deformed_buffer(device, DEFORMED_LEAST),
                deformed_holds: DEFORMED_LEAST,
                jobs: buffer(device, "pt_skin_jobs", 64 * JOB_STRIDE, U::UNIFORM | U::COPY_DST),
                joints: buffer(device, "pt_skin_joints", 48 * 1024, U::STORAGE | U::COPY_DST),
                patches: buffer(device, "pt_grass_patches", 64 * JOB_STRIDE, U::UNIFORM | U::COPY_DST),
                tlas: top(device, FIRST),
                holds: FIRST,
                tlas_made: 0,
                standing: false,
                most_primitives: device.limits().max_blas_primitive_count,
                work: Work::default(),
                empty: buffer(device, "pt_no_slab", 16, U::STORAGE),
                blank: blank.create_view(&wgpu::TextureViewDescriptor::default()),
                bound: None,
                counts: Counts::default(),
            }
        })
    }

    /// Everything of the frame but its encoder. The answer: bind groups to give out, where they changed.
    pub(super) fn prepare(&mut self, shapes: &mut Shapes, given: &Given<'_>) -> Option<SceneBindings> {
        let began = std::time::Instant::now();
        if self.work.any() {
            // No view was drawn since: what was decided is done all the same, ahead of this frame's
            // writes to the same buffers.
            let mut encoder = given.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("pt_scene_late") });
            self.record(given.device, &mut encoder);
            given.queue.submit([encoder.finish()]);
        }
        self.frame = self.frame.wrapping_add(1);
        self.counts = Counts::default();
        self.vertex_slabs.follow(given.allocator);
        self.index_slabs.follow(given.allocator);

        let changed: Vec<u32> = shapes.changed.drain().collect();
        self.slots.resize(shapes.slots.len(), Slot { stands: Stands::Nothing, material: None });
        for &slot in &changed {
            self.leave(slot);
        }
        for &slot in &changed {
            if let Some(shape) = &shapes.slots[slot as usize] {
                self.enter(slot, shape, given.materials);
            }
        }
        self.follow_materials(shapes, given.materials);
        let touched: Vec<AssetId<Mesh>> = shapes.meshes.drain().collect();
        for mesh in &touched {
            self.touch(*mesh);
        }
        if !touched.is_empty() {
            // Skinned again however still the actor stands.
            for (slot, _) in self.skinned.iter().filter(|(_, s)| touched.contains(&s.mesh)) {
                shapes.skin_again(*slot);
            }
        }
        self.source(given);
        self.skin(shapes, given);
        self.grass(shapes, given);
        self.choose(shapes);
        self.grow(given.device);

        if self.origin != given.origin {
            self.origin = given.origin;
            self.dirty.extend(0..self.slots.len() as u32);
        }
        self.dirty.append(&mut shapes.moved);
        self.place(shapes, given.device);
        self.instances.flush(given.device, given.queue);
        self.geometries.flush(given.device, given.queue);
        self.retire();

        self.counts.shapes = self.slots.iter().filter(|s| s.stands != Stands::Nothing).count();
        self.counts.structures = self.bottoms.values().filter(|b| b.made.as_ref().is_some_and(|m| m.built)).count();
        self.counts.skinned = self.skinned.len();
        self.counts.grass = self.grass.values().filter(|g| g.made.as_ref().is_some_and(|m| m.built)).count();
        self.counts.grass_vertices = self.grass.values().filter_map(|g| g.made.as_ref()).map(|m| m.source.vertices).sum();
        self.counts.waiting = self.due.len() + self.todo.len();
        self.counts.barred = self.bottoms.values().filter(|b| b.barred.is_some()).count();
        self.counts.top = self.work.top;
        let out = self.bind(given);
        self.counts.ms = began.elapsed().as_secs_f64() * 1e3;
        out
    }

    /// Why the shape in `slot` is met by no ray though it is in the scene, for the log.
    pub(super) fn missing(&self, slot: u32) -> Option<&'static str> {
        let made = match self.slots.get(slot as usize)?.stands {
            Stands::Nothing => None,
            Stands::Mesh(key) => {
                let b = self.bottoms.get(&key)?;
                if b.barred.is_some() {
                    return b.barred;
                }
                b.made.as_ref()
            }
            Stands::Skin => {
                let s = self.skinned.get(&slot)?;
                if s.made.is_none() {
                    return Some(s.why);
                }
                s.made.as_ref()
            }
            Stands::Grass => self.grass.get(&slot)?.made.as_ref(),
        };
        made.and_then(Made::standing).is_none().then_some("not built yet, or past the grass there is room for")
    }

    /// Triangles in the structures, bytes of the vertices the scene keeps itself and of the tables, for
    /// the log.
    pub(super) fn sizes(&self) -> [u64; 3] {
        let made = self.bottoms.values().filter_map(|b| b.made.as_ref()).chain(self.skinned.values().filter_map(|s| s.made.as_ref())).chain(self.grass.values().filter_map(|g| g.made.as_ref()));
        let triangles: u64 = made.map(|m| u64::from(m.source.indices / 3)).sum();
        [triangles, self.deformed.size(), self.instances.buffer.size() + self.geometries.buffer.size()]
    }

    fn drop_made(&mut self, made: Made) {
        self.rows.give(made.geometry);
        if let Some(r) = made.moved {
            self.ranges.give(r);
        }
    }

    fn leave(&mut self, slot: u32) {
        let was = std::mem::replace(&mut self.slots[slot as usize], Slot { stands: Stands::Nothing, material: None });
        match was.stands {
            Stands::Nothing => {}
            Stands::Mesh(key) => {
                if let Some(b) = self.bottoms.get_mut(&key) {
                    if let Some(i) = b.users.iter().position(|u| *u == slot) {
                        b.users.swap_remove(i);
                    }
                    b.idle = self.frame;
                }
            }
            Stands::Skin => {
                if let Some(made) = self.skinned.remove(&slot).and_then(|s| s.made) {
                    self.drop_made(made);
                }
            }
            Stands::Grass => {
                if let Some(made) = self.grass.remove(&slot).and_then(|g| g.made) {
                    self.drop_made(made);
                }
            }
        }
        if let Some(id) = was.material {
            if let Some(held) = self.materials.get_mut(&id) {
                held.users -= 1;
                if held.users == 0 {
                    self.materials.remove(&id);
                }
            }
        }
        self.dirty.push(slot);
    }

    fn enter(&mut self, slot: u32, shape: &Shape, table: &MaterialTable) {
        let held = self.materials.entry(shape.material).or_insert_with(|| {
            let (row, flags) = table.row_of(shape.material).unwrap_or_default();
            Held { row, flags, users: 0 }
        });
        held.users += 1;
        let opaque = held.flags & FLAG_ALPHA_TEST == 0;
        let stands = if shape.form == Form::Skinned {
            self.skinned.insert(slot, Skinned { mesh: shape.mesh, opaque, made: None, origin: Vec3::ZERO, why: "not skinned yet" });
            Stands::Skin
        } else if matches!(shape.form, Form::Grass { .. }) {
            self.grass.insert(slot, Grass { opaque, made: None, frame: None });
            Stands::Grass
        } else {
            let key = Key { mesh: shape.mesh, opaque, cards: match shape.form {
                Form::Leaves if held.flags & FLAG_THIN != 0 => Cards::Twigs,
                Form::Leaves => Cards::Leaves,
                Form::Boards => Cards::Boards,
                _ => Cards::No,
            } };
            let b = self.bottoms.entry(key).or_default();
            if b.made.is_none() && b.barred.is_none() {
                self.todo.insert(key);
            }
            b.users.push(slot);
            Stands::Mesh(key)
        };
        self.slots[slot as usize] = Slot { stands, material: Some(shape.material) };
        self.dirty.push(slot);
    }

    /// Materials whose row or flags the table changed: their shapes' rows, and another structure where a
    /// cut-out became opaque or the other way round. A material the table does not know yet stands as row
    /// 0 without flags: there, and grey, rather than a hole that lets light in.
    fn follow_materials(&mut self, shapes: &Shapes, table: &MaterialTable) {
        let mut turned: HashSet<UntypedAssetId> = HashSet::default();
        let mut again: HashSet<UntypedAssetId> = HashSet::default();
        for (id, held) in &mut self.materials {
            let (row, flags) = table.row_of(*id).unwrap_or_default();
            if (row, flags) == (held.row, held.flags) {
                continue;
            }
            if (flags ^ held.flags) & (FLAG_ALPHA_TEST | FLAG_THIN) != 0 {
                again.insert(*id);
            }
            turned.insert(*id);
            (held.row, held.flags) = (row, flags);
        }
        if turned.is_empty() {
            return;
        }
        for slot in 0..self.slots.len() as u32 {
            let Some(id) = self.slots[slot as usize].material.filter(|id| turned.contains(id)) else { continue };
            self.dirty.push(slot);
            if let (true, Some(shape)) = (again.contains(&id), &shapes.slots[slot as usize]) {
                // Entered first, so that the material keeps a user throughout.
                let old = self.slots[slot as usize];
                let kept = self.materials.get_mut(&id).map(|h| h.users += 1);
                self.leave(slot);
                self.enter(slot, shape, table);
                if let (Some(()), Some(h)) = (kept, self.materials.get_mut(&id)) {
                    h.users -= 1;
                }
                debug_assert_eq!(old.material, self.slots[slot as usize].material);
            }
        }
    }

    /// `mesh` came, changed or went on the device.
    fn touch(&mut self, mesh: AssetId<Mesh>) {
        for (opaque, cards) in [true, false].into_iter().flat_map(|o| [Cards::No, Cards::Leaves, Cards::Twigs, Cards::Boards].map(|c| (o, c))) {
            let key = Key { mesh, opaque, cards };
            let Some(b) = self.bottoms.get_mut(&key) else { continue };
            b.barred = None;
            if b.users.is_empty() {
                self.todo.remove(&key);
                self.due.remove(&key);
                if let Some(made) = self.bottoms.remove(&key).and_then(|b| b.made) {
                    self.drop_made(made);
                }
            } else {
                self.todo.insert(key);
            }
        }
    }

    /// The numbers of `source`'s vertex slab, as the rows count them, and of its index slab.
    fn slabs(&mut self, given: &Given<'_>, source: &Source, moves: Moves) -> Option<(u32, u32)> {
        let vertex_slab = match moves {
            Moves::Whole => DEFORMED,
            _ => given.allocator.buffer_for_slab(source.vertex_slab).and_then(|b| self.vertex_slabs.number(source.vertex_slab, b, MOST_SLABS as usize - 1))? + 1,
        };
        let index_slab = given.allocator.buffer_for_slab(source.index_slab).and_then(|b| self.index_slabs.number(source.index_slab, b, MOST_SLABS as usize))?;
        Some((vertex_slab, index_slab))
    }

    /// A structure for `source` in place of `old`: the same one where it still fits. None where there is no
    /// room for it; `old` is given back then too.
    fn make(&mut self, given: &Given<'_>, source: Source, opaque: bool, moves: Moves, often: bool, old: Option<Made>) -> Option<Made> {
        let slabs = if source.indices / 3 > self.most_primitives { None } else { self.slabs(given, &source, moves) };
        let Some((vertex_slab, index_slab)) = slabs else {
            if let Some(old) = old {
                self.drop_made(old);
            }
            return None;
        };
        let flags = if opaque { AccelerationStructureGeometryFlags::OPAQUE } else { AccelerationStructureGeometryFlags::NO_DUPLICATE_ANY_HIT_INVOCATION };
        let size = BlasTriangleGeometrySizeDescriptor {
            vertex_format: wgpu::VertexFormat::Float32x3,
            vertex_count: source.vertices,
            index_format: Some(wgpu::IndexFormat::Uint32),
            index_count: Some(source.indices),
            flags,
        };
        let rows = moves.rows(source.vertices);
        let (geometry, moved, kept, before) = match old {
            Some(old) => {
                let fits = old.moved.as_ref().is_some_and(|r| r.end - r.start == rows);
                let moved = if fits {
                    old.moved
                } else {
                    old.moved.into_iter().for_each(|r| self.ranges.give(r));
                    (rows > 0).then(|| self.ranges.take(rows))
                };
                let same = old.size == size;
                let standing = if old.built { Some(old.blas.clone()) } else { old.before };
                (old.geometry, moved, same.then_some(old.blas), standing)
            }
            None => (self.rows.take(), (rows > 0).then(|| self.ranges.take(rows)), None, None),
        };
        let blas = kept.unwrap_or_else(|| {
            given.device.create_blas(
                &wgpu::CreateBlasDescriptor {
                    label: Some("pt_mesh"),
                    flags: if often { AccelerationStructureFlags::PREFER_FAST_BUILD } else { AccelerationStructureFlags::PREFER_FAST_TRACE },
                    update_mode: AccelerationStructureUpdateMode::Build,
                },
                wgpu::BlasGeometrySizeDescriptors::Triangles { descriptors: vec![size.clone()] },
            )
        });
        let row = match (&moved, moves) {
            (Some(r), Moves::Whole) => source.whole_row(DEFORMED, index_slab, first_whole(r)),
            (at, _) => source.row(vertex_slab, index_slab, at.as_ref().map(|r| (DEFORMED, r.start * DEFORMED_WORDS))),
        };
        self.geometries.set(geometry, &row.words());
        Some(Made { source, blas, size, geometry, moved, moves, built: false, before })
    }

    /// Meshes that are on the device now, or changed there: their rows, and their structures queued.
    fn source(&mut self, given: &Given<'_>) {
        for key in std::mem::take(&mut self.todo) {
            let Some(b) = self.bottoms.get_mut(&key) else { continue };
            match Source::of(&key.mesh, given.meshes.get(key.mesh), given.allocator) {
                Ok(None) => {
                    self.todo.insert(key);
                }
                Ok(Some(source)) => {
                    let old = b.made.take();
                    let cards = key.cards != Cards::No && source.offsets.uv1 != nvf_pathtrace::layout::NONE;
                    if cards {
                        // Whole vertices name no slab of the mesh's; the kernel that writes them reads it.
                        given.allocator.buffer_for_slab(source.vertex_slab).and_then(|b| self.vertex_slabs.number(source.vertex_slab, b, MOST_SLABS as usize - 1));
                    }
                    let made = self.make(given, source, key.opaque, if cards { Moves::Whole } else { Moves::Nothing }, false, old);
                    if let Some(b) = self.bottoms.get_mut(&key) {
                        b.barred = made.is_none().then_some("no room for it (slabs, triangles)");
                        if made.is_some() {
                            self.due.insert(key);
                        }
                        b.made = made;
                        self.dirty.extend(&b.users);
                    }
                }
                Err(why) => {
                    debug!("path tracing: mesh {:?} is left out: {why}", key.mesh);
                    b.barred = Some(why);
                    // What it was before is in the scene no longer.
                    if let Some(old) = b.made.take() {
                        self.dirty.extend(&b.users);
                        self.due.remove(&key);
                        self.drop_made(old);
                    }
                }
            }
        }
    }

    /// The actors skinned this frame: their joints, their jobs, their structures.
    fn skin(&mut self, shapes: &mut Shapes, given: &Given<'_>) {
        let skins = std::mem::take(&mut shapes.skins);
        for skin in &skins {
            let Some(mut s) = self.skinned.remove(&skin.slot) else { continue };
            let source = match Source::of(&s.mesh, given.meshes.get(s.mesh), given.allocator) {
                Ok(Some(source)) => source,
                Ok(None) => {
                    s.why = "its mesh is not on the device yet";
                    self.skinned.insert(skin.slot, s);
                    shapes.skin_again(skin.slot);
                    continue;
                }
                Err(why) => {
                    s.why = why;
                    self.skinned.insert(skin.slot, s);
                    continue;
                }
            };
            let o = source.offsets;
            let none = nvf_pathtrace::layout::NONE;
            if o.joint == none || o.weight == none || skin.joints == 0 {
                s.why = "a skin without joints or weights";
                self.skinned.insert(skin.slot, s);
                continue;
            }
            // A mesh changed in place keeps its source: only its rows of vertices are other ones.
            if s.made.as_ref().is_none_or(|m| m.source != source) {
                let old = s.made.take();
                s.made = self.make(given, source, s.opaque, Moves::Place, true, old);
                s.why = "no room for its skinned vertices";
                self.dirty.push(skin.slot);
            }
            if let Some(range) = s.made.as_ref().and_then(|m| m.moved.clone()) {
                s.origin = given.origin;
                let kind = JobKind::Skin { joint_at: o.joint, weight_at: o.weight, first_joint: skin.first_joint };
                self.queue(&source, kind, range, Built::Skin(skin.slot));
                self.dirty.push(skin.slot);
            }
            self.skinned.insert(skin.slot, s);
        }
        shapes.skins = skins;
        if !shapes.joints.is_empty() {
            let bytes: Vec<u8> = shapes.joints.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
            if self.joints.size() < bytes.len() as u64 {
                self.joints = buffer(given.device, "pt_skin_joints", (bytes.len() as u64).next_power_of_two(), wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST);
            }
            given.queue.write_buffer(&self.joints, 0, &bytes);
        }
    }

    /// Move `source`'s vertices into `range`, and build `what` from them.
    fn queue(&mut self, source: &Source, kind: JobKind, range: Range<u32>, what: Built) {
        let Some(slab) = self.vertex_slabs.known(source.vertex_slab) else { return };
        let out_at = match kind {
            JobKind::Skin { .. } => range.start * DEFORMED_WORDS,
            JobKind::Cards { .. } => first_whole(&range) * WHOLE_WORDS,
        };
        let job = Job { first_vertex: source.first_vertex, vertices: source.vertices, stride: source.offsets.stride, normal_at: source.offsets.normal, kind, out_at };
        self.work.jobs.push((job, slab));
        self.work.builds.push(what);
        self.counts.moved_vertices += source.vertices;
    }

    /// The grass near the eye: which patches are in the scene, and which of them are grown again this
    /// frame, with the blades where the picture has them now.
    fn grass(&mut self, shapes: &Shapes, given: &Given<'_>) {
        if self.grass.is_empty() {
            return;
        }
        struct Near {
            slot: u32,
            distance: f32,
            source: Source,
            first: u32,
            plants: u32,
            of: u32,
        }
        let mut near: Vec<Near> = Vec::with_capacity(self.grass.len());
        for slot in self.grass.keys() {
            let Some(shape) = &shapes.slots[*slot as usize] else { continue };
            let Form::Grass { first, plants } = shape.form else { continue };
            let Some(model) = shapes.grass.get(&shape.material).and_then(|k| given.buffers.get(k.model)) else { continue };
            let of = (model.buffer.size() / GRASS_RECORD) as u32;
            let Some(source) = Source::grass(&shape.mesh, given.meshes.get(shape.mesh), given.allocator, plants, of) else { continue };
            near.push(Near { slot: *slot, distance: shape.middle.distance(shapes.eye), source, first, plants: source.vertices / of.max(1), of });
        }
        near.sort_by(|a, b| a.distance.total_cmp(&b.distance));
        let mut all = 0u32;
        let within = near.partition_point(|n| {
            all = all.saturating_add(n.source.vertices);
            all <= GRASS_MOST
        });
        for n in near.drain(within..) {
            if let Some(made) = self.grass.get_mut(&n.slot).and_then(|g| g.made.take()) {
                self.drop_made(made);
                self.dirty.push(n.slot);
            }
        }
        let waiting = near.iter().enumerate().filter_map(|(at, n)| {
            let g = self.grass.get(&n.slot)?;
            let fresh = g.made.as_ref().is_some_and(|m| m.source == n.source);
            let age = g.frame.filter(|_| fresh).map(|f| self.frame.wrapping_sub(f));
            Some(Waiting { at, age, distance: n.distance, vertices: n.source.vertices })
        });
        for at in judge::due_order(waiting.collect(), if shapes.loading { BUDGET_LOADING } else { GRASS_VERTICES }, judge::grass_every) {
            let n = &near[at];
            let Some(shape) = &shapes.slots[n.slot as usize] else { continue };
            let Some(kind) = shapes.grass.get(&shape.material) else { continue };
            let model = match self.work.models.iter().position(|m| m.material == shape.material) {
                Some(i) => i,
                None => {
                    let (Some(vertices), Some(plants), Some(burn)) = (given.buffers.get(kind.model), given.buffers.get(kind.plants), given.images.get(kind.burn)) else { continue };
                    if plants.buffer.size() < GRASS_RECORD * u64::from(n.first + n.plants) {
                        continue;
                    }
                    self.work.models.push(Model { material: shape.material, vertices: (*vertices.buffer).clone(), plants: (*plants.buffer).clone(), burn: (*burn.texture_view).clone() });
                    self.work.models.len() - 1
                }
            };
            let Some(mut g) = self.grass.remove(&n.slot) else { continue };
            if g.made.as_ref().is_none_or(|m| m.source != n.source) {
                let old = g.made.take();
                g.made = self.make(given, n.source, g.opaque, Moves::Whole, true, old);
                self.dirty.push(n.slot);
            }
            if let Some(range) = g.made.as_ref().and_then(|m| m.moved.as_ref()) {
                let (p, rows) = (&kind.params, rows_of(&shape.place));
                let patch = Patch {
                    world: std::array::from_fn(|i| std::array::from_fn(|j| rows[4 * i + j])),
                    wind: p.wind.to_array(),
                    motion: p.motion.to_array(),
                    eye: shapes.eye.to_array(),
                    seconds: given.seconds,
                    reach: p.shape.x,
                    canopy: nvf_assets::authored::physical_pbr(),
                    first_plant: n.first,
                    plants: n.plants,
                    vertices: n.of,
                    out_at: first_whole(range) * WHOLE_WORDS,
                };
                self.work.patches.push((patch, model));
                self.work.builds.push(Built::Grass(n.slot));
                self.work.top = true;
                self.counts.grown_vertices += n.source.vertices;
                g.frame = Some(self.frame);
            }
            self.grass.insert(n.slot, g);
        }
    }

    /// Which of the waiting meshes are built this frame.
    fn choose(&mut self, shapes: &Shapes) {
        if self.due.is_empty() {
            return;
        }
        let due = self.due.iter().filter_map(|key| {
            let b = self.bottoms.get(key)?;
            let near = b.users.iter().filter_map(|u| shapes.slots[*u as usize].as_ref()).map(|s| Vec3::from(s.place.translation).distance_squared(shapes.eye)).fold(f32::INFINITY, f32::min);
            Some((near, b.made.as_ref()?.source.vertices, *key))
        });
        for key in within_budget(due.collect(), if shapes.loading { BUDGET_LOADING } else { BUDGET }) {
            self.due.remove(&key);
            let Some(made) = self.bottoms.get(&key).and_then(|b| b.made.as_ref()) else { continue };
            if self.vertex_slabs.known(made.source.vertex_slab).is_none() || self.index_slabs.known(made.source.index_slab).is_none() {
                // Its slab went with the mesh, which is to come again.
                self.todo.insert(key);
                continue;
            }
            self.counts.built += 1;
            self.counts.built_vertices += made.source.vertices;
            match made.moved.clone() {
                Some(range) => {
                    let source = made.source;
                    let o = source.offsets;
                    let kind = JobKind::Cards { corner_at: o.uv1, uv_at: o.uv0, color_at: o.color, upright: key.cards == Cards::Boards, sparse: key.cards == Cards::Twigs };
                    self.queue(&source, kind, range, Built::Mesh(key));
                }
                None => self.work.builds.push(Built::Mesh(key)),
            }
        }
        self.due.retain(|key| self.bottoms.contains_key(key));
    }

    /// A larger slab for the moved vertices, the old one's copied over.
    fn grow(&mut self, device: &wgpu::Device) {
        let need = self.ranges.end();
        if need > self.deformed_holds {
            let holds = need.next_power_of_two();
            let old = std::mem::replace(&mut self.deformed, deformed_buffer(device, holds));
            self.work.grown = Some((old, DEFORMED_STRIDE * u64::from(self.deformed_holds)));
            self.deformed_holds = holds;
        }
    }

    /// The instances of the slots that changed, as they stand once this frame's work is done.
    fn place(&mut self, shapes: &Shapes, device: &wgpu::Device) {
        for i in 0..self.work.builds.len() {
            match self.work.builds[i] {
                Built::Mesh(key) => {
                    if let Some(b) = self.bottoms.get_mut(&key) {
                        if let Some(made) = &mut b.made {
                            made.built = true;
                            made.before = None;
                        }
                        self.dirty.extend(&b.users);
                    }
                }
                Built::Skin(slot) => {
                    if let Some(made) = self.skinned.get_mut(&slot).and_then(|s| s.made.as_mut()) {
                        made.built = true;
                        made.before = None;
                    }
                }
                Built::Grass(slot) => {
                    if let Some(made) = self.grass.get_mut(&slot).and_then(|g| g.made.as_mut()) {
                        made.built = true;
                        made.before = None;
                    }
                }
            }
        }
        if self.slots.len() as u32 > self.holds {
            self.holds = (self.slots.len() as u32).next_power_of_two();
            self.tlas = top(device, self.holds);
            self.tlas_made += 1;
            self.standing = false;
            self.dirty.extend(0..self.slots.len() as u32);
        }
        self.dirty.sort_unstable();
        self.dirty.dedup();
        for slot in std::mem::take(&mut self.dirty) {
            let held = self.slots[slot as usize];
            let shape = shapes.slots[slot as usize].as_ref();
            let placed = |shape: &Shape| {
                let mut place = shape.place;
                place.translation -= Vec3A::from(self.origin);
                place
            };
            let (made, place) = match (held.stands, shape) {
                (Stands::Mesh(key), Some(shape)) => (self.bottoms.get(&key).and_then(|b| b.made.as_ref()), placed(shape)),
                (Stands::Grass, Some(shape)) => (self.grass.get(&slot).and_then(|g| g.made.as_ref()), placed(shape)),
                // In the scene already, against the origin of the frame it was skinned in.
                (Stands::Skin, Some(_)) => match self.skinned.get(&slot) {
                    Some(s) => (s.made.as_ref(), Affine3A::from_translation(s.origin - self.origin)),
                    None => (None, Affine3A::IDENTITY),
                },
                _ => (None, Affine3A::IDENTITY),
            };
            // `glow-list=0` leaves them to the paths' own rays, to compare.
            let glows = |flags: u32| flags & (FLAG_GLOWS | FLAG_HAS_LAMP) == FLAG_GLOWS && crate::path_tracing::settings::tuned("glow-list", 1.0) > 0.0;
            let flags = held.material.and_then(|id| self.materials.get(&id)).map_or(0, |h| h.flags);
            // The body's copy of what the arms hold is the one that shines.
            let arms = shape.is_some_and(|s| s.mask == MASK_ARMS);
            let emitter = made.filter(|m| shape.is_some_and(|s| s.shine == 0) && !arms && glows(flags) && m.moved.is_none() && m.standing().is_some());
            self.emitters.set(slot, emitter.map(|m| Emitter { triangles: m.source.indices / 3, to_scene: rows_of(&place) }));
            // Glass whose row is not there yet would stop the light like a wall.
            let known = shape.filter(|s| s.mask != MASK_GLASS || flags & FLAG_GLASS != 0);
            let instance = made.and_then(|m| Some((m.geometry, m.standing()?))).zip(known).map(|((geometry, blas), shape)| {
                let material = held.material.and_then(|id| self.materials.get(&id)).map_or((0, 0), |h| (h.row, h.flags));
                self.instances.set(slot, &Instance { geometry, material: material.0, flags: material.1 | if shape.pane { FLAG_PANE } else { 0 }, shine: shape.shine }.words());
                wgpu::TlasInstance::new(blas, rows_of(&place), slot, shape.mask)
            });
            if let Some(at) = self.tlas.get_mut_single(slot as usize) {
                self.work.top |= at.is_some() || instance.is_some();
                *at = instance;
            }
        }
        self.work.top |= !self.standing;
    }

    /// Structures long without a shape.
    fn retire(&mut self) {
        if !self.frame.is_multiple_of(64) {
            return;
        }
        let old: Vec<Key> = self.bottoms.iter().filter(|(_, b)| b.users.is_empty() && self.frame.wrapping_sub(b.idle) > IDLE).map(|(k, _)| *k).collect();
        for key in old {
            self.todo.remove(&key);
            self.due.remove(&key);
            if let Some(made) = self.bottoms.remove(&key).and_then(|b| b.made) {
                self.drop_made(made);
            }
        }
    }

    fn bind(&mut self, given: &Given<'_>) -> Option<SceneBindings> {
        let (materials, lights) = (given.materials, given.lights);
        // Written ahead of this (`TablesReady`), whole from their first frame on.
        let (sky, sampler) = lights.sky()?;
        let (cloud, cloud_map, cloud_sampler) = given.clouds.bound()?;
        let bound = Bound {
            tlas: self.tlas_made,
            buffers: [lights.info()?, &self.instances.buffer, &self.geometries.buffer, materials.buffer()?, lights.lamps()?, materials.extra()?].map(Clone::clone),
            sky: ((*sky).clone(), (*sampler).clone()),
            cloud: ((*cloud).clone(), (*cloud_map).clone(), (*cloud_sampler).clone()),
        };
        let or_empty = |slabs: &Slabs| slabs.buffers().map(|b| b.unwrap_or(&self.empty).clone()).collect::<Vec<_>>();
        let mut arrays = BoundArrays {
            vertices: std::iter::once(self.deformed.clone()).chain(or_empty(&self.vertex_slabs)).collect(),
            indices: or_empty(&self.index_slabs),
            textures: materials.textures().iter().take(MOST_TEXTURES as usize).map(|t| t.as_ref().map_or_else(|| self.blank.clone(), |t| (**t).clone())).collect(),
            samplers: materials.samplers().iter().take(SAMPLERS as usize).map(|s| (**s).clone()).collect(),
        };
        if arrays.indices.is_empty() {
            arrays.indices.push(self.empty.clone());
        }
        if arrays.textures.is_empty() {
            arrays.textures.push(self.blank.clone());
        }
        if arrays.samplers.is_empty() || self.bound.as_ref().is_some_and(|b| b.0 == bound && b.1 == arrays) {
            return None;
        }
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let [info, instances, geometries, rows, lamps, extra] = &bound.buffers;
        let scene = given.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pt_scene"),
            layout: &self.layouts.scene,
            entries: &[
                entry(0, self.tlas.as_binding()),
                entry(1, info.as_entire_binding()),
                entry(2, instances.as_entire_binding()),
                entry(3, geometries.as_entire_binding()),
                entry(4, rows.as_entire_binding()),
                entry(5, lamps.as_entire_binding()),
                entry(6, extra.as_entire_binding()),
                entry(7, wgpu::BindingResource::TextureView(&bound.sky.0)),
                entry(8, wgpu::BindingResource::Sampler(&bound.sky.1)),
                entry(9, bound.cloud.0.as_entire_binding()),
                entry(10, wgpu::BindingResource::TextureView(&bound.cloud.1)),
                entry(11, wgpu::BindingResource::Sampler(&bound.cloud.2)),
            ],
        });
        let vertices: Vec<_> = arrays.vertices.iter().map(wgpu::Buffer::as_entire_buffer_binding).collect();
        let indices: Vec<_> = arrays.indices.iter().map(wgpu::Buffer::as_entire_buffer_binding).collect();
        let textures: Vec<_> = arrays.textures.iter().collect();
        let samplers: Vec<_> = arrays.samplers.iter().collect();
        let group = given.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pt_arrays"),
            layout: &self.layouts.arrays,
            entries: &[
                entry(0, wgpu::BindingResource::BufferArray(&vertices)),
                entry(1, wgpu::BindingResource::BufferArray(&indices)),
                entry(2, wgpu::BindingResource::TextureViewArray(&textures)),
                entry(3, wgpu::BindingResource::SamplerArray(&samplers)),
            ],
        });
        self.bound = Some((bound, arrays));
        Some(SceneBindings { scene_layout: self.layouts.scene.clone(), arrays_layout: self.layouts.arrays.clone(), scene, arrays: group })
    }

    /// The glowing shapes, for the tracer: as [`Scene::prepare`] placed them.
    pub(super) fn emitters(&mut self, given: &Given<'_>, eye: Vec3) -> &Listed {
        let listed = self.emitters.flush(given.device, given.queue, (eye - self.origin).to_array());
        debug!("path tracing: {} glowing shapes of {} triangles listed", listed.instances, listed.triangles);
        listed
    }

    /// The jobs' rows, before their encoder is submitted.
    pub(super) fn write_jobs(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let write = |held: &mut wgpu::Buffer, label: &str, rows: &mut dyn ExactSizeIterator<Item = Vec<u8>>| {
            let step = JOB_STRIDE as usize;
            let mut bytes = vec![0; step * rows.len()];
            for (to, row) in bytes.chunks_exact_mut(step).zip(rows) {
                to[..row.len()].copy_from_slice(&row);
            }
            if bytes.is_empty() {
                return;
            }
            if held.size() < bytes.len() as u64 {
                *held = buffer(device, label, (bytes.len() as u64).next_power_of_two(), wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST);
            }
            queue.write_buffer(held, 0, &bytes);
        };
        use nvf_pathtrace::layout::bytes;
        write(&mut self.jobs, "pt_skin_jobs", &mut self.work.jobs.iter().map(|(job, _)| bytes(&job.words())));
        write(&mut self.patches, "pt_grass_patches", &mut self.work.patches.iter().map(|(patch, _)| bytes(&patch.words())));
    }

    /// The frame's vertices moved and structures built, once: a second view of the frame finds nothing
    /// left. Whether there was anything.
    pub(super) fn record(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) -> bool {
        if !self.work.any() {
            return false;
        }
        let work = std::mem::take(&mut self.work);
        if let Some((old, bytes)) = &work.grown {
            encoder.copy_buffer_to_buffer(old, 0, &self.deformed, 0, *bytes);
        }
        if !work.jobs.is_empty() {
            let slabs: Vec<Option<&wgpu::Buffer>> = self.vertex_slabs.buffers().collect();
            let mut groups: HashMap<u32, wgpu::BindGroup> = HashMap::default();
            for (_, slab) in &work.jobs {
                if let Some(vertices) = slabs.get(*slab as usize).copied().flatten() {
                    groups.entry(*slab).or_insert_with(|| self.deformer.bind(device, &self.jobs, vertices, &self.joints, &self.deformed));
                }
            }
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("pt_skin"), timestamp_writes: None });
            for (row, (job, slab)) in work.jobs.iter().enumerate() {
                if let Some(group) = groups.get(slab) {
                    self.deformer.record(&mut pass, group, row as u32, job);
                }
            }
        }
        if !work.patches.is_empty() {
            let groups: Vec<wgpu::BindGroup> = work.models.iter().map(|m| self.grower.bind(device, &self.patches, &m.vertices, &m.plants, &self.deformed, &m.burn)).collect();
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("pt_grass"), timestamp_writes: None });
            for (row, (patch, model)) in work.patches.iter().enumerate() {
                self.grower.record(&mut pass, &groups[*model], row as u32, patch);
            }
        }
        let mut entries: Vec<wgpu::BlasBuildEntry<'_>> = Vec::new();
        let mut vertices = 0;
        for what in &work.builds {
            let made = match what {
                Built::Mesh(key) => self.bottoms.get(key).and_then(|b| b.made.as_ref()),
                Built::Skin(slot) => self.skinned.get(slot).and_then(|s| s.made.as_ref()),
                Built::Grass(slot) => self.grass.get(slot).and_then(|g| g.made.as_ref()),
            };
            let Some(made) = made else { continue };
            let s = &made.source;
            let Some(index_buffer) = self.index_slabs.buffer(s.index_slab) else { continue };
            let (vertex_buffer, first_vertex, vertex_stride) = match (&made.moved, made.moves) {
                (Some(r), Moves::Whole) => (&self.deformed, first_whole(r), 4 * u64::from(WHOLE_WORDS)),
                (Some(r), _) => (&self.deformed, r.start, DEFORMED_STRIDE),
                (None, _) => match self.vertex_slabs.buffer(s.vertex_slab) {
                    Some(own) => (own, s.first_vertex, 4 * u64::from(s.offsets.stride)),
                    None => continue,
                },
            };
            if vertices > 0 && vertices + s.vertices > BATCH {
                encoder.build_acceleration_structures(entries.iter(), std::iter::empty());
                entries.clear();
                vertices = 0;
            }
            vertices += s.vertices;
            entries.push(wgpu::BlasBuildEntry {
                blas: &made.blas,
                geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry {
                    size: &made.size,
                    vertex_buffer,
                    first_vertex,
                    vertex_stride,
                    index_buffer: Some(index_buffer),
                    first_index: Some(s.first_index),
                    transform_buffer: None,
                    transform_buffer_offset: None,
                }]),
            });
        }
        encoder.build_acceleration_structures(entries.iter(), work.top.then_some(&self.tlas));
        self.standing |= work.top;
        true
    }
}

impl Work {
    fn any(&self) -> bool {
        self.top || self.grown.is_some() || !self.jobs.is_empty() || !self.patches.is_empty() || !self.builds.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_nearest_meshes_are_built_first_within_the_budget() {
        let due = vec![(9.0, 100, 'c'), (1.0, 300, 'a'), (4.0, 50, 'b')];
        assert_eq!(within_budget(due.clone(), 350), ['a', 'b']);
        assert_eq!(within_budget(due.clone(), 1000), ['a', 'b', 'c']);
        // A mesh past the whole budget still comes, alone.
        assert_eq!(within_budget(due, 10), ['a']);
    }

    #[test]
    fn a_whole_vertex_starts_on_its_own_stride_inside_its_range() {
        for start in 0..5 {
            let rows = start..start + Moves::Whole.rows(3);
            let first = first_whole(&rows);
            assert!(first * WHOLE_ROWS >= rows.start && (first + 3) * WHOLE_ROWS <= rows.end, "{rows:?}");
        }
    }

    #[test]
    fn an_instances_rows_are_the_transforms() {
        let m = rows_of(&Affine3A::from_scale_rotation_translation(Vec3::splat(2.0), Quat::from_rotation_z(std::f32::consts::FRAC_PI_2), Vec3::new(5.0, 6.0, 7.0)));
        let want = [0.0, -2.0, 0.0, 5.0, 2.0, 0.0, 0.0, 6.0, 0.0, 0.0, 2.0, 7.0];
        assert!(m.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-5), "{m:?}");
    }
}
