//! The scene's buffers on the device and where things lie in them [design]: rows that are written
//! where they changed ([`Table`]), the mesh allocator's slabs by a number of our own ([`Slabs`]), and
//! ranges of the moved vertices ([`Ranges`]).

use bevy::render::mesh::allocator::{MeshAllocator, MeshSlabId};
use bevy::render::mesh::{RenderMesh, RenderMeshBufferInfo};
use nvf_pathtrace::layout::{self, Geometry, NONE};
use nvf_pathtrace::scene::WHOLE_WORDS;
use std::ops::Range;
use wgpu::VertexFormat;

/// Rows of `WORDS` words, mirrored here; [`Table::flush`] writes the span that changed.
pub(super) struct Table {
    label: &'static str,
    width: usize,
    words: Vec<u32>,
    dirty: Option<Range<usize>>,
    pub(super) buffer: wgpu::Buffer,
    capacity: usize,
}

fn storage(device: &wgpu::Device, label: &'static str, words: usize, more: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: 4 * words as u64, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | more, mapped_at_creation: false })
}

impl Table {
    pub(super) fn new(device: &wgpu::Device, label: &'static str, width: usize, rows: usize) -> Table {
        Table { label, width, words: Vec::new(), dirty: None, buffer: storage(device, label, width * rows, wgpu::BufferUsages::empty()), capacity: rows }
    }

    pub(super) fn set(&mut self, row: u32, words: &[u32]) {
        debug_assert_eq!(words.len(), self.width);
        let at = row as usize * self.width;
        if self.words.len() < at + self.width {
            self.words.resize(at + self.width, 0);
        }
        let held = &mut self.words[at..at + self.width];
        if held != words {
            held.copy_from_slice(words);
            let span = row as usize..row as usize + 1;
            self.dirty = Some(self.dirty.take().map_or(span.clone(), |d| d.start.min(span.start)..d.end.max(span.end)));
        }
    }

    /// Write what changed; a buffer too small is made again, twice as large.
    pub(super) fn flush(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let rows = self.words.len() / self.width;
        if rows > self.capacity {
            self.capacity = rows.next_power_of_two();
            self.buffer = storage(device, self.label, self.width * self.capacity, wgpu::BufferUsages::empty());
            self.dirty = Some(0..rows);
        }
        if let Some(d) = self.dirty.take() {
            queue.write_buffer(&self.buffer, 4 * (d.start * self.width) as u64, &layout::bytes(&self.words[d.start * self.width..d.end * self.width]));
        }
    }
}

/// Row numbers, those given back used again.
#[derive(Default)]
pub(super) struct Rows {
    next: u32,
    free: Vec<u32>,
}

impl Rows {
    pub(super) fn take(&mut self) -> u32 {
        self.free.pop().unwrap_or_else(|| {
            self.next += 1;
            self.next - 1
        })
    }

    pub(super) fn give(&mut self, row: u32) {
        self.free.push(row);
    }
}

/// The allocator's slabs as elements of a binding array: a slab keeps its number while it lives; its
/// buffer may change under it (it grew, with every range in it where it was).
#[derive(Default)]
pub(super) struct Slabs {
    held: Vec<Option<(MeshSlabId, wgpu::Buffer)>>,
}

impl Slabs {
    /// The number of `id`, whose buffer is `buffer`; none past `most`.
    pub(super) fn number(&mut self, id: MeshSlabId, buffer: &wgpu::Buffer, most: usize) -> Option<u32> {
        if let Some(i) = self.held.iter().position(|h| h.as_ref().is_some_and(|h| h.0 == id)) {
            return Some(i as u32);
        }
        let made = Some((id, buffer.clone()));
        match self.held.iter().position(Option::is_none) {
            Some(i) => {
                self.held[i] = made;
                Some(i as u32)
            }
            None if self.held.len() < most => {
                self.held.push(made);
                Some(self.held.len() as u32 - 1)
            }
            None => None,
        }
    }

    /// The buffers as the allocator has them now; a slab it freed is let go.
    pub(super) fn follow(&mut self, allocator: &MeshAllocator) {
        for held in &mut self.held {
            let Some((id, buffer)) = held else { continue };
            match allocator.buffer_for_slab(*id) {
                Some(now) if **now != *buffer => *buffer = (**now).clone(),
                Some(_) => {}
                None => *held = None,
            }
        }
    }

    /// The number `id` has.
    pub(super) fn known(&self, id: MeshSlabId) -> Option<u32> {
        self.held.iter().position(|h| h.as_ref().is_some_and(|h| h.0 == id)).map(|i| i as u32)
    }

    pub(super) fn buffer(&self, id: MeshSlabId) -> Option<&wgpu::Buffer> {
        self.held.iter().flatten().find(|h| h.0 == id).map(|h| &h.1)
    }

    pub(super) fn buffers(&self) -> impl Iterator<Item = Option<&wgpu::Buffer>> {
        self.held.iter().map(|h| h.as_ref().map(|h| &h.1))
    }
}

/// First-fit ranges of a line that grows.
#[derive(Default, Debug)]
pub(super) struct Ranges {
    free: Vec<Range<u32>>,
    end: u32,
}

impl Ranges {
    pub(super) fn take(&mut self, n: u32) -> Range<u32> {
        if let Some(i) = self.free.iter().position(|r| r.end - r.start >= n) {
            let r = &mut self.free[i];
            let out = r.start..r.start + n;
            r.start += n;
            if r.start == r.end {
                self.free.remove(i);
            }
            return out;
        }
        let out = self.end..self.end + n;
        self.end += n;
        out
    }

    pub(super) fn give(&mut self, r: Range<u32>) {
        let i = self.free.partition_point(|f| f.start < r.start);
        self.free.insert(i, r);
        if i + 1 < self.free.len() && self.free[i].end == self.free[i + 1].start {
            self.free[i].end = self.free.remove(i + 1).end;
        }
        if i > 0 && self.free[i - 1].end == self.free[i].start {
            self.free[i - 1].end = self.free.remove(i).end;
        }
        if self.free.last().is_some_and(|l| l.end == self.end) {
            if let Some(last) = self.free.pop() {
                self.end = last.start;
            }
        }
    }

    pub(super) fn end(&self) -> u32 {
        self.end
    }
}

/// Where a vertex of a mesh keeps what the scene reads, in words; [`NONE`] where it has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Offsets {
    pub(super) stride: u32,
    pub(super) normal: u32,
    pub(super) uv0: u32,
    pub(super) uv1: u32,
    pub(super) tangent: u32,
    pub(super) color: u32,
    pub(super) joint: u32,
    pub(super) weight: u32,
}

/// A whole vertex's parts ([`WHOLE_WORDS`]).
const WHOLE: Offsets = Offsets { stride: WHOLE_WORDS, normal: 3, uv0: 6, uv1: NONE, tangent: NONE, color: 8, joint: NONE, weight: NONE };

/// The offsets of `attributes` (location in Bevy's mesh, format, byte offset); none where the
/// position is not three floats at the start, or a vertex is no whole number of words. An attribute
/// in another format than the kernels read counts as missing.
fn offsets_of(attributes: impl Iterator<Item = (bevy::mesh::MeshVertexAttributeId, VertexFormat, u64)>, stride: u64) -> Option<Offsets> {
    use bevy::mesh::Mesh;
    let mut out = Offsets { stride: u32::try_from(stride / 4).ok()?, normal: NONE, uv0: NONE, uv1: NONE, tangent: NONE, color: NONE, joint: NONE, weight: NONE };
    let mut placed = false;
    for (id, format, offset) in attributes {
        let take = |want: bevy::mesh::MeshVertexAttribute, as_: VertexFormat, to: &mut u32| {
            if id == want.id && format == as_ && offset % 4 == 0 {
                *to = (offset / 4) as u32;
            }
        };
        take(Mesh::ATTRIBUTE_NORMAL, VertexFormat::Float32x3, &mut out.normal);
        take(Mesh::ATTRIBUTE_UV_0, VertexFormat::Float32x2, &mut out.uv0);
        take(Mesh::ATTRIBUTE_UV_1, VertexFormat::Float32x2, &mut out.uv1);
        take(Mesh::ATTRIBUTE_TANGENT, VertexFormat::Float32x4, &mut out.tangent);
        take(Mesh::ATTRIBUTE_COLOR, VertexFormat::Float32x4, &mut out.color);
        take(Mesh::ATTRIBUTE_JOINT_INDEX, VertexFormat::Uint16x4, &mut out.joint);
        take(Mesh::ATTRIBUTE_JOINT_WEIGHT, VertexFormat::Float32x4, &mut out.weight);
        placed |= id == Mesh::ATTRIBUTE_POSITION.id && format == VertexFormat::Float32x3 && offset == 0;
    }
    (placed && stride.is_multiple_of(4) && stride > 0).then_some(out)
}

/// A mesh on the device, as the structures and the tables name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub(super) vertex_slab: MeshSlabId,
    pub(super) index_slab: MeshSlabId,
    pub(super) first_vertex: u32,
    pub(super) first_index: u32,
    pub(super) vertices: u32,
    pub(super) indices: u32,
    pub(super) offsets: Offsets,
}

impl Source {
    /// `Ok(None)`: not on the device yet. `Err`: of a kind no structure is made of.
    pub(super) fn of(id: &bevy::asset::AssetId<bevy::mesh::Mesh>, mesh: Option<&RenderMesh>, allocator: &MeshAllocator) -> Result<Option<Source>, &'static str> {
        let Some(mesh) = mesh else { return Ok(None) };
        if mesh.primitive_topology() != bevy::mesh::PrimitiveTopology::TriangleList {
            return Err("no triangle list");
        }
        let RenderMeshBufferInfo::Indexed { count, index_format: wgpu::IndexFormat::Uint32 } = mesh.buffer_info else { return Err("no 32-bit indices") };
        let layout = mesh.layout.0.layout();
        let ids = mesh.layout.0.attribute_ids().iter().copied();
        let attributes = ids.zip(&layout.attributes).map(|(id, a)| (id, a.format, a.offset));
        let Some(offsets) = offsets_of(attributes, layout.array_stride) else { return Err("its vertices are packed") };
        if count < 3 || mesh.vertex_count == 0 {
            return Err("empty");
        }
        let (Some(vertex), Some(index), Some(slabs)) = (allocator.mesh_vertex_slice(id), allocator.mesh_index_slice(id), allocator.mesh_slabs(id)) else { return Ok(None) };
        let Some(index_slab) = slabs.index_slab_id else { return Ok(None) };
        Ok(Some(Source {
            vertex_slab: slabs.vertex_slab_id,
            index_slab,
            first_vertex: vertex.range.start,
            first_index: index.range.start,
            vertices: mesh.vertex_count,
            indices: count - count % 3,
            offsets,
        }))
    }

    /// `plants` plants of `vertices` vertices each, grown into whole vertices: of `mesh` (grass.rs
    /// `bucket_mesh`), which numbers a patch's vertices plant after plant, only the triangles count.
    pub(super) fn grass(id: &bevy::asset::AssetId<bevy::mesh::Mesh>, mesh: Option<&RenderMesh>, allocator: &MeshAllocator, plants: u32, vertices: u32) -> Option<Source> {
        let mesh = mesh?;
        let RenderMeshBufferInfo::Indexed { count, index_format: wgpu::IndexFormat::Uint32 } = mesh.buffer_info else { return None };
        let (index, slabs) = (allocator.mesh_index_slice(id)?, allocator.mesh_slabs(id)?);
        let holds = mesh.vertex_count / vertices.max(1);
        let plants = plants.min(holds);
        Some(Source {
            vertex_slab: slabs.vertex_slab_id,
            index_slab: slabs.index_slab_id?,
            first_vertex: 0,
            first_index: index.range.start,
            vertices: plants * vertices,
            indices: plants * count.checked_div(holds)?,
            offsets: WHOLE,
        })
        .filter(|s| s.indices >= 3)
    }

    /// The row of a mesh whose vertices are whole ones in `slab`, from the `first`th on.
    pub(super) fn whole_row(&self, slab: u32, index_slab: u32, first: u32) -> Geometry {
        Source { first_vertex: first, offsets: WHOLE, ..*self }.row(slab, index_slab, None)
    }

    /// Its row, with its slabs' numbers and where its moved vertices are (the slab, the first word).
    pub(super) fn row(&self, vertex_slab: u32, index_slab: u32, deformed: Option<(u32, u32)>) -> Geometry {
        let o = &self.offsets;
        Geometry {
            vertex_slab,
            index_slab,
            first_vertex: self.first_vertex,
            first_index: self.first_index,
            stride: o.stride,
            normal_at: o.normal,
            uv0_at: o.uv0,
            uv1_at: o.uv1,
            tangent_at: o.tangent,
            color_at: o.color,
            deformed_slab: deformed.map_or(NONE, |d| d.0),
            deformed_first: deformed.map_or(0, |d| d.1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::mesh::Mesh;

    #[test]
    fn ranges_are_used_again_and_joined() {
        let mut r = Ranges::default();
        let [a, b, c] = [10, 20, 30].map(|n| r.take(n));
        assert_eq!((a.clone(), b.clone(), c.clone(), r.end()), (0..10, 10..30, 30..60, 60));
        r.give(a);
        r.give(b);
        assert!(r.free.len() == 1 && r.free[0] == (0..30));
        assert_eq!(r.take(25), 0..25);
        r.give(0..25);
        r.give(c);
        assert_eq!((r.end(), r.free.len()), (0, 0));
    }

    #[test]
    fn a_vertexs_parts_are_found_in_words() {
        let a = [
            (Mesh::ATTRIBUTE_POSITION.id, VertexFormat::Float32x3, 0),
            (Mesh::ATTRIBUTE_NORMAL.id, VertexFormat::Float32x3, 12),
            (Mesh::ATTRIBUTE_UV_0.id, VertexFormat::Float32x2, 24),
            (Mesh::ATTRIBUTE_COLOR.id, VertexFormat::Unorm8x4, 32),
            (Mesh::ATTRIBUTE_JOINT_INDEX.id, VertexFormat::Uint16x4, 36),
        ];
        let o = offsets_of(a.into_iter(), 44).unwrap();
        assert_eq!((o.stride, o.normal, o.uv0, o.uv1, o.color, o.joint, o.weight), (11, 3, 6, NONE, NONE, 9, NONE));
        assert!(offsets_of(a[1..].iter().copied(), 44).is_none());
        assert!(offsets_of(a.into_iter(), 46).is_none());
    }

    #[test]
    fn rows_given_back_come_first() {
        let mut rows = Rows::default();
        assert_eq!([rows.take(), rows.take()], [0, 1]);
        rows.give(0);
        assert_eq!([rows.take(), rows.take()], [0, 2]);
    }
}
