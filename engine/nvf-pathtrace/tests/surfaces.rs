//! material.wgsl and light.wgsl run on the machine's GPU over a scene of one triangle, against the
//! numbers the raster rules give. Passes with a line of its own where there is no such GPU (CI).

use nvf_pathtrace::layout::{self, Geometry, Info, Instance, Lamp, Material, FLAG_ALPHA_TEST, FLAG_DISPLAY_COLORS, FLAG_FLIP_NORMAL_Y, FLAG_SPECULAR_MASK, FLAG_UNLIT, INFO_SKY, MATERIAL_TERRAIN, NONE};
use nvf_pathtrace::surface::{lamp_cone, lamp_falloff, EXTRA_GLOW, EXTRA_HEADER, read_look, FLAG_AUTHORED, LIGHT, MATERIAL};
use std::future::Future;

const HIT: &str = "struct PtHit { t: f32, instance: u32, primitive: u32, bary: vec2<f32>, front: bool, object_to_world: mat4x3<f32>, world_to_object: mat4x3<f32> }";
/// Every instance stands turned a quarter about x (its z up is the scene's y up, as the game's
/// models) and 100 along x, and is hit in the middle of its triangle from above.
const MAIN: &str = "@group(0) @binding(0) var<storage, read_write> out: array<vec4<f32>>;
@compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    var hit: PtHit;
    hit.instance = id.x;
    hit.bary = vec2<f32>(0.25, 0.25);
    hit.object_to_world = mat4x3<f32>(1.0, 0.0, 0.0, 0.0, 0.0, -1.0, 0.0, 1.0, 0.0, 100.0, 0.0, 0.0);
    hit.world_to_object = mat4x3<f32>(1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0, -100.0, 0.0, 0.0);
    let s = pt_surface(hit, vec3<f32>(0.0, -1.0, 0.0), 0.01);
    let at = 7u * id.x;
    out[at] = vec4<f32>(s.base, s.metallic);
    out[at + 1u] = vec4<f32>(s.ns, s.roughness);
    out[at + 2u] = vec4<f32>(s.ng, s.reflectance);
    out[at + 3u] = vec4<f32>(s.emissive, f32(pt_alpha_solid(id.x, 0u, hit.bary)));
    out[at + 4u] = vec4<f32>(s.position, pt_lamp_light(pt_lamps[0], s.position).x);
    out[at + 5u] = vec4<f32>(pt_miss(s.ns), pt_lamp_light(pt_lamps[1], s.position).x);
    out[at + 6u] = vec4<f32>(pt_glass(id.x, 0u, hit.bary), 0.0);
}";

const STRIDE: u32 = 18;

/// A look as nvf-assets surface_class.rs packs one: roughness 153 to 51, reflectance 128; metal 0 to
/// 230 from 64 up; the mask's mean 64, inverse spread 20, full weight; class 1, a gain of about 4.
const FIX: [f32; 4] = [1.5, 1.2, 1.1, (128 | 204 << 8 | 102 << 16) as f32];
const METAL: [f32; 4] = [(153 | 51 << 8 | 128 << 16) as f32, (230 << 8 | 64 << 16) as f32, (64 | 20 << 8 | 255 << 16) as f32, (1 | 70 << 16) as f32];

struct Case {
    row: Material,
    out: [[f32; 4]; 7],
}

fn near(got: [f32; 3], want: [f32; 3], what: &str) {
    assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 5e-3), "{what}: {got:?}, not {want:?}");
}

fn rgb(v: [f32; 4]) -> [f32; 3] {
    [v[0], v[1], v[2]]
}

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let wanted = nvf_pathtrace::FEATURES.difference(wgpu::Features::EXPERIMENTAL_RAY_QUERY);
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::VULKAN, ..wgpu::InstanceDescriptor::new_without_display_handle() });
    let adapters = wait(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    let adapter = adapters.into_iter().find(|a| a.features().contains(wanted) && a.get_info().device_type != wgpu::DeviceType::Cpu)?;
    wait(adapter.request_device(&wgpu::DeviceDescriptor { required_features: wanted, required_limits: adapter.limits(), ..Default::default() })).ok()
}

/// Ready at once where wgpu is native.
fn wait<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    loop {
        if let std::task::Poll::Ready(v) = future.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
            return v;
        }
        std::thread::yield_now();
    }
}

/// The vertices: a triangle in the xy plane, its normal z, tangent x; colour alpha 0.5, the second
/// coordinates and the tangent's length the landscape's opacities.
fn vertices() -> Vec<u32> {
    let mut out = Vec::new();
    for (x, y) in [(0.0f32, 0.0f32), (64.0, 0.0), (0.0, 64.0)] {
        let v = [x, y, 0.0, 0.0, 0.0, 1.0, x / 64.0, y / 64.0, 0.25, 0.0, 1.0, 0.0, 0.0, -1.0, 0.5, 0.5, 1.0, 0.5];
        out.extend(v.map(f32::to_bits));
    }
    out
}

fn run(rows: &[Material], extra: &[u32], info: Info, lamps: &[Lamp; 2], texels: &[[u8; 4]]) -> Option<Vec<Case>> {
    let (device, queue) = device()?;
    let text = layout::kernel(&[HIT, MATERIAL, LIGHT, MAIN]);
    // Nothing here is traced: without the structure, no experimental feature is asked for.
    let text = text.replace("enable wgpu_ray_query;", "").replace("@group(1) @binding(0) var pt_tlas: acceleration_structure;", "");
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(text.into()) });
    let entry = |binding, ty, count: Option<u32>| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: count.and_then(std::num::NonZeroU32::new) };
    let storage = |read_only| wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None };
    let texture = |view_dimension| wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension, multisampled: false };
    let sampler = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
    let group = |entries: &[_]| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries });
    let layouts = [
        group(&[entry(0, storage(false), None)]),
        group(&[
            entry(1, storage(true), None),
            entry(2, storage(true), None),
            entry(3, storage(true), None),
            entry(4, storage(true), None),
            entry(5, storage(true), None),
            entry(6, storage(true), None),
            entry(7, texture(wgpu::TextureViewDimension::Cube), None),
            entry(8, sampler, None),
        ]),
        group(&[
            entry(0, storage(true), Some(4)),
            entry(1, storage(true), Some(4)),
            entry(2, texture(wgpu::TextureViewDimension::D2), Some(16)),
            entry(3, sampler, Some(4)),
        ]),
    ];
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None,
        layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1]), Some(&layouts[2])], immediate_size: 0 })),
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let buffer = |words: &[u32]| {
        let b = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: words.len() as u64 * 4, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC, mapped_at_creation: false });
        queue.write_buffer(&b, 0, &layout::bytes(words));
        b
    };
    let image = |texel: &[u8], layers: u32| {
        let size = wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: layers };
        let t = device.create_texture(&wgpu::TextureDescriptor { label: None, size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, view_formats: &[] });
        queue.write_texture(t.as_image_copy(), texel, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: Some(1) }, size);
        let dimension = if layers == 6 { wgpu::TextureViewDimension::Cube } else { wgpu::TextureViewDimension::D2 };
        t.create_view(&wgpu::TextureViewDescriptor { dimension: Some(dimension), ..Default::default() })
    };
    let geometry = Geometry { vertex_slab: 0, index_slab: 0, first_vertex: 0, first_index: 0, stride: STRIDE, normal_at: 3, uv0_at: 6, uv1_at: 8, tangent_at: 10, color_at: 14, deformed_slab: NONE, deformed_first: 0 };
    let instances: Vec<u32> = (0..rows.len() as u32).flat_map(|material| Instance { geometry: 0, material, flags: if material == 16 { layout::FLAG_PANE } else { 0 }, shine: 0 }.words()).collect();
    let out = buffer(&vec![0; rows.len() * 28]);
    let tables = [
        buffer(&info.words()),
        buffer(&instances),
        buffer(&geometry.words()),
        buffer(&rows.iter().flat_map(Material::words).collect::<Vec<_>>()),
        buffer(&lamps.iter().flat_map(Lamp::words).collect::<Vec<_>>()),
        buffer(extra),
    ];
    let (vertices, indices) = (buffer(&vertices()), buffer(&[0, 1, 2]));
    // The cube's faces: +x -x +y -y +z -z, each of its own brightness.
    let sky = image(&[10u8, 20, 30, 40, 50, 60].map(|v| [v, v, v, 255]).concat(), 6);
    let views: Vec<_> = texels.iter().map(|t| image(t, 1)).collect();
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
    let bind = |layout, entries: &[_]| device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries });
    let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
    let mut scene: Vec<_> = tables.iter().enumerate().map(|(k, b)| wgpu::BindGroupEntry { binding: k as u32 + 1, resource: b.as_entire_binding() }).collect();
    scene.push(entry(7, wgpu::BindingResource::TextureView(&sky)));
    scene.push(entry(8, wgpu::BindingResource::Sampler(&sampler)));
    let groups = [
        bind(&layouts[0], &[entry(0, out.as_entire_binding())]),
        bind(&layouts[1], &scene),
        bind(
            &layouts[2],
            &[
                entry(0, wgpu::BindingResource::BufferArray(&[vertices.as_entire_buffer_binding()])),
                entry(1, wgpu::BindingResource::BufferArray(&[indices.as_entire_buffer_binding()])),
                entry(2, wgpu::BindingResource::TextureViewArray(&views.iter().collect::<Vec<_>>())),
                entry(3, wgpu::BindingResource::SamplerArray(&[&sampler])),
            ],
        ),
    ];
    let read = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: out.size(), usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        for (k, g) in groups.iter().enumerate() {
            pass.set_bind_group(k as u32, g, &[]);
        }
        pass.dispatch_workgroups(rows.len() as u32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&out, 0, &read, 0, out.size());
    queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |r| r.expect("the results are read"));
    device.poll(wgpu::PollType::wait_indefinitely()).expect("the GPU is done");
    let bytes = read.slice(..).get_mapped_range().expect("mapped").to_vec();
    let floats: Vec<f32> = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    Some(rows.iter().zip(floats.as_chunks::<28>().0).map(|(&row, f)| Case { row, out: std::array::from_fn(|k| std::array::from_fn(|c| f[4 * k + c])) }).collect())
}

/// The sRGB curve.
fn linear(x: f32) -> f32 {
    if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
}

#[test]
fn surfaces_and_lights_are_what_the_raster_makes_of_them() {
    // Slots: 0 a colour with alpha 0.4; 1 a normal map tilted along +u, its alpha (the mask) 0.2;
    // 2 a glow; 3 an ORM; 4 another colour; 5 the tilt along +v as a two-channel map reads.
    let texels = [[128, 64, 255, 102], [204, 128, 230, 51], [255, 128, 0, 255], [255, 128, 255, 255], [0, 255, 0, 255], [128, 204, 0, 255]];
    let plain = Material { base: [1.0; 4], roughness: 0.4, reflectance: 0.5, ..Material::default() };
    let block = EXTRA_HEADER as u32;
    let rows = [
        // 0: the texture x the vertex colour (0.5, 0.5, 1).
        Material { base_tex: 0, flags: FLAG_ALPHA_TEST, cutoff: 0.3, ..plain },
        // 1: display vertex colours, the cut below the alpha 0.4 x 0.5.
        Material { base_tex: 0, flags: FLAG_ALPHA_TEST | FLAG_DISPLAY_COLORS, cutoff: 0.19, ..plain },
        // 2: a normal map, its alpha the mask, on a surface without a class.
        Material { normal_tex: 1, flags: FLAG_SPECULAR_MASK, ..plain },
        // 3: emission x glow x colour x the scale 2.
        Material { glow_tex: 2, emissive: [1.0, 1.0, 1.0], ..plain },
        // 4: an unlit surface without emission is its colour.
        Material { flags: FLAG_UNLIT, base: [0.5, 1.0, 0.25, 1.0], ..plain },
        // 5: authored: roughness x G, metal x B, the metal's colour lifted.
        Material { orm_tex: 3, flags: FLAG_AUTHORED, metallic: 1.0, spare: [12.0, 0.0, 0.0, 0.0, 0.0, 0.0], base: [0.2, 0.1, 0.05, 1.0], ..plain },
        // 6: the landscape: base white, layer 0 of slot 0 at 0.5 (the colour's alpha), layer 1 of slot
        // 4 at 0.25 (the second coordinates).
        Material { kind: MATERIAL_TERRAIN, extra: block, ..plain },
        // 7: a two-channel normal map with y flipped; the mesh's tangent is left-handed.
        Material { normal_tex: 5, flags: FLAG_FLIP_NORMAL_Y, ..plain },
        // 8: a class of metal, its mask the normal map's alpha.
        Material { normal_tex: 1, flags: FLAG_SPECULAR_MASK, look: METAL, base: [0.2, 0.2, 0.1, 1.0], ..plain },
        // 9: the same class with the environment map's mask, slot 1's red, and a strong colour.
        Material { normal_tex: 1, flags: FLAG_SPECULAR_MASK, look: [METAL[0], METAL[1], METAL[2], METAL[3] + 256.0], spare: [0.0, 0.0, 0.0, 0.0, 2.0, 0.0], base: [0.4, 0.1, 0.05, 1.0], ..plain },
        // 10: a class's texture corrected: factors 1.5, 1.2 and 1.1, a mean of 0.25, saturation 0.8, contrast 0.8.
        Material { look: [METAL[0], 0.0, METAL[2], 1.0], albedo: FIX, base: [0.2, 0.1, 0.05, 1.0], ..plain },
        // 11: relief of strength 1.07 from an even colour and a tilted normal map.
        Material { base_tex: 0, normal_tex: 1, flags: FLAG_SPECULAR_MASK, look: [METAL[0], 0.0, METAL[2], (1 | (8 << 1 | 7 << 5) << 8) as f32], ..plain },
        // 12: an authored set on a shape that still names a class: the set wins.
        Material { orm_tex: 3, flags: FLAG_AUTHORED, look: METAL, metallic: 1.0, ..plain },
        // 13: a coat that levels 4/7 of the same normal map.
        Material { base_tex: 0, normal_tex: 1, flags: FLAG_SPECULAR_MASK, look: [METAL[0], 0.0, METAL[2], (1 | (4 << 5) << 8) as f32], ..plain },
        // 14: a clean pane, 15: a brown bottle, 16 and 17: glass its texture draws nearly solid, 16 in a window,
        // 18: a textured one. All with a cut no alpha reaches; row 1 is at its cut and so solid.
        Material { base: [1.0, 1.0, 1.0, 0.04], cutoff: 2.0, ..plain },
        Material { base: [0.2, 0.1, 0.05, 1.0], cutoff: 2.0, ..plain },
        Material { base: [0.5, 0.5, 0.25, 1.9], cutoff: 2.0, ..plain },
        Material { base: [0.5, 0.5, 0.25, 1.9], cutoff: 2.0, ..plain },
        Material { base_tex: 0, cutoff: 2.0, ..plain },
        // 19: rock, darker than its mean of 0.25: a contrast of 1.6 deepens its cracks.
        Material { look: [METAL[0], 0.0, METAL[2], 1.0], albedo: [1.0, 1.0, 1.0, (128 | 255 << 8 | 204 << 16) as f32], base: [0.2, 0.1, 0.05, 1.0], ..plain },
    ];
    let mut extra = vec![0; EXTRA_HEADER];
    extra[0] = 2f32.to_bits();
    extra.extend([2, 256f32.to_bits(), 0, NONE, 4, NONE]);
    extra.extend([NONE; 8]);
    let point = Lamp { position: [116.0, 100.0, -16.0], range: 400.0, light: [3.0; 3], radius: 4.0, direction: [0.0, -1.0, 0.0], cos_outer: -2.0, cos_inner: 1.0, flags: 0, id: 1 };
    // The surface lies 0.6 off the axis of this one: cosine 0.8.
    let spot = Lamp { direction: [0.6, -0.8, 0.0], cos_outer: 0.7, cos_inner: 0.9, ..point };
    let info = Info { flags: INFO_SKY, sky_scale: 0.5, ..Info::default() };
    let Some(cases) = run(&rows, &extra, info, &[point, spot], &texels) else {
        println!("no GPU here has the binding arrays: nothing checked");
        return;
    };
    let texel = [128.0 / 255.0, 64.0 / 255.0, 1.0f32];
    let tint = [0.5, 0.5, 1.0f32];
    let times = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] { std::array::from_fn(|k| a[k] * b[k]) };

    near(rgb(cases[0].out[0]), times(texel, tint), "texture x vertex colour");
    near(rgb(cases[0].out[2]), [0.0, 1.0, 0.0], "the triangle's normal");
    near(rgb(cases[0].out[1]), [0.0, 1.0, 0.0], "the vertices' normal");
    near(rgb(cases[0].out[4]), [116.0, 0.0, -16.0], "the place");
    assert_eq!(cases[0].out[3][3], 0.0, "0.2 is under the cut 0.3");
    near(rgb(cases[1].out[0]), times(texel, tint.map(linear)), "display vertex colours");
    assert_eq!(cases[1].out[3][3], 1.0);

    let c = &cases[2];
    let n = [204.0 / 255.0 * 2.0 - 1.0, 128.0 / 255.0 * 2.0 - 1.0, 230.0 / 255.0 * 2.0 - 1.0f32];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    // Tangent +x stays, z up is the scene's y; the left-handed bitangent -y is the scene's +z.
    near(rgb(c.out[1]), [n[0] / l, n[2] / l, n[1] / l], "the normal map");
    let gain = 1.0 + 0.5 * 16.0 / 15.0;
    let (x, y, z) = (n[0] * gain, n[1] * gain, n[2]);
    let m = (x * x + y * y + z * z).sqrt();
    near(rgb(cases[11].out[1]), [x / m, z / m, y / m], "relief: the map's slopes deepened, none from an even colour");
    let (x, y) = (n[0] * 3.0 / 7.0, n[1] * 3.0 / 7.0);
    let m = (x * x + y * y + z * z).sqrt();
    near(rgb(cases[13].out[1]), [x / m, z / m, y / m], "a coat levels the map's slopes");
    let mask = 51.0f32 / 255.0;
    near([c.out[1][3], c.out[2][3], 0.0], [0.4, 0.5 * mask * 0.5, 0.0], "the mask scales the reflectance");
    for (case, mask) in [(8, mask), (9, 204.0 / 255.0)] {
        let c = &cases[case];
        let look = read_look(METAL, mask);
        near([c.out[1][3], c.out[2][3], c.out[0][3]], [look[0], look[1], look[2]], "a class's roughness, reflectance and metal");
    }
    let (dark, look) = (times([0.2, 0.2, 0.1], tint), read_look(METAL, mask));
    near(rgb(cases[8].out[0]), dark.map(|v| v + (v * look[3].min(10.0) - v) * look[2]), "and its colour's gain");
    near(rgb(cases[9].out[0]), times([0.4, 0.1, 0.05], tint), "a coloured texel is not bare metal");
    let before = times([0.2, 0.1, 0.05], tint);
    let l = 0.2126 * before[0] + 0.7152 * before[1] + 0.0722 * before[2];
    let part = 204.0 / 255.0;
    let lift = (l / 0.25f32 / (128.0f32 / 127.5).powi(2)).powf(part - 1.0).clamp(0.6, 1.6);
    near(rgb(cases[10].out[0]), std::array::from_fn(|i| (l + (before[i] - l) * part) * lift * FIX[i]), "a texture's correction");
    let crack = (l / 0.25f32 / (128.0f32 / 127.5).powi(2)).powf(0.6);
    near(rgb(cases[19].out[0]), before.map(|v| v * crack), "a crack deepened");
    near([cases[12].out[1][3], cases[12].out[2][3], 0.0], [0.4 * 128.0 / 255.0, 0.5, 0.0], "an authored set's own numbers");
    near([cases[6].out[1][3], cases[6].out[2][3], 0.0], [0.4, 0.5, 0.0], "the landscape as its material says");

    near(rgb(cases[3].out[3]), times([2.0, 2.0 * 128.0 / 255.0, 0.0], tint), "emission");
    near(rgb(cases[4].out[3]), times([0.5, 1.0, 0.25], tint), "an unlit colour");
    let c = &cases[5];
    near([c.out[1][3], c.out[0][3], 0.0], [0.4 * 128.0 / 255.0, 1.0, 0.0], "roughness and metal");
    let dark = times([0.2, 0.1, 0.05], tint);
    near(rgb(c.out[0]), dark.map(|v| v * 10.0), "a metal lifted until its brightest channel is 1");
    let ground: [f32; 3] = std::array::from_fn(|k| ((1.0 * 0.5 + texel[k] * 0.5) * 0.75 + [0.0, 1.0, 0.0][k] * 0.25) * tint[k]);
    near(rgb(cases[6].out[0]), ground, "the landscape's layers, one over another");
    let y: f32 = 204.0 / 255.0 * 2.0 - 1.0;
    // +v flipped is -v; -v along the left-handed bitangent -y is +y, the scene's -z.
    near(rgb(cases[7].out[1]), [0.0, (1.0 - y * y).sqrt(), -y], "a two-channel map");

    // The vertices' alpha halves the row's, and their colour is (0.5, 0.5, 1).
    let through = |a: f32, c: [f32; 3]| c.map(|v| (1.0 - a).clamp(0.35, 0.92) * (1.0 + (v / c[0].max(c[1]).max(c[2]) - 1.0) * (2.0 * a).min(1.0)));
    assert!(cases[1].out[6][0] < 0.0, "solid: {:?}", cases[1].out[6]);
    near(rgb(cases[18].out[6]), through(0.2, times(texel, tint)), "the texture's alpha and colour");
    near(rgb(cases[14].out[6]), through(0.02, tint), "a clean pane keeps what it reflects");
    assert!(cases[14].out[6][2] > 0.9, "and no more");
    near(rgb(cases[15].out[6]), through(0.5, times([0.2, 0.1, 0.05], tint)), "a coloured bottle tints");
    near(rgb(cases[16].out[6]), through(0.95 * 0.35, times([0.5, 0.5, 0.25], tint)), "a dirty window darkens no room");
    near(rgb(cases[17].out[6]), through(0.95, times([0.5, 0.5, 0.25], tint)), "never a black shadow");

    for c in &cases {
        let d2 = 100.0f32 * 100.0;
        assert!((c.out[4][3] - 3.0 * lamp_falloff(d2, 400.0)).abs() < 1e-3, "{:?}", c.row);
        assert!((c.out[5][3] - 3.0 * lamp_falloff(d2, 400.0) * lamp_cone(0.8, 0.9, 0.7)).abs() < 1e-3, "{:?}", c.row);
    }
    // Straight up is the +y face; the scene's -z is the cube's +z.
    near(rgb(cases[0].out[5]), [0.5 * 30.0 / 255.0; 3], "the sky overhead");
    near(rgb(cases[7].out[5]), [0.5 * if y > (1.0 - y * y).sqrt() { 50.0 } else { 30.0 } / 255.0; 3], "the sky's face");
}

/// The Strip's yellow signs and windows, a little green in the game's files, lit whole streets olive.
#[test]
fn a_yellow_glow_lights_golden_and_a_neon_tube_in_its_gas_colour() {
    // The vertices' colour is taken out again.
    let glow = |c: [f32; 3]| Material { flags: FLAG_UNLIT, base: [2.0 * c[0], 2.0 * c[1], c[2], 1.0], roughness: 0.4, reflectance: 0.5, ..Material::default() };
    let shown = [[0.9, 1.0, 0.5], [1.0, 0.7, 0.4], [1.0, 1.0, 1.0], [0.1, 1.0, 0.2], [1.0, 0.3, 0.2], [0.3, 0.6, 1.0]];
    let mut extra = vec![0; EXTRA_HEADER];
    extra[EXTRA_GLOW] = 1f32.to_bits();
    extra.extend([NONE; 14]);
    let lamp = Lamp { position: [0.0; 3], range: 1.0, light: [0.0; 3], radius: 1.0, direction: [0.0, -1.0, 0.0], cos_outer: -2.0, cos_inner: 1.0, flags: 0, id: 1 };
    let Some(cases) = run(&shown.map(glow), &extra, Info::default(), &[lamp; 2], &[[255; 4]; 6]) else {
        println!("no GPU here has the binding arrays: nothing checked");
        return;
    };
    let light: Vec<[f32; 3]> = cases.iter().map(|c| rgb(c.out[3])).collect();
    near(light[0], [1.0, 0.7616, 0.5], "a greenish yellow");
    let [r, g, b] = light[1];
    assert!(r > g && g > b && (0.4..=0.7).contains(&(g / r)), "an orange window stays orange: {r} {g} {b}");
    near(light[2], [1.0; 3], "white");
    for (k, name) in [(3, "green"), (4, "red"), (5, "blue")] {
        near(light[k], shown[k].map(|v| v * v * v), name);
    }
}
