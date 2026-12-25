use super::*;

fn module() -> naga::Module {
    naga::front::wgsl::parse_str(GUIDES).unwrap_or_else(|e| panic!("{}", e.emit_to_string(GUIDES)))
}

#[test]
fn the_kernels_are_valid_wgsl_and_the_uniform_is_as_long_as_its_struct() {
    let module = module();
    naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty()).validate(&module).unwrap_or_else(|e| panic!("{e:?}"));
    let found = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("Guide")).map(|(_, t)| &t.inner);
    assert!(matches!(found, Some(naga::TypeInner::Struct { span, .. }) if *span as usize == UNIFORM_WORDS * 4), "{found:?}");
}

#[test]
fn a_ray_is_one_unit_along_the_view_axis_and_turns_with_the_view() {
    // An infinite reversed perspective's inverse: f = 2, aspect 2, near 5.
    let view_from_clip = [[1.0, 0.0, 0.0, 0.0], [0.0, 0.5, 0.0, 0.0], [0.0, 0.0, 0.0, 0.2], [0.0, 0.0, -1.0, 0.0]];
    let still = Rays::new([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], view_from_clip, 5.0);
    assert_eq!(still, Rays { base: [0.0, 0.0, -1.0], x: [1.0, 0.0, 0.0], y: [0.0, 0.5, 0.0], near: 5.0 });
    // Looking along +x with z up, as the game's world: right is -y, up z, back -x.
    let turned = Rays::new([[0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [-1.0, 0.0, 0.0]], view_from_clip, 5.0);
    assert_eq!((turned.base, turned.x, turned.y), ([1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 0.5]));
}

/// The split sum by numbers: GGX's directional albedo for `f0`, half-vector sampling.
fn directional_albedo(f0: f32, roughness: f32, v: f32) -> f32 {
    let a2 = (roughness * roughness).powi(2).max(1e-6);
    let view = [(1.0 - v * v).max(0.0).sqrt(), 0.0, v];
    let n = 256;
    let mut sum = 0.0f64;
    for i in 0..n {
        for j in 0..n {
            let (u1, u2) = ((i as f32 + 0.5) / n as f32, (j as f32 + 0.5) / n as f32);
            let cos = ((1.0 - u1) / (1.0 + (a2 - 1.0) * u1)).sqrt();
            let sin = (1.0 - cos * cos).max(0.0).sqrt();
            let phi = std::f32::consts::TAU * u2;
            let h = [sin * phi.cos(), sin * phi.sin(), cos];
            let vh = (view[0] * h[0] + view[2] * h[2]).max(0.0);
            let l = 2.0 * vh * h[2] - view[2];
            if l <= 0.0 || vh <= 0.0 {
                continue;
            }
            let g = 2.0 * l * v / (v * (a2 + (1.0 - a2) * l * l).sqrt() + l * (a2 + (1.0 - a2) * v * v).sqrt());
            let f = f0 + (1.0 - f0) * (1.0 - vh).powi(5);
            sum += f64::from(f * g * vh / (v * h[2]));
        }
    }
    (sum / f64::from(n * n)) as f32
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        match future.as_mut().poll(&mut context) {
            std::task::Poll::Ready(out) => return out,
            std::task::Poll::Pending => std::thread::yield_now(),
        }
    }
}

/// A plain device, no ray tracing asked for: what the guides need. `None` on a machine with no
/// Vulkan adapter, where the picture tests say nothing.
fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: wgpu::Backends::VULKAN, ..wgpu::InstanceDescriptor::new_without_display_handle() });
    let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })).ok()?;
    block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

fn upload(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat, width: u32, texels: &[u8]) -> wgpu::TextureView {
    let size = wgpu::Extent3d { width, height: 1, depth_or_array_layers: 1 };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let row = texels.len() as u32;
    queue.write_texture(texture.as_image_copy(), texels, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None }, size);
    texture.create_view(&Default::default())
}

fn half(value: f32) -> [u8; 2] {
    // Enough of a conversion for the tests' powers of two and small sums of them.
    let bits = value.to_bits();
    if value == 0.0 {
        return [0, 0];
    }
    let sign = (bits >> 16) & 0x8000;
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    ((sign | (exponent as u32) << 10 | (bits >> 13) & 0x3ff) as u16).to_le_bytes()
}

fn from_half(bytes: [u8; 2]) -> f32 {
    let h = u32::from(u16::from_le_bytes(bytes));
    let (sign, exponent, mantissa) = (h >> 15, (h >> 10) & 31, h & 0x3ff);
    let magnitude = if exponent == 0 { mantissa as f32 * 2f32.powi(-24) } else { (1.0 + mantissa as f32 / 1024.0) * 2f32.powi(exponent as i32 - 15) };
    if sign == 1 { -magnitude } else { magnitude }
}

/// One row of a guide as floats, `channels` a texel.
fn read(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<Vec<f32>> {
    let half_floats = texture.format() == COLOR_FORMAT;
    let texel = if half_floats { 8 } else { 4 };
    let buffer = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 256, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256), rows_per_image: None } },
        wgpu::Extent3d { width: texture.width(), height: 1, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    buffer.map_async(wgpu::MapMode::Read, .., |r| r.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = buffer.get_mapped_range(..).unwrap();
    (0..texture.width() as usize)
        .map(|i| {
            let t = &bytes[i * texel..(i + 1) * texel];
            if half_floats { t.chunks(2).map(|c| from_half([c[0], c[1]])).collect() } else { vec![f32::from_le_bytes([t[0], t[1], t[2], t[3]])] }
        })
        .collect()
}

fn close(got: &[f32], want: &[f32], within: f32) {
    assert!(got.len() >= want.len() && got.iter().zip(want).all(|(g, w)| (g - w).abs() <= within), "{got:?}, want {want:?}");
}

/// Rays that all point down -z, so that a surface facing +z is seen head on.
const STRAIGHT: Rays = Rays { base: [0.0, 0.0, -1.0], x: [0.0; 3], y: [0.0; 3], near: 4.0 };

#[test]
fn the_guides_hold_the_surfaces_values_and_the_skys_stand_ins() {
    let Some((device, queue)) = device() else { return };
    // Texels: sky; a rough dielectric facing the eye, hit at 32; a red metal of another kind, without a
    // specular ray.
    let rgb10 = |r: u32, g: u32, b: u32| (r | g << 10 | b << 20).to_le_bytes();
    // Octahedral (0.5, 0.5) is +z; 512 / 1023 is within 0.0005 of it.
    let s0: Vec<u8> = [rgb10(0, 0, 0), rgb10(512, 512, 512), rgb10(512, 512, 256)].concat();
    let s1 = [[0, 0, 0, 0], [128, 255, 0, 255], [128, 255, 0, 170]].concat();
    let s2 = [[9, 9, 9, 0], [188, 188, 188, 0], [255, 0, 0, 255]].concat();
    let signal: Vec<u8> = [0.0, 0.0, 0.0, 7.0, 0.0, 0.0, 0.0, 32.0, 0.0, 0.0, 0.0, 0.0].into_iter().flat_map(half).collect();
    use wgpu::TextureFormat as F;
    let views = [upload(&device, &queue, F::Rgb10a2Unorm, 3, &s0), upload(&device, &queue, F::Rgba8Unorm, 3, &s1), upload(&device, &queue, F::Rgba8UnormSrgb, 3, &s2), upload(&device, &queue, F::Rgba16Float, 3, &signal)];
    let kernel = Kernel::new(&device).unwrap();
    let out = Textures::new(&device, [3, 1]);
    let run = |specular| {
        let mut encoder = device.create_command_encoder(&Default::default());
        kernel.record(&device, &mut encoder, &Source::Surfaces { surface_0: &views[0], surface_1: &views[1], surface_2: &views[2], specular }, &STRAIGHT, &out);
        queue.submit([encoder.finish()]);
    };
    run(Some(&views[3]));
    let [diffuse, specular, normal, hit] = [&out.diffuse_albedo, &out.specular_albedo, &out.normal_roughness, &out.specular_hit_distance].map(|t| read(&device, &queue, t));
    close(&diffuse[0], &[0.5, 0.5, 0.5], 0.0);
    close(&specular[0], &[0.0, 0.0, 0.0], 0.0);
    close(&normal[0], &[0.0, 0.0, 0.0, 0.0], 0.0);
    assert_eq!([hit[0][0], hit[1][0], hit[2][0]], [FAR_HIT, 32.0, FAR_HIT]);
    // sRGB 188 is 0.503 linear.
    close(&diffuse[1], &[0.503, 0.503, 0.503], 0.002);
    close(&normal[1], &[0.0, 0.0, 1.0, 512.0 / 1023.0], 0.002);
    close(&diffuse[2], &[0.0, 0.0, 0.0], 0.0);
    // Head on: F0 0.04 at roughness 0.5; the metal's red at 0.25, its green and blue black.
    let f0 = 0.16 * (128.0f32 / 255.0).powi(2);
    let want = directional_albedo(f0, 0.5, 1.0);
    close(&specular[1], &[want; 3], 0.01);
    close(&specular[2], &[directional_albedo(1.0, 0.25, 1.0), 0.0, 0.0], 0.02);
    // Without a signal every hit is far.
    run(None);
    assert!(read(&device, &queue, &out.specular_hit_distance).iter().all(|h| h[0] == FAR_HIT));
}

#[test]
fn a_pixel_without_a_specular_ray_has_its_neighbours_hit_distance() {
    let Some((device, queue)) = device() else { return };
    let kernel = Kernel::new(&device).unwrap();
    use wgpu::TextureFormat as F;
    // A kind (its alpha) and a reach a texel, and what the guide is to say.
    let row = |texels: [(u8, f32); 6]| {
        let s0: Vec<u8> = std::iter::repeat_n((512u32 | 512 << 10 | 512 << 20).to_le_bytes(), 6).flatten().collect();
        let s1: Vec<u8> = texels.iter().flat_map(|t| [128, 255, 0, t.0]).collect();
        let signal: Vec<u8> = texels.iter().flat_map(|t| [0.0, 0.0, 0.0, t.1]).flat_map(half).collect();
        let views = [upload(&device, &queue, F::Rgb10a2Unorm, 6, &s0), upload(&device, &queue, F::Rgba8Unorm, 6, &s1), upload(&device, &queue, F::Rgba8UnormSrgb, 6, &[0; 24]), upload(&device, &queue, F::Rgba16Float, 6, &signal)];
        let out = Textures::new(&device, [6, 1]);
        let mut encoder = device.create_command_encoder(&Default::default());
        kernel.record(&device, &mut encoder, &Source::Surfaces { surface_0: &views[0], surface_1: &views[1], surface_2: &views[2], specular: Some(&views[3]) }, &STRAIGHT, &out);
        queue.submit([encoder.finish()]);
        read(&device, &queue, &out.specular_hit_distance).iter().map(|h| h[0]).collect::<Vec<_>>()
    };
    let (solid, arms) = (255, 170);
    // Between 64 and 32 the harmonic mean; two away the next ring; the other kind's never.
    assert_eq!(row([(solid, 64.0), (solid, 0.0), (solid, 32.0), (solid, 0.0), (solid, 0.0), (arms, 8.0)]), [64.0, 128.0 / 3.0, 32.0, 32.0, 32.0, 8.0]);
    // Nobody near sent one.
    assert_eq!(row([(solid, 16.0), (solid, 0.0), (solid, 0.0), (solid, 0.0), (solid, 0.0), (solid, 0.0)]), [16.0, 16.0, 16.0, FAR_HIT, FAR_HIT, FAR_HIT]);
}

#[test]
fn the_specular_albedo_is_the_split_sums() {
    let Some((device, queue)) = device() else { return };
    // One texel a view angle, the normal +z and the view turned about y by the pixel.
    let roughnesses = [205u32, 512, 820];
    let kernel = Kernel::new(&device).unwrap();
    use wgpu::TextureFormat as F;
    for r in roughnesses {
        let s0: Vec<u8> = std::iter::repeat_n((512 | 512 << 10 | r << 20).to_le_bytes(), 4).flatten().collect();
        let s1 = [255u8, 255, 0, 255].repeat(4);
        let s2 = [0u8; 16];
        let views = [upload(&device, &queue, F::Rgb10a2Unorm, 4, &s0), upload(&device, &queue, F::Rgba8Unorm, 4, &s1), upload(&device, &queue, F::Rgba8UnormSrgb, 4, &s2)];
        // ndc.x is -0.75, -0.25, 0.25, 0.75.
        let rays = Rays { x: [2.0, 0.0, 0.0], ..STRAIGHT };
        let out = Textures::new(&device, [4, 1]);
        let mut encoder = device.create_command_encoder(&Default::default());
        kernel.record(&device, &mut encoder, &Source::Surfaces { surface_0: &views[0], surface_1: &views[1], surface_2: &views[2], specular: None }, &rays, &out);
        queue.submit([encoder.finish()]);
        for (got, x) in read(&device, &queue, &out.specular_albedo).iter().zip([1.5f32, 0.5, 0.5, 1.5]) {
            let v = 1.0 / (1.0 + x * x).sqrt();
            close(got, &[directional_albedo(0.16, r as f32 / 1023.0, v); 3], 0.015);
        }
    }
}

#[test]
fn the_neutral_guides_take_their_normal_from_the_depth() {
    let Some((device, queue)) = device() else { return };
    let size = wgpu::Extent3d { width: 4, height: 3, depth_or_array_layers: 1 };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let depth = texture.create_view(&Default::default());
    let kernel = Kernel::new(&device).unwrap();
    for (cleared, normal, diffuse) in [(0.0, [0.0, 0.0, 0.0, 0.0], 0.5), (0.25, [0.0, 0.0, 1.0, 1.0], 0.5)] {
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment { view: &depth, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(cleared), store: wgpu::StoreOp::Store }), stencil_ops: None }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let out = Textures::new(&device, [4, 3]);
        kernel.record(&device, &mut encoder, &Source::Neutral { depth: &depth }, &Rays { x: [1.0, 0.0, 0.0], y: [0.0, 1.0, 0.0], ..STRAIGHT }, &out);
        queue.submit([encoder.finish()]);
        for t in 0..4 {
            close(&read(&device, &queue, &out.normal_roughness)[t], &normal, 0.001);
            close(&read(&device, &queue, &out.diffuse_albedo)[t], &[diffuse; 3], 0.0);
        }
        assert!(read(&device, &queue, &out.specular_hit_distance).iter().all(|h| h[0] == FAR_HIT));
    }
}
