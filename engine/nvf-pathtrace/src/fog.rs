//! The light in the air (`fog.wgsl`): its grid in the view, the frame's row ([`Medium`]), the shafts
//! daylight throws through windows ([`Shaft`], [`Windows`]), and the passes that fill it, between the trace and the
//! composite. The windows light the surfaces too (`window.wgsl`), so they are looked at ahead of the trace.

use crate::aim::{self, AIM, SOURCE};
use crate::layout::{bytes, kernel};
use crate::trace::{COMMON, Entries, Kernel, LAMP_RAY, group, texture};
use wgpu::{BindingResource, ShaderStages, TextureFormat, TextureSampleType, TextureView};

/// fog_grid.wgsl: how the grid lies in the view, for its kernels and the composite.
pub(crate) const GRID: &str = include_str!("fog_grid.wgsl");
const FOG: &str = include_str!("fog.wgsl");
/// window.wgsl: the windows' daylight, for the kernels here and those that trace.
pub(crate) const WINDOW: &str = include_str!("window.wgsl");

/// The grid's cells: across, down, away.
pub const CELLS: [u32; 3] = [160, 88, 64];
/// The finished sum's: finer across, since a window's bars are thinner than the cells.
pub const SUM_CELLS: [u32; 3] = [320, 176, 64];
/// The most shafts a frame has.
pub const MOST_SHAFTS: usize = 64;
const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
const RAW: TextureFormat = TextureFormat::Rgba32Float;
const REACH_FORMAT: TextureFormat = TextureFormat::R32Float;

const MEDIUM_WORDS: usize = 52;
/// fog.wgsl's `PT_SUN_TEXELS` and `PT_SUN_MAPS`: what the sun's light meets first, seen from the sun.
const SUN_TEXELS: u32 = 512;
const SUN_MAPS: u32 = 5;
/// fog.wgsl's `PT_ABOUT_CELLS`: how much of it gets to the air about a place.
const ABOUT_CELLS: [u32; 3] = [96, 56, 32];
/// Where its readers bind it (`pt_sun_map`).
const SUN_AT: u32 = 12;
/// fog.wgsl's `PT_PANES`: an opening is looked at in so many places each way.
const PANES: u32 = 128;
const SHAFT_WORDS: usize = 28;
/// `PtFog::flags`: nothing of the frame before is taken.
const RESET: u32 = 1;
/// `PtFog::flags`: fewer than [`NEW_FRAMES`] since then, so each cell takes several points.
const NEW: u32 = 2;
const NEW_FRAMES: u32 = 6;

pub fn fog_text(library: &[&str]) -> String {
    let mut parts = library.to_vec();
    parts.extend([COMMON, AIM, LAMP_RAY, SOURCE, GRID, WINDOW, FOG]);
    kernel(&parts)
}

/// A bank of fog that the game sets on purpose, in the air beside its haze and dust.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bank {
    /// How far off it begins.
    pub near: f32,
    /// What a unit of the way takes; 0: no bank.
    pub extinction: f32,
    /// The light it shines with by itself, as it shows where it hides everything.
    pub light: [f32; 3],
    /// How much of the lamps' light it scatters on, and how much of its own tint that takes, 0 to 4 (over 1: further than its own hue).
    pub scatters: f32,
    pub tints: f32,
    /// It thins above the ground by e every `height`; 0: nowhere.
    pub height: f32,
    /// Over how far from the eye it comes to be as dense as that.
    pub clear: f32,
    /// What the way takes grows evenly to `turns` and by the power `goes_on` of the way from there; 0: evenly all along.
    pub turns: f32,
    pub goes_on: f32,
    /// Light in it has lost its way: a lamp's is no brighter nearer than this.
    pub soft: f32,
}

/// What the air is made of and how it is averaged: `PtFog`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Medium {
    /// How far the grid reaches, and from where on the air thins out toward it (the same: nowhere).
    pub end: f32,
    pub thins: f32,
    /// Over how far the air thins to a half, and on to nothing the further off; 0: nowhere.
    pub halves: f32,
    /// How deep the first cells are against the last: the depth at which they have grown to e times.
    pub near: f32,
    /// The share of the light met that is scattered on, not taken.
    pub albedo: f32,
    /// What a unit of the way takes from a ray.
    pub extinction: f32,
    /// Henyey and Greenstein's g: 0 every way alike, toward 1 onward.
    pub phase: f32,
    /// The share scattered every way alike, beside those lobes.
    pub even: f32,
    /// The share it takes of what comes from every side (sky, room, glowing surfaces): less keeps the
    /// shafts and halos clear of an even veil.
    pub room: f32,
    /// And of that, the share the sky's own light has: at night the air must not grey the black sky.
    pub sky: f32,
    /// How many times more dust a window's beam meets than the rest of the room's air.
    pub beams: f32,
    /// It lies at `ground` (scene space) and thins above by e every `height`; 0: the same everywhere.
    pub height: f32,
    pub ground: f32,
    /// How uneven it is, 0 to 1.
    pub wisps: f32,
    /// How bright smoke and dust drawn in it are against a white puff in the light there.
    pub smoke: f32,
    /// How bright it is in a room at most, times what the game paints it, and how much of its opacity thin smoke has, there and
    /// outdoors.
    pub smoke_room: [f32; 2],
    /// Dust in it: what a unit of the way takes at `ground`, the height over which it thins by e (0: none),
    /// how patchy it lies (0 to 1) and the share of the light met that it scatters on, by colour.
    pub dust: f32,
    pub dust_height: f32,
    pub patches: f32,
    pub dust_albedo: [f32; 3],
    /// How many times brighter air and dust are than for what they hide, near the eye; less with `halves`.
    pub rays: f32,
    /// How far a window's daylight spreads a unit of its way (the tangent): how soon its panes melt into one.
    pub pane_spread: f32,
    /// How far off the air begins: nearer there is next to none, and near things keep their blacks.
    pub begins: f32,
    /// Dense fog that the game sets on purpose. It is no dust: near things are hidden by it too.
    pub bank: Bank,
    /// How bright a sun's or moon's light in it is, 1: as it falls, 0: none shines there.
    pub sun: f32,
    /// How much the sun's shafts stand out.
    pub shafts: Shafts,
    /// How far the wind has carried it.
    pub drift: [f32; 3],
    /// The new frame's share of the average, and near a light that changes.
    pub share: f32,
    pub quick_share: f32,
    /// Lamps held against one another for a cell's one ray.
    pub candidates: u32,
}

/// How much a sun's shafts in the air stand out from what is about them. By default as the shadows make them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shafts {
    /// A power of how much brighter or darker than the air about it a view is, 0: none.
    pub contrast: f32,
    /// And how many times more air there is where things stand in the sun's way, 0: none.
    pub more: f32,
    /// How far from the eye they are told.
    pub near: f32,
    /// Over how far from the eye the light goes to a half, 0: nowhere.
    pub far: f32,
}

impl Medium {
    fn words(&self, shafts: usize, flags: u32) -> [u32; MEDIUM_WORDS] {
        let near = self.near.max(1.0);
        let step = (1.0 + self.end / near).ln() / CELLS[2] as f32;
        let thin = if self.height > 0.0 { 1.0 / self.height } else { 0.0 };
        let [dx, dy, dz] = self.drift;
        let floats = [
            near, step, self.end, self.thins, self.albedo, self.extinction, self.phase, thin, dx, dy, dz, self.ground,
            self.share.clamp(1e-3, 1.0), self.quick_share, self.candidates as f32, shafts as f32,
        ];
        let mut out = [0; MEDIUM_WORDS];
        for (word, value) in out.iter_mut().zip(floats) {
            *word = value.to_bits();
        }
        let [r, g, b] = self.dust_albedo;
        for (word, value) in out[16..].iter_mut().zip([self.dust, if self.dust_height > 0.0 { 1.0 / self.dust_height } else { 0.0 }, self.patches, self.smoke, r, g, b, self.rays]) {
            *word = value.to_bits();
        }
        out[24] = flags;
        out[25] = self.wisps.to_bits();
        out[26] = self.even.to_bits();
        out[27] = self.room.to_bits();
        out[28] = self.pane_spread.max(0.0).to_bits();
        out[29] = self.begins.max(0.0).to_bits();
        out[30] = self.sky.to_bits();
        out[31] = self.beams.to_bits();
        let b = self.bank;
        let height = if b.height > 0.0 { 1.0 / b.height } else { 0.0 };
        for (word, value) in out[32..].iter_mut().zip([b.near, b.extinction, height, b.scatters, b.light[0], b.light[1], b.light[2], self.halves.max(0.0), b.clear.max(0.0), b.turns.max(0.0), b.goes_on.clamp(0.0, 1.0), b.soft.max(0.0), self.sun.max(0.0), self.shafts.contrast.max(0.0), self.shafts.more.max(0.0), self.shafts.near, self.shafts.far.max(0.0), b.tints.clamp(0.0, 4.0), self.smoke_room[0].max(0.0), self.smoke_room[1].clamp(0.0, 4.0)]) {
            *word = value.to_bits();
        }
        out
    }
}

/// Daylight let in by an opening: `PtShaft`. Scene space; `u`, `v` and `axis` unit vectors.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shaft {
    /// The opening's middle.
    pub a: [f32; 3],
    /// The way in, and how far the light is followed at full strength.
    pub axis: [f32; 3],
    pub length: f32,
    /// The opening's own axes; half its size there, and the light's at `length`.
    pub u: [f32; 3],
    pub v: [f32; 3],
    pub half_a: [f32; 2],
    pub half_b: [f32; 2],
    /// How far the opening leans along `axis` a unit of `u` and of `v`.
    pub lean: [f32; 2],
    /// The irradiance on a surface facing it in the opening, for the air.
    pub light: [f32; 3],
    /// How many times that a surface gets, and how far the light spreads a unit of its way then (the tangent).
    pub falls: [f32; 2],
}

impl Shaft {
    /// `look`: its opening is looked at anew.
    fn words(&self, look: bool) -> [u32; SHAFT_WORDS] {
        let ([ax, ay, az], [dx, dy, dz], [ux, uy, uz], [vx, vy, vz], [r, g, b]) = (self.a, self.axis, self.u, self.v, self.light);
        let ([a0, a1], [b0, b1], [lu, lv]) = (self.half_a, self.half_b, self.lean);
        [ax, ay, az, self.length, dx, dy, dz, lu, ux, uy, uz, lv, vx, vy, vz, if look { 1.0 } else { 0.0 }, a0, a1, b0, b1, r, g, b, 0.0, self.falls[0], self.falls[1].max(0.0), 0.0, 0.0].map(f32::to_bits)
    }
}

fn volume(device: &wgpu::Device, label: &str, size: [u32; 3]) -> TextureView {
    volume_of(device, label, size, FORMAT)
}

fn volume_of(device: &wgpu::Device, label: &str, [width, height, depth_or_array_layers]: [u32; 3], format: TextureFormat) -> TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width, height, depth_or_array_layers },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format,
            usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

fn row(device: &wgpu::Device) -> wgpu::Buffer {
    let usage = wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST;
    device.create_buffer(&wgpu::BufferDescriptor { label: Some("pt_fog"), size: 4 * MEDIUM_WORDS as u64, usage, mapped_at_creation: false })
}

/// The finished air of a frame, as the composite reads it.
pub struct Air {
    pub(crate) row: wgpu::Buffer,
    pub(crate) sum: TextureView,
    /// The same less the sun's light, which is told pixel by pixel in `rays`.
    pub(crate) rest: TextureView,
    pub(crate) rays: TextureView,
    pub(crate) sampler: wgpu::Sampler,
}

impl Air {
    fn new(device: &wgpu::Device, cells: [u32; 3]) -> Air {
        Air { row: row(device), sum: volume(device, "pt_fog_sum", cells), rest: volume(device, "pt_fog_rest", cells), rays: texture(device, "pt_fog_rays", [1; 2], FORMAT), sampler: linear(device, "pt_fog") }
    }

    /// None at all: a row of zeros says the grid ends at the eye.
    pub fn clear(device: &wgpu::Device) -> Air {
        Air::new(device, [1; 3])
    }

    /// The light added up (rgb) and the share let through (a), cell by cell.
    pub fn sum(&self) -> &TextureView {
        &self.sum
    }

    /// The sun's light in it, each second pixel's: another texture when the picture's size changes.
    pub fn rays(&self) -> &TextureView {
        &self.rays
    }
}

/// Which openings are looked at anew: those that moved or are new, and one more in turn, for what changes in them
/// unasked (a scene still loading, a finer texture, a shutter): each frame while they are new, then every
/// [`LOOKS_EVERY`]th.
#[derive(Default)]
struct Looks {
    held: Vec<Shaft>,
    next: usize,
    /// Frames since one was new.
    calm: u32,
}

const LOOKS_EVERY: u32 = 8;
/// So many frames an opening is new: its textures come in then.
const LOOKS_NEW: u32 = 300;

impl Looks {
    fn take(&mut self, shafts: &[Shaft]) -> Vec<bool> {
        let same = |a: &Shaft, b: &Shaft| Shaft { light: b.light, falls: b.falls, ..*a } == *b;
        let mut out: Vec<bool> = shafts.iter().enumerate().map(|(i, s)| !self.held.get(i).is_some_and(|h| same(h, s))).collect();
        self.calm = if out.contains(&true) { 0 } else { self.calm.saturating_add(1) };
        if !out.is_empty() && (self.calm < LOOKS_NEW || self.calm.is_multiple_of(LOOKS_EVERY)) {
            self.next = (self.next + 1) % out.len();
            out[self.next] = true;
        }
        self.held = shafts.to_vec();
        out
    }
}

/// A room's windows: 16 MiB.
pub struct Windows {
    /// A row of length 0 ends them.
    shafts: wgpu::Buffer,
    looks: Looks,
    /// Whether one is looked at this frame.
    looking: bool,
    /// What of each opening lets light in: as the rays found it, and spread.
    seen: TextureView,
    panes: TextureView,
    sampler: wgpu::Sampler,
    /// The kernels' own group has the air's row, of which the looks take nothing.
    row: wgpu::Buffer,
}

impl Windows {
    pub fn new(device: &wgpu::Device) -> Windows {
        Windows::sized(device, [PANES, PANES, MOST_SHAFTS as u32])
    }

    /// None at all: the rows are zeros.
    pub(crate) fn none(device: &wgpu::Device) -> Windows {
        Windows::sized(device, [1; 3])
    }

    fn sized(device: &wgpu::Device, map: [u32; 3]) -> Windows {
        let usage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        Windows {
            shafts: device.create_buffer(&wgpu::BufferDescriptor { label: Some("pt_shafts"), size: 4 * (SHAFT_WORDS * MOST_SHAFTS) as u64, usage, mapped_at_creation: false }),
            looks: Looks::default(),
            looking: false,
            seen: volume(device, "pt_fog_panes", map),
            panes: volume(device, "pt_fog_panes_soft", map),
            sampler: linear(device, "pt_windows"),
            row: row(device),
        }
    }

    /// The frame's windows, the first [`MOST_SHAFTS`].
    pub fn write(&mut self, queue: &wgpu::Queue, shafts: &[Shaft]) {
        let shafts = &shafts[..shafts.len().min(MOST_SHAFTS)];
        let looks = self.looks.take(shafts);
        self.looking = looks.contains(&true);
        let mut words: Vec<u32> = shafts.iter().zip(looks).flat_map(|(s, look)| s.words(look)).collect();
        if shafts.len() < MOST_SHAFTS {
            words.extend([0; SHAFT_WORDS]);
        }
        queue.write_buffer(&self.shafts, 0, &bytes(&words));
    }

    fn count(&self) -> usize {
        self.looks.held.len()
    }

    /// `pt_shafts`, `pt_light_panes`, `pt_light_sampler`.
    pub(crate) fn resources(&self) -> [BindingResource<'_>; 3] {
        [self.shafts.as_entire_binding(), BindingResource::TextureView(&self.panes), BindingResource::Sampler(&self.sampler)]
    }
}

fn linear(device: &wgpu::Device, label: &str) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor { label: Some(label), mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() })
}

/// The grid's textures: 129 MiB, and the sun's rays: 2 for a picture of 1280 x 720.
pub struct Fog {
    air: Air,
    reach: TextureView,
    light: [TextureView; 2],
    /// The mean light from every side, whichever way the air scatters it: what lights smoke and dust.
    mean: [TextureView; 2],
    /// The share of the windows' light that gets to each cell.
    clear: [TextureView; 2],
    /// What the sun's light meets first.
    sun: TextureView,
    /// How much of it gets to each place, and spread one way; the first in the end spread both ways.
    about: [TextureView; 2],
    /// What each slice of a column sends of the sun's light, were nothing in its way; and the rays before they are
    /// smoothed, for a picture of `size`.
    due: TextureView,
    raw: TextureView,
    size: [u32; 2],
    sunny: bool,
    /// Which of `light`, `mean` and `clear` the last frame wrote.
    last: usize,
    /// Frames since the last reset, up to [`NEW_FRAMES`].
    age: u32,
}

impl Fog {
    pub fn new(device: &wgpu::Device) -> Fog {
        Fog {
            air: Air::new(device, SUM_CELLS),
            reach: texture(device, "pt_fog_reach", [CELLS[0], CELLS[1]], REACH_FORMAT),
            light: ["pt_fog_light_a", "pt_fog_light_b"].map(|label| volume(device, label, CELLS)),
            mean: ["pt_fog_mean_a", "pt_fog_mean_b"].map(|label| volume(device, label, CELLS)),
            clear: ["pt_fog_clear_a", "pt_fog_clear_b"].map(|label| volume(device, label, CELLS)),
            sun: volume_of(device, "pt_fog_sun", [SUN_TEXELS, SUN_TEXELS, SUN_MAPS], REACH_FORMAT),
            about: ["pt_fog_about", "pt_fog_about_x"].map(|label| volume(device, label, ABOUT_CELLS)),
            due: volume(device, "pt_fog_due", SUM_CELLS),
            raw: texture(device, "pt_fog_rays_raw", [1; 2], RAW),
            size: [1; 2],
            sunny: false,
            last: 0,
            age: 0,
        }
    }

    /// The frame's row; `reset`: nothing of the frame before is taken. `windows`: as given to [`Fogger::record`].
    pub fn write(&mut self, queue: &wgpu::Queue, medium: &Medium, windows: Option<&Windows>, reset: bool) {
        self.sunny = medium.sun > 0.0;
        self.age = if reset { 0 } else { (self.age + 1).min(NEW_FRAMES) };
        let flags = if reset { RESET } else { 0 } | if self.age < NEW_FRAMES { NEW } else { 0 };
        queue.write_buffer(&self.air.row, 0, &bytes(&medium.words(windows.map_or(0, Windows::count), flags)));
    }

    /// The textures for a picture of `size`.
    fn hold(&mut self, device: &wgpu::Device, size: [u32; 2]) {
        if self.size != size {
            let half = size.map(|v| v.div_ceil(2));
            self.air.rays = texture(device, "pt_fog_rays", half, FORMAT);
            self.raw = texture(device, "pt_fog_rays_raw", half, RAW);
            self.size = size;
        }
    }

    pub fn air(&self) -> &Air {
        &self.air
    }

    /// The mean light in each cell (rgb, times a: how much is known of it), as the next [`Fogger::record`]
    /// leaves it.
    pub fn mean_next(&self) -> &TextureView {
        &self.mean[1 - self.last]
    }
}

/// The kernels.
pub struct Fogger {
    panes: Kernel,
    soft: Kernel,
    reach: Kernel,
    light: Kernel,
    sum: Kernel,
    sun: Kernel,
    about: Kernel,
    about_x: Kernel,
    about_y: Kernel,
    rays: Kernel,
    rays_soft: Kernel,
    no_windows: Windows,
}

impl Fogger {
    /// As [`crate::trace::Tracer::new`].
    pub fn new(device: &wgpu::Device, scene: &wgpu::BindGroupLayout, arrays: &wgpu::BindGroupLayout, library: &[&str], cache: Option<&wgpu::PipelineCache>) -> Result<Fogger, String> {
        let aimed = aim::layout(device);
        let rows = || Entries::new(ShaderStages::COMPUTE).uniform();
        let reach = rows().textures(1, TextureSampleType::Depth).outputs(&[REACH_FORMAT]);
        let light = rows().read().volume().sampler().floats(1).volume().volume_output(FORMAT).volume().volume_output(FORMAT).volume().volume_output(FORMAT).volume_loads(SUN_AT);
        let panes = rows().read().volume_output(FORMAT);
        let soft = rows().read().volume().volume_output(FORMAT);
        let sum = rows().read().volume().sampler().volume().volume().volume_output(FORMAT).volume_output(FORMAT).volume_output(FORMAT).volume().volume_loads(SUN_AT);
        let sun = rows().volume_output(REACH_FORMAT);
        let about = rows().volume_output(FORMAT).volume_loads(SUN_AT);
        let spread = rows().volume().volume_output(FORMAT);
        let rays = rows().textures(1, TextureSampleType::Depth).volume().sampler().outputs(&[RAW]).volume().volume_loads(SUN_AT);
        let rays_soft = rows().textures(1, TextureSampleType::Depth).floats(1).sampler().outputs(&[FORMAT]);
        let make = |entry: &'static str, entries: &Entries| Kernel::new(device, entry, entry, fog_text(library), entries, &[scene, arrays, &aimed], cache);
        Ok(Fogger { panes: make("pt_fog_panes", &panes)?, soft: make("pt_fog_panes_soft", &soft)?, reach: make("pt_fog_reach", &reach)?, light: make("pt_fog_light", &light)?, sum: make("pt_fog_sum", &sum)?, sun: make("pt_fog_sun", &sun)?, about: make("pt_fog_about", &about)?, about_x: make("pt_fog_about_x", &spread)?, about_y: make("pt_fog_about_y", &spread)?, rays: make("pt_fog_rays", &rays)?, rays_soft: make("pt_fog_rays_soft", &rays_soft)?, no_windows: Windows::none(device) })
    }

    /// Looks at the openings whose turn it is, after [`Windows::write`] and ahead of the tracer. `groups` as for
    /// [`Fogger::record`].
    pub fn look(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, groups: [&wgpu::BindGroup; 3], windows: &Windows) {
        if !windows.looking {
            return;
        }
        let view = BindingResource::TextureView;
        let rows = || vec![frame.as_entire_binding(), windows.row.as_entire_binding(), windows.shafts.as_entire_binding(), view(&windows.seen)];
        let size = [PANES.div_ceil(8), PANES.div_ceil(8), windows.count() as u32];
        run(device, encoder, &self.panes, rows(), groups, size);
        run(device, encoder, &self.soft, [rows(), vec![view(&windows.panes)]].concat(), groups, size);
    }

    /// The frame's light in the air, after [`Fog::write`] and the tracer, up to the surfaces' depth, whose drawn part is
    /// `size` wide and high. `groups`: the
    /// scene's, its arrays' and [`crate::aim::Aim::group`]'s. A frame left out must be followed by one that is
    /// written with `reset`.
    pub fn record(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, groups: [&wgpu::BindGroup; 3], (depth, size, windows): (&TextureView, [u32; 2], Option<&Windows>), fog: &mut Fog) {
        fog.hold(device, size);
        let view = BindingResource::TextureView;
        let rows = || vec![frame.as_entire_binding(), fog.air.row.as_entire_binding()];
        let windows = || windows.unwrap_or(&self.no_windows).resources().to_vec();
        let (old, new) = (&fog.light[fog.last], &fog.light[1 - fog.last]);
        let mut run = |kernel: &Kernel, own: Vec<BindingResource<'_>>, size: [u32; 3]| {
            let reads_sun = [&self.light, &self.sum, &self.rays, &self.about].iter().any(|k| std::ptr::eq(*k, kernel));
            let mut own: Vec<_> = rows().into_iter().chain(own).enumerate().map(|(i, resource)| wgpu::BindGroupEntry { binding: i as u32, resource }).collect();
            if reads_sun {
                own.push(wgpu::BindGroupEntry { binding: SUN_AT, resource: view(&fog.sun) });
            }
            let own = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some(kernel.label), layout: &kernel.layout, entries: &own });
            kernel.dispatch(encoder, &[&own, groups[0], groups[1], groups[2]], size);
        };
        if fog.sunny {
            run(&self.sun, vec![view(&fog.sun)], [SUN_TEXELS.div_ceil(8), SUN_TEXELS.div_ceil(8), SUN_MAPS]);
            let [x, y, z] = ABOUT_CELLS;
            let size = [x.div_ceil(8), y.div_ceil(8), z];
            let [whole, across] = &fog.about;
            run(&self.about, vec![view(whole)], size);
            run(&self.about_x, vec![view(whole), view(across)], size);
            run(&self.about_y, vec![view(across), view(whole)], size);
        }
        let [x, y, z] = CELLS;
        run(&self.reach, vec![view(depth), view(&fog.reach)], [x.div_ceil(8), y.div_ceil(8), 1]);
        run(
            &self.light,
            [windows(), vec![view(&fog.reach), view(old), view(new), view(&fog.mean[fog.last]), view(&fog.mean[1 - fog.last]), view(&fog.clear[fog.last]), view(&fog.clear[1 - fog.last])]].concat(),
            [x.div_ceil(4), y.div_ceil(4), z.div_ceil(4)],
        );
        let [x, y, _] = SUM_CELLS;
        run(&self.sum, [windows(), vec![view(new), view(&fog.clear[1 - fog.last]), view(&fog.air.sum), view(&fog.air.rest), view(&fog.due), view(&fog.about[0])]].concat(), [x.div_ceil(8), y.div_ceil(8), 1]);
        if fog.sunny {
            let sampler = || BindingResource::Sampler(&fog.air.sampler);
            let half = [size[0].div_ceil(16), size[1].div_ceil(16), 1];
            run(&self.rays, vec![view(depth), view(&fog.due), sampler(), view(&fog.raw), view(&fog.about[0])], half);
            run(&self.rays_soft, vec![view(depth), view(&fog.raw), sampler(), view(&fog.air.rays)], half);
        }
        fog.last = 1 - fog.last;
    }
}

fn run(device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, kernel: &Kernel, own: Vec<BindingResource<'_>>, [scene, arrays, aimed]: [&wgpu::BindGroup; 3], size: [u32; 3]) {
    let own = group(device, kernel.label, &kernel.layout, own);
    kernel.dispatch(encoder, &[&own, scene, arrays, aimed], size);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::tests::{EMPTY_LIBRARY, validated};

    const ROOM: Medium = Medium {
        end: 4000.0, thins: 4000.0, near: 300.0, albedo: 0.95, extinction: 1.5e-4, phase: 0.5, height: 0.0, ground: 0.0, wisps: 0.6, smoke: 1.0, smoke_room: [1.0; 2], even: 0.15, room: 1.0, sky: 1.0, beams: 1.0, halves: 0.0, bank: Bank { near: 0.0, extinction: 0.0, light: [0.0; 3], scatters: 0.0, tints: 0.0, height: 0.0, clear: 0.0, turns: 0.0, goes_on: 0.0, soft: 0.0 }, dust: 1e-5, dust_height: 900.0, patches: 0.8, dust_albedo: [0.95, 0.88, 0.76], rays: 1.0, sun: 1.0, shafts: Shafts { contrast: 1.0, more: 1.0, near: 1000.0, far: 0.0 },
        pane_spread: 0.02, begins: 300.0, drift: [1.0, 2.0, 3.0],
        share: 0.08, quick_share: 0.25, candidates: 12,
    };

    #[test]
    fn the_kernels_are_valid_and_their_rows_as_long_as_the_shaders() {
        let module = validated("fog", &fog_text(&[EMPTY_LIBRARY]));
        for (name, words) in [("PtFog", MEDIUM_WORDS), ("PtShaft", SHAFT_WORDS)] {
            let found = module.types.iter().find(|(_, t)| t.name.as_deref() == Some(name)).map(|(_, t)| &t.inner);
            assert!(matches!(found, Some(naga::TypeInner::Struct { span, .. }) if *span as usize == 4 * words), "{name}: {found:?}");
        }
        for (name, [x, y, z]) in [("PT_FOG_CELLS", CELLS), ("PT_FOG_SUM_CELLS", SUM_CELLS)] {
            assert!(GRID.contains(&format!("const {name}: vec3<u32> = vec3({x}u, {y}u, {z}u);")));
        }
        let [x, y, z] = ABOUT_CELLS;
        assert!(FOG.contains(&format!("const PT_ABOUT_CELLS: vec3<u32> = vec3({x}u, {y}u, {z}u);")));
        assert!(FOG.contains(&format!("const PT_SUN_TEXELS: u32 = {SUN_TEXELS}u;")) && FOG.contains(&format!("const PT_SUN_MAPS: u32 = {SUN_MAPS}u;")));
        assert!(GRID.contains(&format!("const PT_FOG_RESET: u32 = {RESET}u;")));
        assert!(GRID.contains(&format!("const PT_FOG_NEW: u32 = {NEW}u;")));
    }

    #[test]
    fn the_grid_ends_where_it_says_and_starts_fine() {
        let w = ROOM.words(3, RESET).map(f32::from_bits);
        let depth = |slice: f32| w[0] * ((w[1] * slice).exp() - 1.0);
        assert!((depth(CELLS[2] as f32) - ROOM.end).abs() < 0.5);
        assert!(depth(1.0) < 15.0, "{}", depth(1.0));
        assert_eq!((w[15], ROOM.words(0, RESET | NEW)[24], ROOM.words(0, 0)[24]), (3.0, RESET | NEW, 0));
    }

    #[test]
    fn an_opening_is_looked_at_when_it_is_new_and_then_in_turn() {
        assert!(FOG.contains(&format!("const PT_PANES: u32 = {PANES}u;")));
        assert!(WINDOW.contains(&format!("const PT_MOST_SHAFTS: u32 = {MOST_SHAFTS}u;")));
        let at = |x: f32| Shaft { a: [x, 0.0, 0.0], ..Shaft::default() };
        let mut looks = Looks::default();
        assert_eq!(looks.take(&[at(0.0), at(1.0), at(2.0)]), [true; 3]);
        let mut seen = [0; 3];
        for hour in 0..3 {
            // Another hour's light is no other opening.
            let now = [0.0, 1.0, 2.0].map(|x| Shaft { light: [hour as f32; 3], ..at(x) });
            looks.take(&now).iter().zip(&mut seen).for_each(|(look, n)| *n += u32::from(*look));
        }
        assert_eq!(seen, [1; 3]);
        let known = [at(0.0), at(1.0), at(2.0)];
        for _ in 0..LOOKS_NEW {
            looks.take(&known);
        }
        let later: usize = (0..3 * LOOKS_EVERY).map(|_| looks.take(&known).iter().filter(|look| **look).count()).sum();
        assert_eq!(later, 3, "once each, one in so many frames");
        assert!(looks.take(&[at(0.0), at(9.0), at(2.0)])[1]);
        assert!(looks.take(&[]).is_empty());
    }

    /// The design's rule: dust, not haze.
    #[test]
    fn ten_metres_of_a_room_hide_little() {
        let hidden = 1.0 - (-ROOM.extinction * 700.0f32).exp();
        assert!((0.03..0.14).contains(&hidden), "{hidden}");
    }
}
