//! What the scene costs, for the log (test aid `NVF_PLAY_DEBUG_PATH_TRACING_STATS=1`) [design]: the
//! CPU time of the extraction, of the preparation and of recording the builds, and the GPU time of
//! the skinning and the builds, averaged over [`EVERY`] and with the largest.

use super::gather::Shapes;
use super::structures::Counts;
use bevy::prelude::*;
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

    pub(super) fn frame(&mut self, shapes: &Shapes, c: &Counts) {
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
        info!(
            "path tracing: {} shapes ({} known entities), {} structures and {} skinned, {} patches of grass ({} vertices, {} grown), {} meshes waiting, {} left out; ms: extraction {}, preparation {}, recording {}, GPU builds {}; {} meshes of {} vertices built, {} vertices moved, the top level built {} times",
            c.shapes, shapes.known_entities(), c.structures, c.skinned, c.grass, c.grass_vertices, self.grown, c.waiting, c.barred, self.extraction, self.preparation, self.recording, self.gpu, self.built, self.vertices, self.moved, self.tops,
        );
        let timer = self.timer.take();
        let zero = Sum::default();
        *self = Stats { timer, extraction: zero, preparation: zero, recording: zero, gpu: zero, built: 0, vertices: 0, moved: 0, grown: 0, tops: 0, since: Instant::now() };
    }
}
