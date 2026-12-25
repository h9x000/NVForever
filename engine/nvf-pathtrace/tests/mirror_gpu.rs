//! mirror.wgsl on the GPU, with the game's own library: what falls on water or glass, and what it
//! mirrors. `cargo test -p nvf-pathtrace --test mirror_gpu -- --ignored`.

#[path = "../examples/pt-check/gpu.rs"]
#[allow(dead_code)]
mod gpu;
#[path = "../examples/pt-check/scene.rs"]
#[allow(dead_code)]
mod scene;

use gpu::Gpu;
use nvf_pathtrace::layout::{bytes, Info, INFO_SKY};
use nvf_pathtrace::mirror::{frame_entries, frame_group, module, Clear, Mirror, GROUPS};
use nvf_pathtrace::trace::Frame;
use nvf_pathtrace::SceneLayouts;
use scene::{lamp, object, paint, Plan, Scene, Shape};
use std::f32::consts::PI;
use wgpu::util::DeviceExt;

/// What a level surface at each place gets, and what a mirror there shows along `dir`.
const KERNEL: &str = "
struct Ask { place: vec3<f32>, spare: f32, dir: vec3<f32>, spare_1: f32 }
struct Out { diffuse: vec3<f32>, on: f32, seen: vec3<f32>, distance: f32 }
@group(0) @binding(0) var<storage, read> asks: array<Ask>;
@group(0) @binding(1) var<storage, read_write> out: array<Out>;
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let ask = asks[id.x];
    let up = vec3(0.0, 1.0, 0.0);
    let lit = pt_mirror_lit(ask.place, up, up, up, vec3(1.0), 1.0, 0.0, 100.0);
    let seen = pt_mirror_seen(ask.place, up, normalize(ask.dir), false, 0.0, 100.0);
    out[id.x] = Out(lit.diffuse, f32(pt_mirror_on()), seen.light, seen.distance);
}";

fn entry(binding: u32, buffer: &wgpu::Buffer) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource: buffer.as_entire_binding() }
}

fn run(gpu: &Gpu, plan: &Plan, candidates: u32, asks: &[([f32; 3], [f32; 3])]) -> Vec<[f32; 8]> {
    run_of(gpu, plan, KERNEL, &Frame { candidates, ..Default::default() }, asks)
}

fn run_of(gpu: &Gpu, plan: &Plan, kernel: &str, frame: &Frame, asks: &[([f32; 3], [f32; 3])]) -> Vec<[f32; 8]> {
    run_over(gpu, plan, kernel, frame, None, asks)
}

/// `traced`: the diffuse light found on what is in the picture, one pixel of it.
fn run_over(gpu: &Gpu, plan: &Plan, kernel: &str, frame: &Frame, traced: Option<&wgpu::TextureView>, asks: &[([f32; 3], [f32; 3])]) -> Vec<[f32; 8]> {
    let Gpu { device, queue, .. } = gpu;
    let layouts = SceneLayouts::new(device);
    let mut scene = Scene::new(device, queue, &layouts, plan);
    let mut encoder = device.create_command_encoder(&Default::default());
    scene.place(device, queue, &mut encoder, 0.0);
    queue.submit([encoder.finish()]);
    let words: Vec<u32> = asks.iter().flat_map(|(p, d)| [p[0], p[1], p[2], 0.0, d[0], d[1], d[2], 0.0]).map(f32::to_bits).collect();
    let make = |usage, words: &[u32]| device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: &bytes(words), usage });
    let (given, frame) = (make(wgpu::BufferUsages::STORAGE, &words), make(wgpu::BufferUsages::UNIFORM, &frame.words()));
    let size = 32 * asks.len() as u64;
    let out = device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
    let back = device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let storage = |binding, read_only| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None }, count: None };
    let own = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[storage(0, true), storage(1, false)] });
    let of_frame = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &frame_entries(wgpu::ShaderStages::COMPUTE) });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&own), None, None, None, Some(&of_frame), Some(&layouts.scene), Some(&layouts.arrays)], immediate_size: 0 });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl((module() + kernel).into()) });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor { label: None, layout: Some(&layout), module: &shader, entry_point: Some("main"), compilation_options: Default::default(), cache: None });
    let own = device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &own, entries: &[entry(0, &given), entry(1, &out)] });
    let clear = Clear::new(device);
    let mut given = clear.given(&frame);
    given.signal[0] = traced.unwrap_or(given.signal[0]);
    let of_frame = frame_group(device, &of_frame, given);
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &own, &[]);
        for (at, group) in GROUPS.iter().zip([&of_frame, &scene.scene, &scene.arrays]) {
            pass.set_bind_group(*at, group, &[]);
        }
        pass.dispatch_workgroups(asks.len() as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&out, 0, &back, 0, size);
    queue.submit([encoder.finish()]);
    back.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let data = back.slice(..).get_mapped_range().unwrap();
    data.as_chunks::<32>().0.iter().map(|row| std::array::from_fn(|i| f32::from_le_bytes(row[4 * i..4 * i + 4].try_into().unwrap()))).collect()
}

/// common.wgsl's contact shade at the first number of each place.
const CONTACT: &str = "
struct Ask { place: vec3<f32>, spare: f32, dir: vec3<f32>, spare_1: f32 }
@group(0) @binding(0) var<storage, read> asks: array<Ask>;
@group(0) @binding(1) var<storage, read_write> out: array<array<f32, 8>>;
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    out[id.x][0] = pt_contact(asks[id.x].place.x);
}";

#[test]
#[ignore = "needs a GPU with ray queries"]
fn the_contact_shade_is_nothing_at_1_and_ends_at_its_reach() {
    let gpu = Gpu::open().unwrap();
    let plan = Plan { objects: vec![object(Shape::default().quad([0.0; 3], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]), paint([0.5; 3], 1.0))], lamps: vec![], info: Info::default(), sky: [[0.0; 3]; 6] };
    let ways = [0.0, 1.0, 35.0, 70.0, 1.0e6].map(|way| ([way, 0.0, 0.0], [0.0; 3]));
    let at = |contact, contact_reach| run_of(&gpu, &plan, CONTACT, &Frame { contact, contact_reach, ..Default::default() }, &ways).iter().map(|row| row[0]).collect::<Vec<_>>();
    // Bit for bit, and with no reach given.
    assert_eq!(at(0.0, 70.0), [1.0; 5]);
    assert_eq!(at(0.0, 0.0), [1.0; 5]);
    let (twice, none, most) = (at(1.0, 70.0), at(-1.0, 70.0), at(2.0, 70.0));
    assert_eq!((twice[0], none[0], most[0]), (0.0, 2.0, 0.0));
    assert!((twice[2] - 0.5).abs() < 1e-4 && (none[2] - 1.5).abs() < 1e-4 && most[2] < 1e-4, "{twice:?} {none:?} {most:?}");
    assert_eq!([&twice[3..], &none[3..], &most[3..]].concat(), [1.0; 6]);
}

#[test]
#[ignore = "needs a GPU with ray queries"]
fn water_and_glass_take_the_scenes_light_with_its_shadows() {
    let gpu = Gpu::open().unwrap();
    // Nothing in the stand-in is refused by the device.
    Mirror::new(&gpu.device, &gpu.queue).unwrap();

    // A lamp 100 up over the origin; a board 50 up from x = 20 on, which keeps its light from x = 100.
    let board = Shape::default().quad([20.0, 50.0, -500.0], [0.0, 0.0, 1000.0], [1000.0, 0.0, 0.0]).quad([20.0, 49.0, -500.0], [1000.0, 0.0, 0.0], [0.0, 0.0, 1000.0]);
    let plan = Plan { objects: vec![object(board.clone(), paint([0.5; 3], 1.0))], lamps: vec![lamp([0.0, 100.0, 0.0], [3.0; 3], 500.0, 1.0)], info: Info { ..Info::default() }, sky: [[0.0; 3]; 6] };
    let up = [0.0, 1.0, 0.0];
    let found = run(&gpu, &plan, 3, &[([0.0; 3], up), ([100.0, 0.0, 0.0], up), ([-100.0, 0.0, 0.0], [1.0, 0.4, 0.0])]);
    let u = 100.0f32 * 100.0 / (500.0 * 500.0);
    let straight = 3.0 * (1.0 - u * u).powi(2) * 0.22 / (u + 0.09) / PI;
    assert!((found[0][0] / (straight * 1.13) - 1.0).abs() < 0.02, "under the lamp: {:?}", found[0]);
    assert!(found[1][0] < 0.1 * straight, "behind the board: {:?}", found[1]);
    assert_eq!(found[0][3], 1.0);
    // Up past the board's edge nothing is met; the board's own lower side, unlit but for what bounces.
    assert_eq!(found[0][7], -1.0);
    assert!((found[1][7] - 49.0).abs() < 0.1 && found[1][4] < 0.1 * straight, "{:?}", found[1]);
    assert_eq!(run(&gpu, &plan, 0, &[([0.0; 3], up)])[0][3], 0.0, "a frame of zeros says there is no scene, one without bounces does not");

    // Under a white sky and a sun: a level mirror shows the sky; the board shades it from the sun.
    let info = Info { flags: INFO_SKY, sky_scale: 1.0, sun_to: [0.0, 1.0, 0.0], sun_cos: 0.9999, sun_light: [PI; 3], ..Info::default() };
    let plan = Plan { objects: vec![object(board, paint([0.5; 3], 1.0))], lamps: vec![], info, sky: [[1.0; 3]; 6] };
    let found = run(&gpu, &plan, 3, &[([0.0; 3], up), ([100.0, 0.0, 0.0], up)]);
    assert!((found[0][0] - 2.0).abs() < 0.05 && (found[0][4] - 1.0).abs() < 0.01, "{:?}", found[0]);
    assert!((found[1][0] - 1.0).abs() < 0.05 && found[1][4] < 0.6, "{:?}", found[1]);
}

/// A grey mark seen from above; behind it what `dir.x` says (below 0: the surface it is laid on, 0: nothing).
const MARK: &str = "
struct Ask { place: vec3<f32>, spare: f32, dir: vec3<f32>, spare_1: f32 }
@group(0) @binding(0) var<storage, read> asks: array<Ask>;
@group(0) @binding(1) var<storage, read_write> out: array<array<f32, 8>>;
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let ask = asks[id.x];
    let up = vec3(0.0, 1.0, 0.0);
    out[id.x][0] = pt_mirror_mark(vec2(0.5), ask.dir.x, ask.place, up, ask.place + 100.0 * up, vec4(vec3(0.5), 1.0), vec3(0.0), 1.0, 0.0).r;
}";

/// Plaster on a wall in the shade is as dark as the wall, however open the sky above it.
#[test]
#[ignore = "needs a GPU with ray queries"]
fn a_mark_takes_the_light_of_the_surface_under_it_and_its_own_only_where_there_is_none() {
    let gpu = Gpu::open().unwrap();
    let info = Info { flags: INFO_SKY, sky_scale: 1.0, ..Info::default() };
    let far = Shape::default().quad([0.0, -9000.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]);
    let plan = Plan { objects: vec![object(far, paint([0.5; 3], 1.0))], lamps: vec![], info, sky: [[1.0; 3]; 6] };
    let size = wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: nvf_pathtrace::trace::SIGNAL_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    // An eighth of the sky's light, as half floats.
    let shade: Vec<u8> = [0x3000u16, 0x3000, 0x3000, 0x3c00].iter().flat_map(|h| h.to_le_bytes()).collect();
    gpu.queue.write_texture(texture.as_image_copy(), &shade, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(8), rows_per_image: None }, size);
    let traced = texture.create_view(&Default::default());
    let frame = Frame { candidates: 3, size: [1, 1], ..Default::default() };
    let asks = [([0.0; 3], [-1.0, 0.0, 0.0]), ([0.0; 3], [0.0; 3])];
    let of = |frame: &Frame| run_over(&gpu, &plan, MARK, frame, Some(&traced), &asks).iter().map(|row| row[0]).collect::<Vec<_>>();
    let found = of(&frame);
    assert!((found[0] - 0.5 * 0.125).abs() < 1e-3, "on a surface: {found:?}");
    assert!((found[1] - 0.5).abs() < 0.03, "before nothing: {found:?}");
    // Light of another size than the frame's is none of it.
    let other = of(&Frame { size: [2, 2], ..frame });
    assert!((other[0] - 0.5).abs() < 0.03, "{other:?}");
}
