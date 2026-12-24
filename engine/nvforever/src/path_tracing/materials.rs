//! The table of materials a hit is shaded from, and the array of the textures they name [design].
//!
//! Every material asset a mesh of the world can wear is translated ([`translate`]) into one row of
//! `PtMaterial` when its asset says it changed, never each frame: controllers (scrolling
//! coordinates, flicker, swapped textures) and the hour's emittance write into the asset, so its
//! change event brings the new row with it. A row keeps its number while its asset lives.
//!
//! What a ray passes has no row: added, multiplied, refracting and plainly blended surfaces.
//!
//! The textures are the renderer's own views (`RenderAssets<GpuImage>`), one slot an image and
//! stand-in. A slot shows its stand-in until the image is there, and follows it when the streaming
//! puts another view under the same image (nvf-assets view_swap.rs).

mod slots;
mod stands;
mod translate;

use bevy::asset::UntypedAssetId;
use bevy::ecs::system::SystemParam;
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{Buffer, BufferDescriptor, BufferUsages, Sampler, TextureView};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};
use nvf_pathtrace::layout::{self, FLAG_HAS_LAMP, MATERIAL_WORDS, NONE};
use nvf_pathtrace::surface::{EXTRA_EMISSIVE, EXTRA_GLOW, EXTRA_HEADER, EXTRA_LIFT};
use slots::Slots;
use std::collections::{HashMap, HashSet};
pub(super) use translate::glass;
use translate::{Draft, Place, Traced};

/// The tables of materials and of lights are written: whoever binds them runs after.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct TablesReady;

/// Rows, and words of `pt_extra`, the buffers start with; they double.
const FIRST_ROWS: usize = 4096;
const FIRST_EXTRA: usize = 16384;

/// How many times brighter a window, a neon tube or a lamp's glass is to a ray than in the picture
/// [design]: the picture holds them at about white, next to which the light they cast is that of a
/// sheet of paper.
pub(super) const GLOW: f32 = 16.0;

/// A row in use.
struct Held {
    row: layout::Material,
    slots: Vec<u32>,
    /// Its block in `pt_extra`: where, and how many words.
    extra: Option<(u32, usize)>,
}

/// Render world: `pt_materials`, `pt_extra` and `pt_textures` (contract.wgsl groups 1 and 2).
#[derive(Resource)]
pub(crate) struct MaterialTable {
    rows: Vec<Option<Held>>,
    of: HashMap<UntypedAssetId, u32>,
    free: Vec<u32>,
    /// `pt_extra`, and its blocks given back, by their length.
    extra: Vec<u32>,
    free_extra: HashMap<usize, Vec<u32>>,
    /// Rows, and words of `extra`, not yet in the buffers (a new buffer takes them all).
    dirty: Vec<u32>,
    dirty_extra: Vec<std::ops::Range<usize>>,
    slots: Slots,
    /// Materials whose emission a placed lamp stands for ([`stands`]).
    lamped: HashSet<UntypedAssetId>,
    lamped_seen: u32,
    row_buffer: Option<Buffer>,
    extra_buffer: Option<Buffer>,
    samplers: Vec<Sampler>,
    buffers_made: u64,
    /// CPU time of the last frame's systems here, for the aid's line.
    pub(crate) spent: std::time::Duration,
}

impl Default for MaterialTable {
    fn default() -> Self {
        let grey = Held { row: layout::Material::default(), slots: Vec::new(), extra: None };
        let mut extra = vec![0; EXTRA_HEADER];
        extra[EXTRA_EMISSIVE] = 1f32.to_bits();
        extra[EXTRA_GLOW] = super::settings::tuned("glow", GLOW).to_bits();
        MaterialTable {
            rows: vec![Some(grey)],
            of: HashMap::new(),
            free: Vec::new(),
            extra,
            free_extra: HashMap::new(),
            dirty: Vec::new(),
            dirty_extra: Vec::new(),
            slots: Slots::default(),
            lamped: HashSet::new(),
            lamped_seen: 0,
            row_buffer: None,
            extra_buffer: None,
            samplers: Vec::new(),
            buffers_made: 0,
            spent: std::time::Duration::ZERO,
        }
    }
}

impl MaterialTable {
    /// The row a material's hits are shaded from and its `PtMaterial::flags`; none for a material
    /// that rays pass, or that the table has not met.
    pub(crate) fn row_of(&self, material: UntypedAssetId) -> Option<(u32, u32)> {
        let row = *self.of.get(&material)?;
        Some((row, self.rows.get(row as usize)?.as_ref()?.row.flags))
    }

    /// `pt_materials`; there once [`TablesReady`] has run.
    pub(crate) fn buffer(&self) -> Option<&Buffer> {
        self.row_buffer.as_ref()
    }

    /// `pt_extra`.
    pub(crate) fn extra(&self) -> Option<&Buffer> {
        self.extra_buffer.as_ref()
    }

    /// `pt_textures`, every slot with a view (its stand-in's where it has none of its own) once
    /// [`TablesReady`] has run.
    pub(crate) fn textures(&self) -> &[Option<TextureView>] {
        self.slots.views()
    }

    /// `pt_samplers`, as nvf_pathtrace::SAMPLERS orders them.
    pub(crate) fn samplers(&self) -> &[Sampler] {
        &self.samplers
    }

    /// Goes up when [`Self::buffer`] or [`Self::extra`] is another buffer: group 1 is made again.
    pub(crate) fn buffers_generation(&self) -> u64 {
        self.buffers_made
    }

    /// Goes up when a view in [`Self::textures`] changes: group 2 is made again.
    pub(crate) fn textures_generation(&self) -> u64 {
        self.slots.generation()
    }

    /// Rows in use (without row 0), textures shown and textures still waited for.
    pub(crate) fn counts(&self) -> (usize, usize, usize) {
        let (shown, waiting) = self.slots.counts();
        (self.of.len(), shown, waiting)
    }

    /// Rows whose emission a placed lamp stands for.
    pub(crate) fn lamped_rows(&self) -> usize {
        self.lamped.iter().filter(|id| self.of.contains_key(*id)).count()
    }

    fn put(&mut self, id: UntypedAssetId, draft: Draft) {
        let Draft { mut row, textures, extra } = draft;
        let old = self.of.get(&id).copied();
        let mut held = old.and_then(|at| self.rows[at as usize].take());
        // The new textures are taken before the old ones are let go, so that one in both stays.
        let slots: Vec<u32> = textures.iter().map(|t| self.slots.take(t.image, t.stand_in)).collect();
        for slot in held.as_mut().map(|h| std::mem::take(&mut h.slots)).unwrap_or_default() {
            self.slots.release(slot);
        }
        let mut words = extra;
        for (texture, &slot) in textures.iter().zip(&slots) {
            match texture.place {
                Place::Base => row.base_tex = slot,
                Place::Normal => row.normal_tex = slot,
                Place::Glow => row.glow_tex = slot,
                Place::Orm => row.orm_tex = slot,
                Place::Spare(k) => row.spare[k] = (slot + 1) as f32,
                Place::Extra(k) => words[k] = slot,
            }
        }
        let had = held.as_ref().and_then(|h| h.extra);
        let block = match had {
            Some((at, len)) if len == words.len() => Some((at, len)),
            _ => {
                self.give_back(had);
                self.block(words.len())
            }
        };
        if let Some((at, len)) = block {
            let range = at as usize..at as usize + len;
            if self.extra[range.clone()] != words[..] {
                self.extra[range.clone()].copy_from_slice(&words);
                self.dirty_extra.push(range);
            }
            row.extra = at;
        }
        if self.lamped.contains(&id) {
            row.flags |= FLAG_HAS_LAMP;
        }
        // What may glow is listed for direct rays (`nvf_pathtrace::aim`).
        if row.flags & layout::FLAG_UNLIT != 0 || row.emissive.iter().any(|e| *e > 0.0) {
            row.flags |= layout::FLAG_GLOWS;
        }
        let changed = held.is_none_or(|h| h.row != row);
        let at = old.unwrap_or_else(|| {
            self.free.pop().unwrap_or_else(|| {
                self.rows.push(None);
                (self.rows.len() - 1) as u32
            })
        });
        self.rows[at as usize] = Some(Held { row, slots, extra: block });
        self.of.insert(id, at);
        if changed {
            self.dirty.push(at);
        }
    }

    /// Forget a material: its row, textures and words are free again.
    fn drop_row(&mut self, id: UntypedAssetId) {
        let Some(at) = self.of.remove(&id) else { return };
        if let Some(held) = self.rows[at as usize].take() {
            for slot in held.slots {
                self.slots.release(slot);
            }
            self.give_back(held.extra);
        }
        self.free.push(at);
    }

    fn block(&mut self, len: usize) -> Option<(u32, usize)> {
        if len == 0 {
            return None;
        }
        let at = self.free_extra.get_mut(&len).and_then(Vec::pop).unwrap_or_else(|| {
            let at = self.extra.len() as u32;
            // No layer and no slot until its words are put in.
            self.extra.resize(self.extra.len() + len, NONE);
            at
        });
        Some((at, len))
    }

    fn give_back(&mut self, block: Option<(u32, usize)>) {
        if let Some((at, len)) = block {
            self.free_extra.entry(len).or_default().push(at);
        }
    }

    fn set_scale(&mut self, at: usize, scale: f32) {
        let word = scale.to_bits();
        if self.extra[at] != word {
            self.extra[at] = word;
            self.dirty_extra.push(at..at + 1);
        }
    }

    fn set_lamped(&mut self, now: HashSet<UntypedAssetId>) {
        let turned: Vec<UntypedAssetId> = self.lamped.symmetric_difference(&now).copied().collect();
        self.lamped = now;
        for id in turned {
            let Some(&at) = self.of.get(&id) else { continue };
            let on = self.lamped.contains(&id);
            if let Some(held) = self.rows[at as usize].as_mut() {
                held.row.flags = if on { held.row.flags | FLAG_HAS_LAMP } else { held.row.flags & !FLAG_HAS_LAMP };
                self.dirty.push(at);
            }
        }
    }

    /// The words of the rows `at` on, free ones as row 0's.
    fn words(&self, rows: std::ops::Range<u32>) -> Vec<u32> {
        let grey = layout::Material::default();
        rows.flat_map(|at| self.rows.get(at as usize).and_then(Option::as_ref).map_or(grey, |h| h.row).words()).collect()
    }

    /// The buffers and samplers, made or grown, and what changed written.
    fn upload(&mut self, device: &RenderDevice, queue: &RenderQueue) {
        if self.samplers.is_empty() {
            self.samplers = slots::samplers(device);
        }
        let grown = |have: Option<&Buffer>, bytes: usize, first: usize| have.is_none_or(|b| b.size() < bytes as u64).then(|| bytes.next_power_of_two().max(first));
        let make = |label, size: usize| {
            device.create_buffer(&BufferDescriptor { label: Some(label), size: size as u64, usage: BufferUsages::STORAGE | BufferUsages::COPY_DST, mapped_at_creation: false })
        };
        if let Some(size) = grown(self.row_buffer.as_ref(), self.rows.len() * MATERIAL_WORDS * 4, FIRST_ROWS * MATERIAL_WORDS * 4) {
            self.row_buffer = Some(make("pt_materials", size));
            self.buffers_made += 1;
            self.dirty = (0..self.rows.len() as u32).collect();
        }
        if let Some(size) = grown(self.extra_buffer.as_ref(), self.extra.len() * 4, FIRST_EXTRA * 4) {
            self.extra_buffer = Some(make("pt_extra", size));
            self.buffers_made += 1;
            self.dirty_extra = std::iter::once(0..self.extra.len()).collect();
        }
        if let Some(buffer) = &self.row_buffer {
            for run in runs(std::mem::take(&mut self.dirty)) {
                queue.write_buffer(buffer, u64::from(run.start) * MATERIAL_WORDS as u64 * 4, &layout::bytes(&self.words(run)));
            }
        }
        if let Some(buffer) = &self.extra_buffer {
            for range in std::mem::take(&mut self.dirty_extra) {
                queue.write_buffer(buffer, range.start as u64 * 4, &layout::bytes(&self.extra[range]));
            }
        }
    }
}

/// `rows` as runs without repeats, a gap of a few rows written along.
fn runs(mut rows: Vec<u32>) -> Vec<std::ops::Range<u32>> {
    rows.sort_unstable();
    rows.dedup();
    let mut out: Vec<std::ops::Range<u32>> = Vec::new();
    for at in rows {
        match out.last_mut() {
            Some(run) if at <= run.end + 3 => run.end = at + 1,
            _ => out.push(at..at + 1),
        }
    }
    out
}

/// One kind of material's changes of this frame, and the assets.
#[derive(SystemParam)]
struct Changes<'w, 's, M: Asset> {
    events: Option<MessageReader<'w, 's, AssetEvent<M>>>,
    assets: Option<Res<'w, Assets<M>>>,
    images: Option<Res<'w, Assets<Image>>>,
}

fn extract_rows<M: Asset + Traced>(mut table: ResMut<MaterialTable>, mut changes: Extract<Changes<M>>) {
    let started = std::time::Instant::now();
    let Changes { events: Some(events), assets: Some(assets), images } = &mut *changes else { return };
    let mut seen = HashSet::new();
    for event in events.read() {
        let id = match event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => *id,
            // An asset taken out while handles live comes back or is let go: Unused says which.
            AssetEvent::Unused { id } => {
                table.drop_row(id.untyped());
                seen.remove(id);
                continue;
            }
            AssetEvent::Removed { .. } | AssetEvent::LoadedWithDependencies { .. } => continue,
        };
        if !seen.insert(id) {
            continue;
        }
        let Some(asset) = assets.get(id) else { continue };
        match asset.draft() {
            Some(mut draft) => {
                draft.row.sampler = draft.sampled().and_then(|i| images.as_ref()?.get(i)).map_or(0, |i| slots::sampler_of(&i.sampler));
                table.put(id.untyped(), draft);
            }
            None => table.drop_row(id.untyped()),
        }
    }
    table.spent += started.elapsed();
}

/// The image space's emissive scale, which the world camera's fog carries (fog.rs `falloff`).
fn extract_emissive_scale(mut table: ResMut<MaterialTable>, fog: Extract<Query<&DistanceFog, crate::fly::WorldCamera>>) {
    let scale = fog.single().ok().map_or(1.0, |f| emissive_scale(&f.falloff, crate::fog::installed()));
    table.set_scale(EXTRA_EMISSIVE, scale);
    table.set_scale(EXTRA_GLOW, super::settings::tuned("glow", GLOW));
    table.set_scale(EXTRA_LIFT, super::shade::lift());
}

/// nif_material.wesl `view_emissive_scale`.
fn emissive_scale(falloff: &FogFalloff, installed: bool) -> f32 {
    match falloff {
        FogFalloff::Atmospheric { inscattering, .. } if installed && inscattering.y > 0.0 => inscattering.y,
        _ => 1.0,
    }
}

fn extract_stands(mut table: ResMut<MaterialTable>, stands: Extract<Res<stands::LampStands>>) {
    if table.lamped_seen != stands.version() {
        table.lamped_seen = stands.version();
        table.set_lamped(stands.materials());
    }
}

fn prepare(mut table: ResMut<MaterialTable>, images: Res<RenderAssets<GpuImage>>, device: Res<RenderDevice>, queue: Res<RenderQueue>) {
    let started = std::time::Instant::now();
    table.slots.follow(&images, &device, &queue);
    table.upload(&device, &queue);
    table.spent += started.elapsed();
}

pub(super) fn build(app: &mut App) {
    app.init_resource::<stands::LampStands>().add_systems(Last, stands::judge.run_if(super::kept));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<MaterialTable>()
        .add_systems(
            ExtractSchedule,
            (
                (
                    extract_rows::<nvf_assets::NifMaterial>,
                    extract_rows::<nvf_assets::nif_surface_blend::NifBlendMaterial>,
                    extract_rows::<crate::terrain::TerrainMaterial>,
                    extract_rows::<crate::tree::LeafMaterial>,
                    extract_rows::<crate::tree::BarkMaterial>,
                    extract_rows::<crate::tree::BillboardMaterial>,
                    extract_rows::<crate::grass::GrassInstancedMaterial>,
                    extract_rows::<crate::water::WaterMaterial>,
                    extract_rows::<crate::codemod_gltf_pbr::CodemodPbrMaterial>,
                    extract_rows::<StandardMaterial>,
                ),
                (extract_emissive_scale, extract_stands),
            )
                .run_if(super::kept),
        )
        .add_systems(Render, prepare.run_if(super::kept).in_set(RenderSystems::PrepareResources).in_set(TablesReady));
}

#[cfg(test)]
mod tests {
    use super::translate::{StandIn, Texture};
    use super::*;
    use bevy::asset::uuid::Uuid;

    fn material(n: u128) -> UntypedAssetId {
        AssetId::<StandardMaterial>::Uuid { uuid: Uuid::from_u128(n) }.untyped()
    }

    fn image(n: u128) -> AssetId<Image> {
        AssetId::Uuid { uuid: Uuid::from_u128(n) }
    }

    fn draft(images: &[u128], extra: Vec<u32>) -> Draft {
        let textures = images.iter().map(|&n| Texture { place: Place::Base, image: image(n), stand_in: StandIn::White }).collect();
        Draft { row: layout::Material::default(), textures, extra }
    }

    #[test]
    fn a_row_keeps_its_number_and_a_freed_one_is_taken_again() {
        let mut t = MaterialTable::default();
        assert_eq!(t.row_of(material(1)), None);
        t.put(material(1), draft(&[1], vec![]));
        t.put(material(2), draft(&[2], vec![]));
        assert_eq!(t.row_of(material(1)), Some((1, 0)));
        assert_eq!(t.row_of(material(2)), Some((2, 0)));
        t.put(material(1), draft(&[3], vec![]));
        assert_eq!(t.row_of(material(1)).map(|r| r.0), Some(1), "changed in place");
        t.drop_row(material(1));
        assert_eq!(t.row_of(material(1)), None);
        t.put(material(3), draft(&[], vec![]));
        assert_eq!(t.row_of(material(3)).map(|r| r.0), Some(1));
        assert_eq!(t.words(0..1), layout::Material::default().words(), "row 0 stays the grey one");
    }

    #[test]
    fn what_may_glow_is_marked() {
        let mut t = MaterialTable::default();
        let mut lit = draft(&[], vec![]);
        lit.row.emissive[1] = 0.5;
        let mut unlit = draft(&[], vec![]);
        unlit.row.flags = layout::FLAG_UNLIT;
        t.put(material(1), draft(&[], vec![]));
        t.put(material(2), lit);
        t.put(material(3), unlit);
        assert_eq!(t.row_of(material(1)), Some((1, 0)));
        assert_eq!(t.row_of(material(2)), Some((2, layout::FLAG_GLOWS)));
        assert_eq!(t.row_of(material(3)), Some((3, layout::FLAG_UNLIT | layout::FLAG_GLOWS)));
    }

    #[test]
    fn only_a_row_that_changed_is_written() {
        let mut t = MaterialTable::default();
        t.put(material(1), draft(&[1], vec![5, 6]));
        t.dirty.clear();
        t.dirty_extra.clear();
        t.put(material(1), draft(&[1], vec![5, 6]));
        assert!(t.dirty.is_empty() && t.dirty_extra.is_empty());
        t.put(material(1), draft(&[1], vec![5, 7]));
        assert!(t.dirty.is_empty());
        assert_eq!((t.dirty_extra.len(), &t.dirty_extra[0]), (1, &(EXTRA_HEADER..EXTRA_HEADER + 2)));
    }

    #[test]
    fn blocks_of_extra_words_are_used_again_and_never_the_header() {
        let mut t = MaterialTable::default();
        t.put(material(1), draft(&[], vec![1; 14]));
        t.put(material(2), draft(&[], vec![2; 14]));
        let at = |t: &MaterialTable, row: usize| t.rows[row].as_ref().map(|h| h.row.extra);
        assert_eq!((at(&t, 1), at(&t, 2)), (Some(EXTRA_HEADER as u32), Some(EXTRA_HEADER as u32 + 14)));
        t.drop_row(material(1));
        t.put(material(3), draft(&[], vec![3; 25]));
        t.put(material(4), draft(&[], vec![4; 14]));
        assert_eq!(t.extra.len(), EXTRA_HEADER + 14 + 14 + 25, "the freed block of 14 serves the next");
        assert_eq!(t.extra[EXTRA_HEADER], 4);
        t.put(material(4), draft(&[], vec![]));
        assert_eq!(t.free_extra[&14], [EXTRA_HEADER as u32]);
    }

    #[test]
    fn a_lamps_mark_comes_goes_and_outlasts_a_change() {
        let mut t = MaterialTable::default();
        t.put(material(1), draft(&[], vec![]));
        t.set_lamped(HashSet::from([material(1), material(2)]));
        assert_eq!(t.row_of(material(1)), Some((1, FLAG_HAS_LAMP)));
        t.put(material(1), draft(&[7], vec![]));
        t.put(material(2), draft(&[], vec![]));
        assert_eq!(t.row_of(material(1)), Some((1, FLAG_HAS_LAMP)));
        assert_eq!(t.row_of(material(2)), Some((2, FLAG_HAS_LAMP)));
        t.set_lamped(HashSet::new());
        assert_eq!(t.row_of(material(1)), Some((1, 0)));
    }

    #[test]
    fn dirty_rows_are_written_in_runs() {
        assert_eq!(runs(vec![9, 1, 2, 2, 30, 5, 14]), [1..10, 14..15, 30..31], "a gap of three rows is written along, one of four is not");
        assert!(runs(vec![]).is_empty());
    }

    #[test]
    fn the_emissive_scale_is_the_fogs_as_the_shader_reads_it() {
        let fog = |y| FogFalloff::Atmospheric { extinction: Vec3::ONE, inscattering: Vec3::new(1.0, y, 0.0) };
        assert_eq!(emissive_scale(&fog(2.5), true), 2.5);
        assert_eq!(emissive_scale(&fog(0.0), true), 1.0);
        assert_eq!(emissive_scale(&fog(2.5), false), 1.0);
        assert_eq!(emissive_scale(&FogFalloff::Linear { start: 0.0, end: 1.0 }, true), 1.0);
    }
}
