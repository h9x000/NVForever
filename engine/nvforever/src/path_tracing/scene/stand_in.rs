//! STAND-INS for parts M (`materials::MaterialTable`, `lights::LightTable`): the signatures of the
//! plan's hand-over, with just enough behind them to hold cut-out shapes against the picture. On
//! merging: scene.rs takes the real ones in its one `use` and its one shader text, and this file and
//! stand_in.wgsl go.

use super::gather::Shapes;
use super::SceneOrigin;
use bevy::asset::UntypedAssetId;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{Sampler, TextureView};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};
use nvf_assets::NifMaterial;
use nvf_pathtrace::layout::{self, Info, Material, FLAG_ALPHA_TEST, FLAG_CULL_BACK, FLAG_DOUBLE_SIDED, MATERIAL_WORDS, NONE};
use std::collections::HashMap;

/// material.wgsl's stand-in: `pt_alpha_solid` alone.
pub(super) const MATERIAL_WGSL: &str = include_str!("stand_in.wgsl");

#[derive(Resource)]
pub(crate) struct MaterialTable {
    rows: HashMap<UntypedAssetId, (u32, u32)>,
    words: Vec<u32>,
    dirty: bool,
    buffer: wgpu::Buffer,
    extra: wgpu::Buffer,
    images: Vec<AssetId<Image>>,
    by_image: HashMap<AssetId<Image>, u32>,
    views: Vec<Option<TextureView>>,
    samplers: Vec<Sampler>,
}

impl MaterialTable {
    /// The row of a material and its `PtMaterial` flags; none before the table has it.
    pub(crate) fn row_of(&self, material: UntypedAssetId) -> Option<(u32, u32)> {
        self.rows.get(&material).copied()
    }

    pub(crate) fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }

    pub(crate) fn extra(&self) -> &wgpu::Buffer {
        &self.extra
    }

    pub(crate) fn textures(&self) -> &[Option<TextureView>] {
        &self.views
    }

    pub(crate) fn samplers(&self) -> &[Sampler] {
        &self.samplers
    }

    fn put(&mut self, id: UntypedAssetId, base: &StandardMaterial, cut: f32, one_sided: bool) {
        if self.rows.contains_key(&id) {
            return;
        }
        let cutoff = match base.alpha_mode {
            AlphaMode::Mask(c) => c.max(cut),
            _ => cut,
        };
        let texture = base.base_color_texture.as_ref().map_or(NONE, |t| {
            *self.by_image.entry(t.id()).or_insert_with(|| {
                self.images.push(t.id());
                self.images.len() as u32 - 1
            })
        });
        let flags = if cutoff > 0.0 { FLAG_ALPHA_TEST } else { 0 }
            | if base.double_sided { FLAG_DOUBLE_SIDED } else { 0 }
            | if one_sided && base.cull_mode == Some(bevy::render::render_resource::Face::Back) { FLAG_CULL_BACK } else { 0 };
        let m = base.uv_transform.matrix2;
        let t = base.uv_transform.translation;
        let c = base.base_color.to_linear();
        let row = Material { flags, base_tex: texture, base: [c.red, c.green, c.blue, c.alpha], cutoff, uv_x: [m.x_axis.x, m.y_axis.x, t.x], uv_y: [m.x_axis.y, m.y_axis.y, t.y], ..Material::default() };
        self.rows.insert(id, ((self.words.len() / MATERIAL_WORDS) as u32, flags));
        self.words.extend(row.words());
        self.dirty = true;
    }
}

#[derive(Resource)]
pub(crate) struct LightTable {
    info: wgpu::Buffer,
    lamps: wgpu::Buffer,
    sky: (TextureView, Sampler),
}

impl LightTable {
    pub(crate) fn info(&self) -> &wgpu::Buffer {
        &self.info
    }

    pub(crate) fn lamps(&self) -> &wgpu::Buffer {
        &self.lamps
    }

    pub(crate) fn sky(&self) -> (TextureView, Sampler) {
        self.sky.clone()
    }
}

pub(super) fn build(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
    render
        .add_systems(ExtractSchedule, take.after(super::SceneSystems::Extract).run_if(resource_exists::<MaterialTable>))
        .add_systems(Render, write.in_set(RenderSystems::PrepareResources).run_if(resource_exists::<MaterialTable>));
}

/// Both tables, empty but for row 0.
pub(super) fn tables(device: &RenderDevice) -> (MaterialTable, LightTable) {
    let d = device.wgpu_device();
    let storage = |size| d.create_buffer(&wgpu::BufferDescriptor { label: Some("pt_stand_in"), size, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
    let sampler = |i: usize| {
        let mode = |clamp: bool| if clamp { wgpu::AddressMode::ClampToEdge } else { wgpu::AddressMode::Repeat };
        device.create_sampler(&wgpu::SamplerDescriptor { address_mode_u: mode(i & 1 != 0), address_mode_v: mode(i & 2 != 0), mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..default() })
    };
    let sky = d.create_texture(&wgpu::TextureDescriptor {
        label: Some("pt_stand_in"),
        size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 6 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let sky = sky.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::Cube), ..default() });
    let materials = MaterialTable {
        rows: HashMap::new(),
        words: Material::default().words().to_vec(),
        dirty: true,
        buffer: storage(4 * MATERIAL_WORDS as u64),
        extra: storage(16),
        images: Vec::new(),
        by_image: HashMap::new(),
        views: Vec::new(),
        samplers: (0..4).map(sampler).collect(),
    };
    (materials, LightTable { info: storage(4 * layout::INFO_WORDS as u64), lamps: storage(4 * layout::LAMP_WORDS as u64), sky: (sky.into(), sampler(3)) })
}


fn take(
    shapes: Res<Shapes>,
    mut table: ResMut<MaterialTable>,
    nif: Extract<Option<Res<Assets<NifMaterial>>>>,
    land: Extract<Option<Res<Assets<crate::terrain::TerrainMaterial>>>>,
    leaf: Extract<Option<Res<Assets<crate::tree::LeafMaterial>>>>,
    bark: Extract<Option<Res<Assets<crate::tree::BarkMaterial>>>>,
    codemod: Extract<Option<Res<Assets<crate::codemod_gltf_pbr::CodemodPbrMaterial>>>>,
) {
    for slot in &shapes.changed {
        let Some(id) = shapes.slots[*slot as usize].as_ref().map(|s| s.material) else { continue };
        if let Some(m) = id.try_typed().ok().and_then(|id| nif.as_ref()?.get(id)) {
            table.put(id, &m.base, m.extension.alpha_cut, true);
        } else if let Some(m) = id.try_typed().ok().and_then(|id| land.as_ref()?.get(id)) {
            table.put(id, &m.base, 0.0, true);
        } else if let Some(m) = id.try_typed().ok().and_then(|id| leaf.as_ref()?.get(id)) {
            table.put(id, &m.base, 0.0, false);
        } else if let Some(m) = id.try_typed().ok().and_then(|id| bark.as_ref()?.get(id)) {
            table.put(id, &m.base, 0.0, true);
        } else if let Some(m) = id.try_typed().ok().and_then(|id| codemod.as_ref()?.get(id)) {
            table.put(id, &m.base, 0.0, true);
        }
    }
}

fn write(mut table: ResMut<MaterialTable>, lights: Res<LightTable>, origin: Res<SceneOrigin>, images: Res<RenderAssets<GpuImage>>, device: Res<RenderDevice>, queue: Res<RenderQueue>) {
    let table = &mut *table;
    if table.dirty {
        table.dirty = false;
        let bytes = layout::bytes(&table.words);
        if table.buffer.size() < bytes.len() as u64 {
            table.buffer = device.wgpu_device().create_buffer(&wgpu::BufferDescriptor {
                label: Some("pt_stand_in"),
                size: (bytes.len() as u64).next_power_of_two(),
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&table.buffer, 0, &bytes);
    }
    table.views = table.images.iter().map(|id| images.get(*id).map(|i| i.texture_view.clone())).collect();
    queue.write_buffer(&lights.info, 0, &layout::bytes(&Info { origin: origin.0.to_array(), ..Info::default() }.words()));
}
