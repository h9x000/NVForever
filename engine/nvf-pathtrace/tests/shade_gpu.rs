//! The lift of a room's dark places on the GPU, from the light cache's cells to what the trace reads.
//! `cargo test -p nvf-pathtrace --test shade_gpu -- --ignored`.

#[path = "../examples/pt-check/gpu.rs"]
#[allow(dead_code)]
mod gpu;

use gpu::Gpu;
use nvf_pathtrace::layout::bytes;
use nvf_pathtrace::trace::{resolve_text, settle_text, Frame, FRAME_CACHE, FRAME_FRESH};
use wgpu::util::DeviceExt;

/// cache.wgsl's `PT_CACHE_CELLS`, the words of a cell and of its samples; shade.wgsl's words.
const CELLS: u64 = 1 << 20;
const CELL: usize = 7;
const SAMPLE: u64 = 6;
const SUMS: u64 = 5;
const KEPT: u64 = 5;
/// frame.rs's `ROOM_SHADOWS` and `ROOM_DAYLIGHT`, and the most a few cells may change the picture.
const STOPS: f32 = 4.0;
const DAY: f32 = 0.003;
const SEEN: f32 = 1.02;

/// A cell in the dark, and one the sun shines on: their light as halves, and its brightness.
const DARK: [u32; 2] = [0x2000_2000, 0x2000];
const SUNLIT: [u32; 2] = [0x3c00_3c00, 0x3c00];
const REST: f32 = 0.0078125;

struct Room {
    gpu: Gpu,
    kernels: Vec<(wgpu::ComputePipeline, wgpu::BindGroup, u32)>,
    frame: wgpu::Buffer,
    cells: wgpu::Buffer,
    kept: wgpu::Buffer,
    number: u32,
}

impl Room {
    fn new() -> Room {
        let gpu = Gpu::open().unwrap();
        let device = &gpu.device;
        let make = |words: u64, usage| device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 4 * words, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let frame = make(Frame::default().words().len() as u64, wgpu::BufferUsages::UNIFORM);
        let (samples, sums) = (make(SAMPLE * CELLS, wgpu::BufferUsages::STORAGE), make(SUMS, wgpu::BufferUsages::STORAGE));
        let cells = make(CELL as u64 * CELLS, wgpu::BufferUsages::STORAGE);
        let kept = make(KEPT, wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let kernel = |text: String, name, buffers: &[&wgpu::Buffer], groups| {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(name), source: wgpu::ShaderSource::Wgsl(text.into()) });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: Some(name), layout: None, module: &module, entry_point: Some(name), compilation_options: Default::default(), cache: None });
            let entries: Vec<_> = buffers.iter().zip(0..).map(|(b, binding)| wgpu::BindGroupEntry { binding, resource: b.as_entire_binding() }).collect();
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some(name), layout: &pipeline.get_bind_group_layout(0), entries: &entries });
            (pipeline, group, groups)
        };
        let kernels = vec![
            kernel(resolve_text(), "pt_cache_resolve", &[&frame, &samples, &cells, &sums], (CELLS / 64) as u32),
            kernel(settle_text(), "pt_shade_settle", &[&frame, &sums, &kept], 1),
        ];
        Room { kernels, frame, cells, kept, number: 0, gpu }
    }

    /// A frame at 60 a second in a room of so many cells, the first `sunlit` of them in the sun.
    fn frame(&mut self, of: usize, sunlit: usize) {
        self.frame_of(of, sunlit, 0);
    }

    /// `rare` of the sunlit had a single sample so far.
    fn frame_of(&mut self, of: usize, sunlit: usize, rare: usize) {
        let flags = FRAME_CACHE | if self.number == 0 { FRAME_FRESH } else { 0 };
        let frame = Frame { frame: self.number, flags, shade_rate: 1.0 - (-1.0f32 / 180.0).exp(), shade_fill: 0.001, shade_lift: STOPS, shade_dark: 0.03, shade_day: DAY, shade_by_day: 0.33, ..Default::default() };
        self.number += 1;
        let words: Vec<u32> = (0..of).flat_map(|i| {
            let [rg, b] = if i < sunlit { SUNLIT } else { DARK };
            [i as u32 + 1, rg, b | 40 << 24, if i < rare { 1 } else { 128 }, 0, 0, REST.to_bits()]
        }).collect();
        let Gpu { device, queue, .. } = &self.gpu;
        queue.write_buffer(&self.frame, 0, &bytes(&frame.words()));
        queue.write_buffer(&self.cells, 0, &bytes(&words));
        let mut encoder = device.create_command_encoder(&Default::default());
        for (pipeline, group, groups) in &self.kernels {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(*groups, 1, 1);
        }
        queue.submit([encoder.finish()]);
    }

    /// The share of the stops the dark is raised by.
    fn raise(&self) -> f32 {
        let Gpu { device, queue, .. } = &self.gpu;
        let back = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: &[0; 4 * KEPT as usize], usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_buffer_to_buffer(&self.kept, 0, &back, 0, 4 * KEPT);
        queue.submit([encoder.finish()]);
        back.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = back.slice(..).get_mapped_range().unwrap();
        f32::from_le_bytes(data[12..16].try_into().unwrap())
    }
}

/// The saloon's hallway: a dark place that a few sunlit cells of the room next door come into and leave. With the mean of
/// their light in place of their share, one in 500 took the raise from 1 to 0.67, and the picture breathed.
#[test]
#[ignore = "needs a GPU with ray queries"]
fn a_few_cells_that_come_and_go_do_not_move_the_lift() {
    for of in [600, 2000, 8000] {
        // About each share, the steepest place of the curve among them.
        for share in [0.0, 0.002, 0.003, 0.005, 0.008, 0.03, 0.1] {
            let mut room = Room::new();
            let sunlit = (of as f32 * share) as usize;
            let mut seen = Vec::new();
            for i in 0..1200 {
                // 0 to 4 cells more, another number each third of a second.
                room.frame(of, sunlit + (i / 20) * 7 % 5);
                if i >= 480 && i % 20 == 0 {
                    seen.push(room.raise());
                }
            }
            let (low, high) = seen.iter().fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
            println!("{of} cells, {sunlit} sunlit: raise {low:.4} to {high:.4}");
            assert!((STOPS * (high - low)).exp2() < SEEN, "{of} cells, {sunlit} sunlit: {low} to {high}");
        }
    }
}

/// Into a room where the sun falls in, or once it does: the lift follows, and then rests.
#[test]
#[ignore = "needs a GPU with ray queries"]
fn another_daylight_moves_the_lift_once() {
    let mut room = Room::new();
    let mut after = |sunlit, frames| {
        (0..frames).for_each(|_| room.frame(2000, sunlit));
        room.raise()
    };
    let dark = after(0, 480);
    let on_the_way = after(600, 180);
    let (lit, still) = (after(600, 1200), after(600, 300));
    println!("dark {dark}, on the way {on_the_way}, lit {lit}");
    assert!(dark > 0.99 && on_the_way < 0.7 && on_the_way > lit + 0.05, "{dark} {on_the_way} {lit}");
    assert!((lit - 0.35).abs() < 0.03, "{lit}");
    assert_eq!(lit, still);
}

/// Paths seldom come to a daylit room next door, so its cells have their samples one after another, for a quarter of a
/// minute; the hallway is lifted as it stays, not less with each of them.
#[test]
#[ignore = "needs a GPU with ray queries"]
fn cells_that_ripen_slowly_do_not_move_the_lift() {
    let mut room = Room::new();
    let mut seen = Vec::new();
    for i in 0..1200usize {
        room.frame_of(2000, 24, 24usize.saturating_sub(i / 40));
        if i >= 240 && i % 40 == 0 {
            seen.push(room.raise());
        }
    }
    let (low, high) = seen.iter().fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
    println!("cells that ripen: raise {low:.4} to {high:.4}");
    assert!((STOPS * (high - low)).exp2() < SEEN, "{low} to {high}");
}
