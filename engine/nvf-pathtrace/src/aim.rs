//! What aims rays at light, made anew each frame ahead of the kernels that trace ([`Aim`],
//! contract.wgsl's group 3 as `aim.wgsl` declares it): the lamp grid (`lamp_grid.wgsl`), and points on the
//! glowing triangles (`emitters.wgsl`) of the instances listed in [`Emitters`].

use crate::layout::{NONE, bytes, kernel};
use std::collections::BTreeMap;
use crate::trace::{COMMON, Entries, Kernel, group};
use wgpu::{BufferUsages, ShaderStages};

/// Group 3 and what reads it: after the contract, ahead of the kernel's own text.
pub const AIM: &str = include_str!("aim.wgsl");
const LAMP_GRID: &str = include_str!("lamp_grid.wgsl");
const EMITTERS: &str = include_str!("emitters.wgsl");
/// One source chosen and asked for its light, for a surface or the air: after [`AIM`] and the lamp's ray.
pub const SOURCE: &str = include_str!("source.wgsl");

/// The light cache, for a surface or the air (`pt_cache_light`): after [`AIM`].
pub const CACHE: &str = include_str!("cache.wgsl");

/// cache.wgsl's `PT_CACHE_CELLS`, and the words of a `PtCached`.
pub(crate) const CACHE_CELLS: u32 = 1 << 20;
pub(crate) const CACHE_CELL_WORDS: u32 = 7;

/// aim.wgsl's `PT_GRID_CELLS` and `PT_GRID_WORDS`, and the words ahead of the cells.
const GRID_CELLS: u32 = 32 * 16 * 32;
const GRID_WORDS: u32 = 16;
const GRID_HEAD: u32 = 8;
const GROUP: u32 = 64;

/// aim.wgsl's `PT_GLOW_TRIANGLES` and `PT_GLOW_POINTS`, and the words of a point and of what is ahead of
/// the first.
pub const MOST_TRIANGLES: u32 = 1 << 18;
const POINTS: u32 = 4096;
const POINT_WORDS: u32 = 12;
const POINTS_HEAD: u32 = 4;
/// emitters.wgsl: the triangles' sums by 64s and those' by 64s, behind the triangles.
const SUMS: u32 = MOST_TRIANGLES + MOST_TRIANGLES / 64 + MOST_TRIANGLES / 4096;

/// An instance whose triangles glow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Emitter {
    pub triangles: u32,
    /// Its transform to scene space, by rows.
    pub to_scene: [f32; 12],
}

/// The instances asked for light directly, by their row of `pt_instances` [design]: those in the top level
/// structure whose material glows and is not `FLAG_HAS_LAMP`, with vertices that stand still in the mesh.
/// One that is left out loses no light: the paths' own rays find it, with more noise.
pub struct Emitters {
    of: BTreeMap<u32, Emitter>,
    changed: bool,
    /// The eye they were last listed for, where not all found room.
    chosen_at: Option<[f32; 3]>,
    firsts: Vec<u32>,
    listed: Listed,
}

/// The tables of [`Emitters`] on the device (emitters.wgsl `PtEmitters`, aim.wgsl `pt_glow_first`).
#[derive(Clone)]
pub struct Listed {
    rows: wgpu::Buffer,
    firsts: wgpu::Buffer,
    pub instances: u32,
    pub triangles: u32,
}

fn table(device: &wgpu::Device, label: &str, words: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: 4 * words.next_power_of_two().max(64) as u64, usage: BufferUsages::STORAGE | BufferUsages::COPY_DST, mapped_at_creation: false })
}

/// How far the eye goes before the nearest are chosen again, in game units.
const CHOOSE_AGAIN: f32 = 1024.0;

fn apart(e: &Emitter, eye: [f32; 3]) -> f32 {
    [3, 7, 11].iter().zip(eye).map(|(&i, x)| (e.to_scene[i] - x).powi(2)).sum()
}

/// The emitters there is room for, by instance: the nearest `eye`, whole; and whether that is all of them.
fn chosen(of: &BTreeMap<u32, Emitter>, eye: [f32; 3], most: u32) -> (Vec<(u32, Emitter)>, bool) {
    let mut out: Vec<(u32, Emitter)> = of.iter().map(|(i, e)| (*i, *e)).collect();
    if out.iter().map(|(_, e)| u64::from(e.triangles)).sum::<u64>() <= u64::from(most) {
        return (out, true);
    }
    out.sort_by(|a, b| apart(&a.1, eye).total_cmp(&apart(&b.1, eye)));
    let mut left = most;
    out.retain(|(_, e)| {
        let fits = e.triangles <= left;
        left -= if fits { e.triangles } else { 0 };
        fits
    });
    out.sort_by_key(|(i, _)| *i);
    (out, false)
}

impl Emitters {
    pub fn new(device: &wgpu::Device) -> Emitters {
        let listed = Listed { rows: table(device, "pt_emitters", 0), firsts: table(device, "pt_glow_first", 0), instances: 0, triangles: 0 };
        Emitters { of: BTreeMap::new(), changed: false, chosen_at: None, firsts: Vec::new(), listed }
    }

    /// What `instance` is now; none: it does not glow, or is gone.
    pub fn set(&mut self, instance: u32, emitter: Option<Emitter>) {
        let was = match emitter {
            Some(e) => self.of.insert(instance, e),
            None => self.of.remove(&instance),
        };
        self.changed |= was != emitter;
    }

    /// The tables, written where something changed. `eye` in the space of the emitters' transforms.
    pub fn flush(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, eye: [f32; 3]) -> &Listed {
        let went = self.chosen_at.is_some_and(|at| at.iter().zip(eye).map(|(a, b)| (a - b).powi(2)).sum::<f32>() > CHOOSE_AGAIN * CHOOSE_AGAIN);
        if !self.changed && !went {
            return &self.listed;
        }
        self.changed = false;
        let (list, all) = chosen(&self.of, eye, MOST_TRIANGLES);
        self.chosen_at = (!all).then_some(eye);
        let mut firsts = vec![NONE; list.last().map_or(0, |(i, _)| *i as usize + 1)];
        let mut rows = vec![list.len() as u32, 0, 0, 0];
        let mut triangles = 0;
        for (instance, e) in &list {
            firsts[*instance as usize] = triangles;
            rows.extend([*instance, triangles, e.triangles, 0]);
            rows.extend(e.to_scene.map(f32::to_bits));
            triangles += e.triangles;
        }
        rows[1] = triangles;
        let listed = &mut self.listed;
        (listed.instances, listed.triangles) = (list.len() as u32, triangles);
        if listed.rows.size() < 4 * rows.len() as u64 {
            listed.rows = table(device, "pt_emitters", rows.len());
        }
        queue.write_buffer(&listed.rows, 0, &bytes(&rows));
        if firsts != self.firsts {
            // Instances past the last one listed have no row to say so: the buffer is written to its end.
            let mut whole = firsts.clone();
            if listed.firsts.size() < 4 * firsts.len() as u64 {
                listed.firsts = table(device, "pt_glow_first", firsts.len());
            }
            whole.resize((listed.firsts.size() / 4) as usize, NONE);
            queue.write_buffer(&listed.firsts, 0, &bytes(&whole));
            self.firsts = firsts;
        }
        listed
    }
}

/// Group 3's buffers and the kernels that fill them.
pub struct Aim {
    lamps: Kernel,
    weigh: Kernel,
    sums: [Kernel; 2],
    draw: Kernel,
    layout: wgpu::BindGroupLayout,
    grid: wgpu::Buffer,
    glow_sums: wgpu::Buffer,
    glow_shares: wgpu::Buffer,
    glow_points: wgpu::Buffer,
    cache: wgpu::Buffer,
}

/// Group 3's layout.
pub fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    Entries::storage(ShaderStages::COMPUTE).read().read().read().read().read().layout(device, "pt_aim")
}

fn grid_text() -> String {
    kernel(&[COMMON, AIM, LAMP_GRID])
}

fn emitters_text(library: &[&str]) -> String {
    let mut parts = library.to_vec();
    parts.extend([COMMON, AIM, EMITTERS]);
    kernel(&parts)
}

impl Aim {
    /// `scene`, `arrays` and `library` as the kernels that trace take them.
    pub(crate) fn new(device: &wgpu::Device, scene: &wgpu::BindGroupLayout, arrays: &wgpu::BindGroupLayout, library: &[&str], cache: Option<&wgpu::PipelineCache>) -> Result<Aim, String> {
        let entries = Entries::new(ShaderStages::COMPUTE).buffer();
        let lamps = Kernel::new(device, "pt_lamp_grid", "pt_lamp_grid", grid_text(), &entries, &[scene], cache)?;
        let glow = |entry: &'static str| {
            let entries = Entries::new(ShaderStages::COMPUTE).read().buffer().buffer().buffer();
            Kernel::new(device, entry, entry, emitters_text(library), &entries, &[scene, arrays], cache)
        };
        let (weigh, sums, draw) = (glow("pt_glow_weigh")?, [glow("pt_glow_sum_near")?, glow("pt_glow_sum_far")?], glow("pt_glow_draw")?);
        crate::scoped(device, "pt_aim", || {
            let buffer = |label, words: u32| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: 4 * u64::from(words), usage: BufferUsages::STORAGE, mapped_at_creation: false });
            Aim {
                lamps,
                weigh,
                sums,
                draw,
                layout: layout(device),
                grid: buffer("pt_lamp_grid", GRID_HEAD + 2 * GRID_CELLS * GRID_WORDS),
                glow_sums: buffer("pt_glow_sums", SUMS),
                glow_shares: buffer("pt_glow_share", MOST_TRIANGLES),
                glow_points: buffer("pt_glow", POINTS_HEAD + POINTS * POINT_WORDS),
                cache: buffer("pt_cache", CACHE_CELL_WORDS * CACHE_CELLS),
            }
        })
    }

    /// The frame's, ahead of the first kernel that takes [`Self::group`].
    pub(crate) fn record(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, [scene, arrays]: [&wgpu::BindGroup; 2], listed: &Listed) {
        let own = group(device, "pt_lamp_grid", &self.lamps.layout, vec![frame.as_entire_binding(), self.grid.as_entire_binding()]);
        self.lamps.dispatch(encoder, &[&own, scene], [(2 * GRID_CELLS).div_ceil(GROUP), 1, 1]);
        let nears = listed.triangles.div_ceil(64);
        for (kernel, count) in [(&self.weigh, listed.triangles), (&self.sums[0], nears), (&self.sums[1], nears.div_ceil(64)), (&self.draw, POINTS)] {
            // The points are drawn where nothing is listed too: none, which says so.
            if count > 0 {
                let own = vec![frame, &listed.rows, &self.glow_sums, &self.glow_shares, &self.glow_points].into_iter().map(wgpu::Buffer::as_entire_binding).collect();
                let own = group(device, kernel.label, &kernel.layout, own);
                kernel.dispatch(encoder, &[&own, scene, arrays], [count.div_ceil(GROUP), 1, 1]);
            }
        }
    }

    pub(crate) fn cache(&self) -> &wgpu::Buffer {
        &self.cache
    }

    /// Group 3, for the frame's other kernels too: right once the tracer has recorded.
    pub fn group(&self, device: &wgpu::Device, listed: &Listed) -> wgpu::BindGroup {
        let parts = [&self.grid, &listed.firsts, &self.glow_shares, &self.glow_points, &self.cache].map(wgpu::Buffer::as_entire_binding);
        group(device, "pt_aim", &self.layout, parts.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::tests::{EMPTY_LIBRARY, validated};

    #[test]
    fn the_grid_is_as_long_as_the_shader_has_it() {
        let module = validated("lamp grid", &grid_text());
        let grid = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("PtGrid")).expect("PtGrid").1;
        let naga::TypeInner::Struct { members, .. } = &grid.inner else { panic!("PtGrid is no struct") };
        assert_eq!(members.last().expect("masks").offset, 4 * GRID_HEAD);
        assert!(AIM.contains(&format!("const PT_GRID_CELLS: u32 = {GRID_CELLS}u;")) && AIM.contains(&format!("const PT_GRID_WORDS: u32 = {GRID_WORDS}u;")));
        // A bit for every lamp the tables take (nvforever path_tracing/lights.rs `MOST_LAMPS`).
        assert_eq!(32 * GRID_WORDS, 512);
    }

    #[test]
    fn the_glowing_tables_are_as_the_shader_has_them() {
        let module = validated("emitters", &emitters_text(&[EMPTY_LIBRARY]));
        let last = |name: &str| {
            let ty = module.types.iter().find(|(_, t)| t.name.as_deref() == Some(name)).expect(name).1;
            let naga::TypeInner::Struct { members, .. } = &ty.inner else { panic!("{name} is no struct") };
            let last = members.last().expect("a member");
            let naga::TypeInner::Array { stride, .. } = module.types[last.ty].inner else { panic!("{name} ends in no array") };
            (last.offset / 4, stride / 4)
        };
        assert_eq!(last("PtGlowPoints"), (POINTS_HEAD, POINT_WORDS));
        assert_eq!(last("PtEmitters"), (4, 16));
        for (text, name, value) in [(AIM, "PT_GLOW_TRIANGLES", MOST_TRIANGLES), (AIM, "PT_GLOW_POINTS", POINTS), (EMITTERS, "PT_GLOW_NEAR_SUMS", MOST_TRIANGLES), (EMITTERS, "PT_GLOW_FAR_SUMS", MOST_TRIANGLES + MOST_TRIANGLES / 64)] {
            assert!(text.contains(&format!("const {name}: u32 = {value}u;")), "{name}");
        }
    }

    #[test]
    fn past_the_room_there_is_the_nearest_emitters_are_listed() {
        let at = |x: f32, triangles| Emitter { triangles, to_scene: [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0] };
        let of = BTreeMap::from([(3, at(900.0, 50)), (5, at(10.0, 60)), (9, at(500.0, 70)), (11, at(600.0, 30))]);
        let rows = |list: Vec<(u32, Emitter)>| list.iter().map(|(i, _)| *i).collect::<Vec<_>>();
        let (all, whole) = chosen(&of, [0.0; 3], 210);
        assert_eq!((rows(all), whole), (vec![3, 5, 9, 11], true));
        // The second nearest does not fit whole; the next that does is taken.
        let (some, whole) = chosen(&of, [0.0; 3], 100);
        assert_eq!((rows(some), whole), (vec![5, 11], false));
    }
}
