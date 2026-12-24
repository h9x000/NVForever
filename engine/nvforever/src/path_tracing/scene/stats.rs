//! What the scene costs, for the log (test aid `NVF_PLAY_DEBUG_PATH_TRACING_STATS=1`) [design]: the
//! CPU time of the extraction, of the preparation and of recording the builds, and the GPU time of
//! the skinning and the builds, averaged over [`EVERY`] and with the largest.

use super::gather::Shapes;
use super::structures::Counts;
use bevy::prelude::*;
use bevy::render::Extract;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(5);

#[derive(Default, Clone, Copy)]
struct Sum {
    n: u32,
    total: f64,
    most: f64,
}

impl Sum {
    fn add(&mut self, v: f64) {
        self.n += 1;
        self.total += v;
        self.most = self.most.max(v);
    }
}

impl std::fmt::Display for Sum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.3} (most {:.3}, of {})", self.total / f64::from(self.n.max(1)), self.most, self.n)
    }
}

/// Meshes left out for one reason: how many, how many of them in view, and whose.
#[derive(Default)]
struct Left {
    all: usize,
    seen: usize,
    names: BTreeMap<String, usize>,
}

/// `ExtractSchedule`, now and then: the meshes of the picture no ray meets, by the kind of their material
/// and the reason, so that nothing is left out unnoticed.
pub(super) fn census(shapes: Res<Shapes>, scene: Res<super::structures::Scene>, main: Extract<&World>, mut since: Local<Option<Instant>>) {
    if since.get_or_insert_with(Instant::now).elapsed() < EVERY {
        return;
    }
    *since = Some(Instant::now());
    let components = main.components();
    let Some(mesh) = components.component_id::<Mesh3d>() else { return };
    let mut all: BTreeMap<(String, &str), Left> = BTreeMap::new();
    let mut met = 0;
    for archetype in main.archetypes().iter().filter(|a| a.contains(mesh)) {
        let names = archetype.components().iter().filter_map(|c| Some(components.get_info(*c)?.name().to_string()));
        let kind = names.filter_map(|n| Some(short(n.split_once("MeshMaterial3d<")?.1))).next();
        let Some(kind) = kind else { continue };
        for e in archetype.entities() {
            let e = e.id();
            if !main.get::<InheritedVisibility>(e).is_some_and(|v| v.get()) {
                continue;
            }
            let why = match shapes.fate(e) {
                Some(Ok(slot)) => match scene.missing(slot) {
                    Some(why) => why,
                    None => {
                        met += 1;
                        continue;
                    }
                },
                Some(Err(super::judge::HIDDEN | super::judge::ELSEWHERE)) => super::judge::ELSEWHERE,
                Some(Err(why)) => why,
                None => "a material no part of the scene takes",
            };
            let n = all.entry((kind.clone(), why)).or_default();
            n.all += 1;
            n.seen += usize::from(main.get::<ViewVisibility>(e).is_some_and(|v| v.get()));
            *n.names.entry(called(&main, e)).or_default() += 1;
        }
    }
    let lines: Vec<String> = all.iter().map(|((kind, why), n)| format!("{} {kind} ({} in view): {why} ({})", n.all, n.seen, most(&n.names))).collect();
    info!("path tracing: rays meet {met} meshes; left out: {}", if lines.is_empty() { "none".into() } else { lines.join("; ") });
}

/// The commonest names, for a line of the log.
fn most(names: &BTreeMap<String, usize>) -> String {
    let mut by: Vec<_> = names.iter().collect();
    by.sort_by_key(|(_, n)| std::cmp::Reverse(**n));
    by.iter().take(12).map(|(name, n)| format!("{n} {name}")).collect::<Vec<_>>().join(", ")
}

/// The reference an entity is drawn for, or the first name on the way up from it, or the entity.
fn called(main: &World, e: Entity) -> String {
    let mut at = Some(e);
    while let Some(up) = at {
        if let Some(nvf_play::RefVisual(id)) = main.get(up) {
            return format!("{id:08X}");
        }
        if let Some(name) = main.get::<Name>(up).filter(|n| !n.is_empty()) {
            return name.to_string();
        }
        at = main.get::<ChildOf>(up).map(ChildOf::parent);
    }
    e.to_string()
}

/// A material's type without its path: of an extended one the extension's.
fn short(name: &str) -> String {
    let own = name.trim_end_matches('>').rsplit(", ").next().unwrap_or(name);
    own.rsplit("::").next().unwrap_or(own).to_string()
}

/// One measurement at a time: two timestamps, resolved, copied, mapped.
struct Timer {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    period: f64,
    busy: Option<Arc<Mutex<Option<bool>>>>,
}

#[derive(Resource)]
pub(super) struct Stats {
    timer: Option<Timer>,
    extraction: Sum,
    preparation: Sum,
    recording: Sum,
    gpu: Sum,
    built: u64,
    vertices: u64,
    moved: u64,
    grown: u64,
    tops: u32,
    since: Instant,
}

pub(super) const AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_STATS";

impl Stats {
    pub(super) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Stats {
        let needs = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
        let timer = device.features().contains(needs).then(|| {
            let buffer = |usage| device.create_buffer(&wgpu::BufferDescriptor { label: Some("pt_scene_time"), size: 16, usage, mapped_at_creation: false });
            Timer {
                set: device.create_query_set(&wgpu::QuerySetDescriptor { label: Some("pt_scene_time"), ty: wgpu::QueryType::Timestamp, count: 2 }),
                resolve: buffer(wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC),
                read: buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST),
                period: f64::from(queue.get_timestamp_period()),
                busy: None,
            }
        });
        let zero = Sum::default();
        Stats { timer, extraction: zero, preparation: zero, recording: zero, gpu: zero, built: 0, vertices: 0, moved: 0, grown: 0, tops: 0, since: Instant::now() }
    }

    /// The frame's work in an encoder of its own, so that what wgpu does as the encoder ends (it looks
    /// at every instance there) is measured with it. `record` says whether there was any.
    pub(super) fn record(&mut self, device: &wgpu::Device, record: impl FnOnce(&mut wgpu::CommandEncoder) -> bool) -> Option<wgpu::CommandBuffer> {
        self.read();
        let began = Instant::now();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("pt_scene") });
        let timer = self.timer.as_ref().filter(|t| t.busy.is_none());
        if let Some(t) = timer {
            encoder.write_timestamp(&t.set, 0);
        }
        if !record(&mut encoder) {
            return None;
        }
        if let Some(t) = timer {
            encoder.write_timestamp(&t.set, 1);
            encoder.resolve_query_set(&t.set, 0..2, &t.resolve, 0);
            encoder.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, 16);
            let flag = Arc::new(Mutex::new(None));
            let (set, read) = (flag.clone(), t.read.clone());
            encoder.on_submitted_work_done(move || {
                read.slice(..).map_async(wgpu::MapMode::Read, move |r| *set.lock().unwrap_or_else(PoisonError::into_inner) = Some(r.is_ok()));
            });
            if let Some(t) = &mut self.timer {
                t.busy = Some(flag);
            }
        }
        let out = encoder.finish();
        self.recording.add(began.elapsed().as_secs_f64() * 1e3);
        Some(out)
    }

    fn read(&mut self) {
        let Some(t) = &mut self.timer else { return };
        let Some(ok) = t.busy.as_ref().and_then(|b| *b.lock().unwrap_or_else(PoisonError::into_inner)) else { return };
        t.busy = None;
        if !ok {
            return;
        }
        let ticks = t.read.slice(..).get_mapped_range().ok().map(|b| {
            let w = b.as_chunks::<8>().0;
            u64::from_le_bytes(w[1]).saturating_sub(u64::from_le_bytes(w[0]))
        });
        t.read.unmap();
        if let Some(ticks) = ticks {
            self.gpu.add(ticks as f64 * t.period / 1e6);
        }
    }

    pub(super) fn frame(&mut self, shapes: &Shapes, c: &Counts, sizes: impl FnOnce() -> [u64; 3]) {
        self.extraction.add(shapes.ms);
        self.preparation.add(c.ms);
        self.built += c.built as u64;
        self.vertices += u64::from(c.built_vertices);
        self.moved += u64::from(c.moved_vertices);
        self.grown += u64::from(c.grown_vertices);
        self.tops += u32::from(c.top);
        if self.since.elapsed() < EVERY {
            return;
        }
        let [triangles, kept, tables] = sizes();
        let mb = |b: u64| b as f64 / f64::from(1 << 20);
        info!("path tracing: {triangles} triangles in the structures; {:.1} MB of moved vertices, {:.1} MB of tables", mb(kept), mb(tables));
        info!(
            "path tracing: {} shapes ({} known entities), {} structures and {} skinned, {} patches of grass ({} vertices, {} grown), {} meshes waiting, {} left out; ms: extraction {}, preparation {}, recording {}, GPU builds {}; {} meshes of {} vertices built, {} vertices moved, the top level built {} times",
            c.shapes, shapes.known_entities(), c.structures, c.skinned, c.grass, c.grass_vertices, self.grown, c.waiting, c.barred, self.extraction, self.preparation, self.recording, self.gpu, self.built, self.vertices, self.moved, self.tops,
        );
        let timer = self.timer.take();
        let zero = Sum::default();
        *self = Stats { timer, extraction: zero, preparation: zero, recording: zero, gpu: zero, built: 0, vertices: 0, moved: 0, grown: 0, tops: 0, since: Instant::now() };
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_materials_kind_is_the_last_name_in_its_type() {
        assert_eq!(super::short("bevy_pbr::extended_material::ExtendedMaterial<bevy_pbr::StandardMaterial, nvforever::tree::LeafCards>>"), "LeafCards");
        assert_eq!(super::short("nvforever::water::WaterMaterial>"), "WaterMaterial");
    }
}
