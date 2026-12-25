//! The sky's cube with the clouds in it, moved a part of the way each frame (`sky.wgsl`).

use crate::trace::{Entries, Kernel, group};
use wgpu::{BindingResource, BindingType, ShaderStages, StorageTextureAccess, TextureFormat, TextureUsages, TextureView, TextureViewDimension};

const SKY: &str = include_str!("sky.wgsl");
const KEPT_FORMAT: TextureFormat = TextureFormat::Rgba32Float;
const SEEN_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
const WORDS: usize = 8;

/// `PtSkyBlend`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Blend {
    /// The flat cloud layers' light and the share of the sky they cover, where no composed cube is.
    pub layers: [f32; 3],
    pub cover: f32,
    /// The share of the way to the sky as it is now; 1: all of it.
    pub share: f32,
    /// What the composed cube's texels are to be multiplied by; none: there is no such cube.
    pub composed: Option<f32>,
    /// How much the clouds count: 0 the clear sky, 1 as they are.
    pub clouds: f32,
}

impl Blend {
    fn words(&self) -> [u32; WORDS] {
        let [r, g, b] = self.layers;
        [r, g, b, self.cover, self.share, f32::from(u8::from(self.composed.is_some())), self.composed.unwrap_or(0.0), self.clouds].map(f32::to_bits)
    }
}

/// The kernel and its cubes, `side` texels.
pub struct Sky {
    kernel: Kernel,
    row: wgpu::Buffer,
    before: wgpu::Texture,
    now: wgpu::Texture,
    seen: wgpu::Texture,
    side: u32,
}

fn faces(texture: &wgpu::Texture) -> TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor { dimension: Some(TextureViewDimension::D2Array), ..Default::default() })
}

impl Sky {
    pub fn new(device: &wgpu::Device, side: u32, cache: Option<&wgpu::PipelineCache>) -> Result<Sky, String> {
        let read = |e: Entries| e.with(BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: TextureViewDimension::D2Array, multisampled: false });
        let write = |e: Entries, format| e.with(BindingType::StorageTexture { access: StorageTextureAccess::WriteOnly, format, view_dimension: TextureViewDimension::D2Array });
        let entries = write(write(read(read(read(Entries::new(ShaderStages::COMPUTE)))), KEPT_FORMAT), SEEN_FORMAT);
        let kernel = Kernel::new(device, "pt_sky_blend", "pt_sky_blend", SKY.into(), &entries, &[], cache)?;
        crate::scoped(device, "the sky's cubes", || {
            let cube = |label, format, usage| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: side, height: side, depth_or_array_layers: 6 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
            };
            let row = device.create_buffer(&wgpu::BufferDescriptor { label: Some("pt_sky_blend"), size: 4 * WORDS as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
            Sky {
                kernel,
                row,
                before: cube("pt_sky_before", KEPT_FORMAT, TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST),
                now: cube("pt_sky_now", KEPT_FORMAT, TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC),
                seen: cube("pt_sky_seen", SEEN_FORMAT, TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING),
                side,
            }
        })
    }

    /// The cube the rays read (`pt_sky`), as the clear one: linear, its z turned.
    pub fn cube(&self) -> TextureView {
        self.seen.create_view(&wgpu::TextureViewDescriptor { label: Some("pt_sky_seen"), dimension: Some(TextureViewDimension::Cube), ..Default::default() })
    }

    /// One frame's step. `clear` and `composed`: the faces of the sky without clouds and with them; the
    /// latter is read where `blend.composed` says so.
    pub fn record(&self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, [clear, composed]: [&TextureView; 2], blend: &Blend) {
        queue.write_buffer(&self.row, 0, &crate::layout::bytes(&blend.words()));
        let (before, now, seen) = (faces(&self.before), faces(&self.now), faces(&self.seen));
        let view = BindingResource::TextureView;
        let own = group(device, "pt_sky_blend", &self.kernel.layout, vec![self.row.as_entire_binding(), view(clear), view(composed), view(&before), view(&now), view(&seen)]);
        let groups = self.side.div_ceil(8);
        self.kernel.dispatch(encoder, &[&own], [groups, groups, 6]);
        encoder.copy_texture_to_texture(self.now.as_image_copy(), self.before.as_image_copy(), self.now.size());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kernel_is_valid_and_its_row_as_long_as_the_shaders() {
        let module = crate::trace::tests::validated("sky", SKY);
        let (_, row) = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("PtSkyBlend")).expect("PtSkyBlend");
        assert!(matches!(row.inner, naga::TypeInner::Struct { span, .. } if span as usize == 4 * WORDS));
    }

    #[test]
    fn a_blend_says_whether_there_is_a_composed_cube() {
        let words = |composed| Blend { composed, clouds: 1.0, share: 0.5, ..Default::default() }.words().map(f32::from_bits);
        assert_eq!(words(None)[4..], [0.5, 0.0, 0.0, 1.0]);
        assert_eq!(words(Some(1.25))[4..], [0.5, 1.0, 1.25, 1.0]);
    }
}
