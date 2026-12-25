//! The generated night sky (docs/design/path-tracing.md) [design]: how much of the open sky each pixel shows
//! (`night_veil.wgsl`, [`Veil`]), and point stars, galaxies, nebulae and dust drawn over the upscaler's
//! picture where it does (`night_sky.wgsl`, [`NightSky`]).

use std::ops::Range;

use wgpu::util::DeviceExt;
use wgpu::{BindingResource, BindingType, ShaderStages, TextureFormat, TextureSampleType, TextureUsages, TextureView, TextureViewDimension};

use crate::fog::Air;
use crate::layout::kernel;
use crate::trace::{group, Entries, Kernel, Surfaces, COMMON};

const SKY: &str = include_str!("night_sky.wgsl");
const VEIL: &str = include_str!("night_veil.wgsl");

/// What [`Veil::keep`] writes: one part in 255 of a star is nothing to see.
const VEIL_FORMAT: TextureFormat = TextureFormat::R8Unorm;
const DEEP_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// The side of a face of the cube of nebulae and dust (`NS_SIDE`): 50 MB in all.
const DEEP_SIDE: u32 = 1024;
const WORDS: usize = 36;

/// The brightness of the galaxies, for Galaxies of 1, is in the shader; the nebulae's, for Nebulae of 1.
pub const NEBULA_GLOW: f32 = 0.018;

/// `night_sky.wgsl`'s row. The directions are the sky's own, its z the pole of the band the nebulae and the
/// dust gather along.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// Toward the output's top left corner, and the step of one of its pixels to the right and down.
    pub corner: [f32; 3],
    pub across: [f32; 3],
    pub down: [f32; 3],
    pub zenith: [f32; 3],
    /// The output's size, the drawn picture's, and by how many of its pixels that one is moved (the jitter).
    pub output: [u32; 2],
    pub drawn: [u32; 2],
    pub moved: [f32; 2],
    pub seconds: f32,
    /// What a light of 1 is in the picture.
    pub light: [f32; 3],
    /// How much a star at the horizon twinkles.
    pub twinkle: f32,
    /// The share of the lattice's cells that hold a star (`STAR_CELLS`), and a star's own width (the sigma of
    /// its bell) in radians.
    pub density: f32,
    /// How large the galaxies are; 1 as M87-RT has them.
    pub galaxy_size: f32,
    pub width: f32,
    pub galaxies: f32,
    pub dust: f32,
    pub nebulae: f32,
    pub deep: Deep,
}

/// What the cube of nebulae and dust is made from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Deep {
    /// The size of the largest clouds, in degrees.
    pub scale: f32,
    /// How strongly, and how large in degrees.
    pub filaments: [f32; 2],
    pub billows: [f32; 2],
    pub salt: u32,
}

/// How strongly filaments or billows of 1 change the density.
const CARVE: f32 = 2.5;

impl Row {
    fn words(&self, face: u32, made: bool) -> [u32; WORDS] {
        let freq = |degrees: f32| 1.0 / degrees.clamp(0.05, 360.0).to_radians();
        let own = self.width.powi(2);
        let share = |i: usize| self.drawn[i] as f32 / self.output[i].max(1) as f32;
        let ([cx, cy, cz], [ax, ay, az], [dx, dy, dz], [ux, uy, uz], [r, g, b]) = (self.corner, self.across, self.down, self.zenith, self.light);
        let d = &self.deep;
        let floats = [
            cx, cy, cz, self.output[1] as f32,
            ax, ay, az, share(0),
            dx, dy, dz, share(1),
            ux, uy, uz, self.seconds,
            r, g, b, self.twinkle,
            self.galaxy_size, own, self.galaxies, self.dust,
            NEBULA_GLOW * self.nebulae, freq(d.scale), self.moved[0], self.moved[1],
            CARVE * d.filaments[0], freq(d.filaments[1]), CARVE * d.billows[0], freq(d.billows[1]),
        ];
        let mut words = [0; WORDS];
        for (word, float) in words.iter_mut().zip(floats) {
            *word = float.to_bits();
        }
        words[32..].copy_from_slice(&[d.salt, face, (self.output[0] as f32).to_bits(), f32::from(u8::from(made)).to_bits()]);
        words
    }

    /// Whether the cube is read.
    fn deep(&self) -> bool {
        self.nebulae > 0.0 || self.dust > 0.0
    }

    /// The cone about the picture: its middle, and the cosine and sine of what it reaches.
    fn cone(&self) -> ([f32; 3], [f32; 2]) {
        let at = |x: f32, y: f32| unit(std::array::from_fn(|i| self.corner[i] + x * self.output[0] as f32 * self.across[i] + y * self.output[1] as f32 * self.down[i]));
        let middle = at(0.5, 0.5);
        let cos = [at(0.0, 0.0), at(1.0, 0.0), at(0.0, 1.0), at(1.0, 1.0)].map(|c| dot(middle, c)).into_iter().fold(1.0, f32::min).max(-1.0);
        (middle, [cos, (1.0 - cos * cos).sqrt()])
    }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit(v: [f32; 3]) -> [f32; 3] {
    let length = dot(v, v).sqrt().max(1e-30);
    v.map(|c| c / length)
}

/// `night_sky.wgsl` `mix_bits` and `hash01`, bit for bit.
fn mix_bits(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^ (x >> 16)
}

fn hash01(x: u32) -> f32 {
    (mix_bits(x) >> 8) as f32 / 16_777_216.0
}

/// The lattices the stars and the galaxies are strewn over, in cells per radius of the sky's sphere: those
/// whose own place in their cell is within half a cell of the sphere lie on it. And the share of the cells
/// that have a galaxy, and what sets them apart from the stars.
const STAR_CELLS: f32 = 115.0;
const GALAXY_CELLS: f32 = 100.0;
const GALAXY_SHARE: f32 = 0.4;
const GALAXY_SALT: u32 = 0x7F4A_7C15;

/// The sky is parted by the faces of a cube, each into this many tiles a side, so that only what may be in
/// the picture is drawn.
const TILES: usize = 6;

/// A star or a galaxy: where, and its key.
type Point = ([f32; 3], u32);

/// The shader's `star_key` of the app.
fn cell_key([x, y, z]: [i32; 3]) -> u32 {
    mix_bits(mix_bits(mix_bits(x as u32) ^ (y as u32).wrapping_mul(0x9E37_79B1)) ^ (z as u32).wrapping_mul(0x85EB_CA77))
}

/// How many stars there are toward `at`, about 1 in the mean [design]: more along the band, and in clouds and
/// gaps some 8 and 3 degrees wide, for stars strewn evenly look like snow.
fn crowd(at: [f32; 3], salt: u32) -> f32 {
    let cloud = |scale: f32, salt: u32| {
        let p = at.map(|c| c * scale);
        let cell = p.map(|c| c.floor() as i32);
        let f = std::array::from_fn::<f32, 3, _>(|i| p[i] - p[i].floor()).map(|t| t * t * (3.0 - 2.0 * t));
        (0..8).map(|c: i32| {
            let corner = [c & 1, c >> 1 & 1, c >> 2];
            let weight: f32 = (0..3).map(|i| if corner[i] == 1 { f[i] } else { 1.0 - f[i] }).product();
            weight * hash01(cell_key(std::array::from_fn(|i| cell[i] + corner[i])) ^ salt)
        }).sum::<f32>()
    };
    let band = 0.75 + 0.9 * (-(at[2] / 0.3).powi(2)).exp();
    band * (2.0 * (0.65 * cloud(7.0, 0x51ED_270B ^ salt) + 0.35 * cloud(19.0, 0x3C6E_F35F ^ salt))).powi(2)
}

/// Of the galaxies the lattice has, the part shown for Galaxies of `amount`, by a galaxy's `size` from 0 to 1
/// [design]: all of the app's from its own usual 0.4 on; fewer below, the large ones first.
fn shown(amount: f32, size: f32) -> f32 {
    let full = (amount / 0.4).clamp(0.0, 1.0);
    full.powf(1.5) * (1.0 - size).powf(3.0 * (1.0 - full))
}

/// Every point of a lattice, tile by tile. `share`: how likely a cell has one.
fn strewn(cells: f32, key_of: impl Fn(u32) -> u32, share: impl Fn([f32; 3], u32) -> f32) -> Vec<Vec<Point>> {
    let mut tiles = vec![Vec::new(); 6 * TILES * TILES];
    // A cell reaches 0.87 of its side from its middle, and its place may lie half a side off the sphere.
    let (least, most) = ((cells - 1.4).powi(2), (cells + 1.4).powi(2));
    let ends = cells as i32 + 2;
    for z in -ends..ends {
        for y in -ends..ends {
            let off = (z as f32 + 0.5).powi(2) + (y as f32 + 0.5).powi(2);
            if off > most {
                continue;
            }
            let (inner, outer) = ((least - off).max(0.0).sqrt() as i32, (most - off).sqrt() as i32 + 1);
            let sides = [-outer - 1..-inner + 1, (inner - 1).max(-inner + 1)..outer + 1];
            for x in sides.into_iter().flatten() {
                let key = key_of(cell_key([x, y, z]));
                let q = [(x, 0x68E3_1DA4), (y, 0xB529_7A4D), (z, 0x1B56_C4E9)].map(|(c, salt)| (c as f32 + hash01(key ^ salt)) / cells);
                if (dot(q, q).sqrt() - 1.0).abs() <= 0.5 / cells {
                    let at = unit(q);
                    if hash01(key) < share(at, key) {
                        tiles[tile(at)].push((at, key));
                    }
                }
            }
        }
    }
    tiles
}

fn tile(at: [f32; 3]) -> usize {
    let axis = (0..3).fold(0, |best, i| if at[i].abs() > at[best].abs() { i } else { best });
    let on = |i: usize| (((at[(axis + i) % 3] / at[axis].abs() * 0.5 + 0.5) * TILES as f32) as usize).min(TILES - 1);
    ((axis * 2 + usize::from(at[axis] < 0.0)) * TILES + on(1)) * TILES + on(2)
}

/// A lattice's points for the GPU.
struct Points {
    buffer: wgpu::Buffer,
    tiles: Vec<Tile>,
}

/// A tile's points, and the cone they lie in: its middle, and the cosine and sine of what it reaches.
type Tile = (Range<u32>, [f32; 3], [f32; 2]);

/// The tiles of `points` that have any, one after the other.
fn cones(points: &[Vec<Point>]) -> Vec<Tile> {
    let mut from = 0;
    let of = |points: &Vec<Point>| {
        let middle = unit(points.iter().fold([0.0; 3], |sum, (at, _)| std::array::from_fn(|i| sum[i] + at[i])));
        let cos = points.iter().fold(1.0, |least: f32, (at, _)| least.min(dot(middle, *at)));
        let run = from..from + points.len() as u32;
        from = run.end;
        (run, middle, [cos, (1.0 - cos * cos).max(0.0).sqrt()])
    };
    points.iter().filter(|p| !p.is_empty()).map(of).collect()
}

/// The runs of points that may be in the picture of `row`.
fn seen(tiles: &[Tile], row: &Row) -> Vec<Range<u32>> {
    /// What a galaxy reaches beyond its place, in radians.
    const REACH: f32 = 0.02;
    let (middle, [cos, sin]) = row.cone();
    let mut runs: Vec<Range<u32>> = Vec::new();
    for (points, at, [c, s]) in tiles {
        // Farther apart than both cones reach (a picture this wide sees half the sky at most); under the horizon.
        let apart = dot(middle, *at) < cos * c - sin * s - REACH;
        if apart || dot(row.zenith, *at) < -s - REACH {
            continue;
        }
        match runs.last_mut().filter(|run| run.end == points.start) {
            Some(run) => run.end = points.end,
            None => runs.push(points.clone()),
        }
    }
    runs
}

impl Points {
    fn new(device: &wgpu::Device, label: &str, tiles: &[Vec<Point>]) -> Points {
        let mut words: Vec<u32> = tiles.iter().flatten().flat_map(|([x, y, z], key)| [x.to_bits(), y.to_bits(), z.to_bits(), *key]).collect();
        words.resize(words.len().max(4), 0);
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: &crate::layout::bytes(&words), usage: wgpu::BufferUsages::STORAGE });
        Points { buffer, tiles: cones(tiles) }
    }
}

struct Drawn {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

/// A pipeline over the whole viewport.
fn over(device: &wgpu::Device, module: &wgpu::ShaderModule, entry: [&str; 2], entries: &Entries, target: wgpu::ColorTargetState, cache: Option<&wgpu::PipelineCache>) -> Drawn {
    drawn(device, module, entry, entries, target, Default::default(), cache)
}

fn drawn(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    [vertex, fragment]: [&str; 2],
    entries: &Entries,
    target: wgpu::ColorTargetState,
    topology: wgpu::PrimitiveTopology,
    cache: Option<&wgpu::PipelineCache>,
) -> Drawn {
    let layout = entries.layout(device, fragment);
    let whole = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some(fragment), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(fragment),
        layout: Some(&whole),
        vertex: wgpu::VertexState { module, entry_point: Some(vertex), compilation_options: Default::default(), buffers: &[] },
        fragment: Some(wgpu::FragmentState { module, entry_point: Some(fragment), compilation_options: Default::default(), targets: &[Some(target)] }),
        primitive: wgpu::PrimitiveState { topology, ..Default::default() },
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache,
    });
    Drawn { layout, pipeline }
}

/// A pass over the first `size` pixels of `target`.
fn begin<'e>(encoder: &'e mut wgpu::CommandEncoder, label: &str, target: &TextureView, load: wgpu::LoadOp<wgpu::Color>, size: [u32; 2]) -> wgpu::RenderPass<'e> {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: target, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_viewport(0.0, 0.0, size[0] as f32, size[1] as f32, 0.0, 1.0);
    pass.set_scissor_rect(0, 0, size[0], size[1]);
    pass
}

impl Drawn {
    #[allow(clippy::too_many_arguments)] // The frame's parts, each once.
    fn record(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, label: &str, resources: Vec<BindingResource<'_>>, target: &TextureView, load: wgpu::LoadOp<wgpu::Color>, size: [u32; 2]) {
        let own = group(device, label, &self.layout, resources);
        let mut pass = begin(encoder, label, target, load, size);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &own, &[]);
        pass.draw(0..3, 0..1);
    }
}

fn veil_text(sky_from: f32) -> String {
    kernel(&[COMMON, crate::fog::GRID, &format!("const NV_SKY_FROM: f32 = {sky_from:?};\n"), VEIL])
}

/// The passes that find how much of the sky each pixel shows.
pub struct Veil {
    mark: Drawn,
    keep: Drawn,
    done: Drawn,
    clear: Air,
}

/// [`Veil::keep`]'s result.
pub struct Kept {
    view: TextureView,
    size: [u32; 2],
}

impl Kept {
    pub fn new(device: &wgpu::Device, size: [u32; 2]) -> Kept {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pt_night_veil"),
            size: wgpu::Extent3d { width: size[0].max(1), height: size[1].max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: VEIL_FORMAT,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        Kept { view: texture.create_view(&Default::default()), size }
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }
}

impl Veil {
    /// `sky_from`: the least distance the sky's dome is drawn at, in units.
    pub fn new(device: &wgpu::Device, picture: TextureFormat, sky_from: f32, cache: Option<&wgpu::PipelineCache>) -> Result<Veil, String> {
        crate::scoped(device, "pt_night_veil", || {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("pt_night_veil"), source: wgpu::ShaderSource::Wgsl(veil_text(sky_from).into()) });
            let entries = || Entries::new(ShaderStages::FRAGMENT).floats(1).textures(1, TextureSampleType::Depth).uniform().volume().sampler();
            let alpha = || wgpu::ColorTargetState { format: picture, blend: None, write_mask: wgpu::ColorWrites::ALPHA };
            let kept = wgpu::ColorTargetState { format: VEIL_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL };
            Veil {
                mark: over(device, &module, ["nv_whole", "nv_mark"], &entries(), alpha(), cache),
                keep: over(device, &module, ["nv_whole", "nv_keep"], &entries().floats(1), kept, cache),
                done: over(device, &module, ["nv_whole", "nv_done"], &entries(), alpha(), cache),
                clear: Air::clear(device),
            }
        })
    }

    fn resources<'a>(&'a self, frame: &'a wgpu::Buffer, surfaces: &Surfaces<'a>, air: Option<&'a Air>) -> Vec<BindingResource<'a>> {
        let air = air.unwrap_or(&self.clear);
        vec![
            frame.as_entire_binding(),
            BindingResource::TextureView(surfaces.targets[1]),
            BindingResource::TextureView(surfaces.depth),
            air.row.as_entire_binding(),
            BindingResource::TextureView(&air.sum),
            BindingResource::Sampler(&air.sampler),
        ]
    }

    /// Before anything is blended over `picture`: its alpha on the open sky is what `air` hides.
    #[allow(clippy::too_many_arguments)] // The frame's parts, each once.
    pub fn mark(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, surfaces: &Surfaces, air: Option<&Air>, picture: &TextureView, size: [u32; 2]) {
        self.mark.record(device, encoder, "pt_night_mark", self.resources(frame, surfaces, air), picture, wgpu::LoadOp::Load, size);
    }

    /// After all of it: what is left open goes to `kept`, and `picture`'s alpha on the sky is 1 again, as the
    /// dome wrote it.
    pub fn keep(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, surfaces: &Surfaces, picture: &TextureView, kept: &Kept) {
        let mut with = self.resources(frame, surfaces, None);
        with.push(BindingResource::TextureView(picture));
        self.keep.record(device, encoder, "pt_night_keep", with, &kept.view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), kept.size);
        self.done.record(device, encoder, "pt_night_done", self.resources(frame, surfaces, None), picture, wgpu::LoadOp::Load, kept.size);
    }
}

/// The sky's pipelines and its cube.
pub struct NightSky {
    bake: Kernel,
    nebulae: Drawn,
    stars: Drawn,
    galaxies: Drawn,
    rows: [wgpu::Buffer; 2],
    sampler: wgpu::Sampler,
}

/// The cube of nebulae and dust, a face a frame.
#[derive(Default)]
pub struct Cube {
    texture: Option<wgpu::Texture>,
    of: Option<Deep>,
    faces: u32,
    /// All six faces were made once.
    whole: bool,
}

/// The stars for a density and a salt, and the galaxies for an amount and a salt.
#[derive(Default)]
pub struct Strewn {
    stars: Option<((u32, u32), Points)>,
    galaxies: Option<((u32, u32), Points)>,
}

impl Strewn {
    fn follow(&mut self, device: &wgpu::Device, row: &Row) {
        let salt = row.deep.salt;
        let of = (row.density.to_bits(), salt);
        if self.stars.as_ref().is_none_or(|(o, _)| *o != of) {
            self.stars = Some((of, Points::new(device, "pt_night_stars", &strewn(STAR_CELLS, |key| key ^ salt, |at, _| row.density * crowd(at, salt)))));
        }
        let of = (row.galaxies.min(0.4).to_bits(), salt);
        if row.galaxies > 0.0 && self.galaxies.as_ref().is_none_or(|(o, _)| *o != of) {
            // The size as the shader has it.
            let share = |_, key| GALAXY_SHARE * shown(row.galaxies, hash01(key ^ 0x3C6E_F372));
            self.galaxies = Some((of, Points::new(device, "pt_night_galaxies", &strewn(GALAXY_CELLS, |key| mix_bits(key ^ GALAXY_SALT ^ salt), share))));
        }
    }
}

impl Cube {
    /// The face to make now for `deep`, if one is left.
    fn next(&mut self, deep: Deep) -> Option<u32> {
        if self.of != Some(deep) {
            (self.of, self.faces) = (Some(deep), 0);
        }
        let face = (self.faces < 6).then_some(self.faces)?;
        self.faces += 1;
        self.whole |= self.faces == 6;
        Some(face)
    }
}

impl NightSky {
    pub fn new(device: &wgpu::Device, picture: TextureFormat, cache: Option<&wgpu::PipelineCache>) -> Result<NightSky, String> {
        let out = Entries::storage(ShaderStages::COMPUTE).uniform().with(BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format: DEEP_FORMAT, view_dimension: TextureViewDimension::D2Array });
        let bake = Kernel::new(device, "pt_night_bake", "ns_bake", SKY.into(), &out, &[], cache)?;
        crate::scoped(device, "pt_night_sky", || {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("pt_night_sky"), source: wgpu::ShaderSource::Wgsl(SKY.into()) });
            let entries = Entries::storage(ShaderStages::VERTEX_FRAGMENT)
                .uniform()
                .with(BindingType::Texture { sample_type: TextureSampleType::Float { filterable: true }, view_dimension: TextureViewDimension::Cube, multisampled: false })
                .sampler()
                .floats(1);
            let listed = Entries::storage(ShaderStages::VERTEX_FRAGMENT)
                .uniform()
                .with(BindingType::Texture { sample_type: TextureSampleType::Float { filterable: true }, view_dimension: TextureViewDimension::Cube, multisampled: false })
                .sampler()
                .floats(1)
                .read();
            let add = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
            let target = wgpu::ColorTargetState { format: picture, blend: Some(wgpu::BlendState { color: add, alpha: add }), write_mask: wgpu::ColorWrites::COLOR };
            let row = |label| device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: 4 * WORDS as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            NightSky {
                bake,
                nebulae: over(device, &module, ["ns_whole", "ns_nebulae"], &entries, target.clone(), cache),
                stars: drawn(device, &module, ["ns_star_square", "ns_star"], &listed, target.clone(), wgpu::PrimitiveTopology::TriangleStrip, cache),
                galaxies: drawn(device, &module, ["ns_galaxy_square", "ns_galaxy"], &listed, target, wgpu::PrimitiveTopology::TriangleStrip, cache),
                rows: [row("pt_night_bake"), row("pt_night_sky")],
                sampler: device.create_sampler(&wgpu::SamplerDescriptor { label: Some("pt_night_sky"), mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() }),
            }
        })
    }

    fn cube(device: &wgpu::Device, side: u32) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pt_night_deep"),
            size: wgpu::Extent3d { width: side, height: side, depth_or_array_layers: 6 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEEP_FORMAT,
            usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    }

    /// Adds the sky to `picture`, the output, where `veil` leaves it open.
    #[allow(clippy::too_many_arguments)] // The frame's parts, each once.
    pub fn record(&self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, row: &Row, (cube, strewn): (&mut Cube, &mut Strewn), veil: &Kept, picture: &TextureView) {
        // One texel a face stands in until the first look at a nebula or dust.
        let side = if row.deep() { DEEP_SIDE } else { 1 };
        if cube.texture.as_ref().is_none_or(|t| t.width() < side) {
            *cube = Cube { texture: Some(Self::cube(device, side)), ..Default::default() };
        }
        let texture = cube.texture.clone().expect("made above");
        if let Some(face) = row.deep().then(|| cube.next(row.deep)).flatten() {
            queue.write_buffer(&self.rows[0], 0, &crate::layout::bytes(&row.words(face, false)));
            let out = texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..Default::default() });
            let own = group(device, "pt_night_bake", &self.bake.layout, vec![self.rows[0].as_entire_binding(), BindingResource::TextureView(&out)]);
            self.bake.run(encoder, &[&own], [DEEP_SIDE; 2]);
        }
        queue.write_buffer(&self.rows[1], 0, &crate::layout::bytes(&row.words(0, row.deep() && cube.whole)));
        let deep = texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..Default::default() });
        strewn.follow(device, row);
        let with = || vec![self.rows[1].as_entire_binding(), BindingResource::TextureView(&deep), BindingResource::Sampler(&self.sampler), BindingResource::TextureView(&veil.view)];
        let mut pass = begin(encoder, "pt_night_sky", picture, wgpu::LoadOp::Load, row.output);
        if row.nebulae > 0.0 && cube.whole {
            pass.set_pipeline(&self.nebulae.pipeline);
            pass.set_bind_group(0, &group(device, "pt_night_nebulae", &self.nebulae.layout, with()), &[]);
            pass.draw(0..3, 0..1);
        }
        let galaxies = strewn.galaxies.as_ref().map(|(_, p)| p).filter(|_| row.galaxies > 0.0);
        for (drawn, points) in [(&self.stars, strewn.stars.as_ref().map(|(_, p)| p)), (&self.galaxies, galaxies)] {
            let Some(points) = points else { continue };
            pass.set_pipeline(&drawn.pipeline);
            let mut own = with();
            own.push(points.buffer.as_entire_binding());
            pass.set_bind_group(0, &group(device, "pt_night_points", &drawn.layout, own), &[]);
            for run in seen(&points.tiles, row) {
                pass.draw(0..4, run);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::tests::validated;

    fn deep() -> Deep {
        Deep { scale: 20.0, filaments: [0.0, 5.0], billows: [0.0, 10.0], salt: 0 }
    }

    #[test]
    fn the_shaders_are_valid() {
        validated("night sky", SKY);
        validated("night veil", &veil_text(1000.0));
        // An integer said as a float.
        assert!(veil_text(1000.0).contains("NV_SKY_FROM: f32 = 1000.0;"));
    }

    #[test]
    fn the_cube_is_made_once_a_face_a_frame() {
        let mut cube = Cube::default();
        let faces: Vec<_> = (0..8).map(|_| cube.next(deep())).collect();
        assert_eq!(faces, [Some(0), Some(1), Some(2), Some(3), Some(4), Some(5), None, None]);
        assert!(cube.whole);
        // Other clouds take the old ones' places, which are seen until then.
        assert_eq!(cube.next(Deep { salt: 1, ..deep() }), Some(0));
        assert!(cube.whole);
    }

    fn row() -> Row {
        // A picture 90 degrees wide toward the x axis, z up.
        Row {
            corner: [1.0, 1.0, 0.5625], across: [0.0, -2.0 / 3840.0, 0.0], down: [0.0, 0.0, -1.125 / 2160.0], zenith: [0.0, 0.0, 1.0],
            output: [3840, 2160], drawn: [1920, 1080], moved: [0.25, -0.25], seconds: 0.0,
            light: [1.0; 3], twinkle: 0.0, density: 0.1, galaxy_size: 0.5, width: 2e-4, galaxies: 0.0, dust: 0.0, nebulae: 1.0, deep: deep(),
        }
    }

    #[test]
    fn the_stars_are_all_the_lattices_and_even() {
        let brute = |x: i32, y: i32, z: i32| {
            let key = cell_key([x, y, z]);
            let q = [(x, 0x68E3_1DA4), (y, 0xB529_7A4D), (z, 0x1B56_C4E9)].map(|(c, salt)| (c as f32 + hash01(key ^ salt)) / 20.0);
            hash01(key) < 0.5 && (dot(q, q).sqrt() - 1.0).abs() <= 0.5 / 20.0
        };
        let all = (-23..23).flat_map(|x| (-23..23).flat_map(move |y| (-23..23).map(move |z| (x, y, z)))).filter(|&(x, y, z)| brute(x, y, z)).count();
        let tiles = strewn(20.0, |key| key, |_, _| 0.5);
        let mut keys: Vec<u32> = tiles.iter().flatten().map(|p| p.1).collect();
        assert_eq!(keys.len(), all);
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), all, "each once");
        // As many as the shell of a cell's thickness holds.
        let want = 4.0 * std::f32::consts::PI * 400.0 * 0.5;
        assert!((all as f32 - want).abs() < 0.1 * want, "{all} for {want}");
    }

    #[test]
    fn stars_crowd_along_the_band_and_large_galaxies_are_rare() {
        let points: Vec<Point> = strewn(40.0, |key| key, |_, _| 1.0).concat();
        let mean = |on: fn(f32) -> bool| {
            let of: Vec<f32> = points.iter().filter(|p| on(p.0[2].abs())).map(|p| crowd(p.0, 0)).collect();
            of.iter().sum::<f32>() / of.len() as f32
        };
        assert!((0.8..1.4).contains(&mean(|_| true)), "{}", mean(|_| true));
        assert!(mean(|z| z < 0.1) > 1.6 * mean(|z| z > 0.8));
        assert_eq!((shown(0.4, 0.9), shown(2.0, 0.9)), (1.0, 1.0), "all of the app's");
        assert!(shown(0.1, 0.9) < 0.02 * shown(0.1, 0.1) && shown(0.1, 0.1) < 0.2);
    }

    #[test]
    fn what_the_picture_shows_is_drawn_and_little_else() {
        let tiles = strewn(STAR_CELLS, |key| key, |_, _| 0.1);
        let points: Vec<[f32; 3]> = tiles.iter().flatten().map(|p| p.0).collect();
        let runs = seen(&cones(&tiles), &row());
        let inside = |at: [f32; 3]| at[0] > 0.0 && (at[1] / at[0]).abs() < 1.0 && at[2] >= 0.0 && at[2] / at[0] < 0.5625;
        let missed = points.iter().enumerate().filter(|(i, at)| inside(**at) && !runs.iter().any(|r| r.contains(&(*i as u32)))).count();
        assert_eq!(missed, 0);
        let drawn: u32 = runs.iter().map(|r| r.end - r.start).sum();
        assert!(drawn < points.len() as u32 / 3, "{drawn} of {}", points.len());
    }

    #[test]
    fn the_rows_words_fill_the_shaders_struct() {
        // Eight vectors and four numbers.
        assert_eq!(WORDS, 8 * 4 + 4);
        let row = row();
        let words = row.words(3, true);
        let float = |i: usize| f32::from_bits(words[i]);
        assert_eq!([float(3), float(7), float(11)], [2160.0, 0.5, 0.5]);
        assert!((float(21) - 4e-8).abs() < 1e-12, "the width squared: {}", float(21));
        assert!((float(25) - 1.0 / 20f32.to_radians()).abs() < 1e-5);
        assert_eq!((words[33], float(34), float(35)), (3, 3840.0, 1.0));
        assert!(row.deep() && !Row { nebulae: 0.0, ..row }.deep());
    }
}
