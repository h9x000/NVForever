//! The slots of `pt_textures` over the renderer's images.

use super::translate::StandIn;
use bevy::image::{ImageAddressMode, ImageSampler};
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    AddressMode, Extent3d, FilterMode, MipmapFilterMode, Sampler, SamplerDescriptor, TextureDataOrder, TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension, TextureViewId,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use std::collections::HashMap;

/// Slots looked at again each frame for a view the streaming has put in place of the one shown:
/// all of a few thousand within a third of a second or so. The view shown until then keeps its texture alive.
const SWEEP: usize = 128;

#[derive(Default)]
struct Slot {
    /// None: free.
    key: Option<(AssetId<Image>, StandIn)>,
    users: u32,
    /// The image's own view as shown; none: the stand-in is.
    shown: Option<TextureViewId>,
}

#[derive(Default)]
pub(super) struct Slots {
    slots: Vec<Slot>,
    views: Vec<Option<TextureView>>,
    of: HashMap<(AssetId<Image>, StandIn), u32>,
    free: Vec<u32>,
    /// Slots whose image is not there yet.
    waiting: Vec<u32>,
    sweep: usize,
    stand_ins: Option<[TextureView; 4]>,
    generation: u64,
}

impl Slots {
    pub(super) fn views(&self) -> &[Option<TextureView>] {
        &self.views
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation
    }

    /// Slots that show their image, and those that wait for it.
    pub(super) fn counts(&self) -> (usize, usize) {
        let used = self.slots.iter().filter(|s| s.key.is_some());
        let (all, shown) = used.fold((0, 0), |(all, shown), s| (all + 1, shown + usize::from(s.shown.is_some())));
        (shown, all - shown)
    }

    /// The slot of `image`, taken once more. Past the kernels' most textures: slot 0's, whatever it is.
    pub(super) fn take(&mut self, image: AssetId<Image>, stand_in: StandIn) -> u32 {
        let key = (image, stand_in);
        if let Some(&at) = self.of.get(&key) {
            self.slots[at as usize].users += 1;
            return at;
        }
        let at = match self.free.pop() {
            Some(at) => at,
            None if self.slots.len() < nvf_pathtrace::MOST_TEXTURES as usize => {
                self.slots.push(Slot::default());
                self.views.push(None);
                (self.slots.len() - 1) as u32
            }
            None => {
                self.slots[0].users += 1;
                return 0;
            }
        };
        self.slots[at as usize] = Slot { key: Some(key), users: 1, shown: None };
        self.views[at as usize] = None;
        self.of.insert(key, at);
        self.waiting.push(at);
        at
    }

    pub(super) fn release(&mut self, at: u32) {
        let slot = &mut self.slots[at as usize];
        slot.users = slot.users.saturating_sub(1);
        if slot.users > 0 {
            return;
        }
        if let Some(key) = slot.key.take() {
            self.of.remove(&key);
            // The view goes with the slot: a stand-in takes its place at the next look.
            slot.shown = None;
            self.views[at as usize] = None;
            self.waiting.push(at);
            self.free.push(at);
        }
    }

    /// Show each image's present view: of every slot that waits, and of a share of the others.
    pub(super) fn follow(&mut self, images: &RenderAssets<GpuImage>, device: &RenderDevice, queue: &RenderQueue) {
        let features = device.features();
        self.stand_ins.get_or_insert_with(|| stand_ins(device, queue));
        let mut look = std::mem::take(&mut self.waiting);
        let count = self.slots.len();
        let from = self.sweep;
        look.extend((0..count.min(SWEEP)).map(|k| ((from + k) % count) as u32));
        self.sweep = if count == 0 { 0 } else { (from + SWEEP) % count };
        look.sort_unstable();
        look.dedup();
        self.look(&look, |id| images.get(id).filter(|i| bindable(i, features)).map(|i| &i.texture_view));
    }

    /// `slots` once each.
    fn look<'a>(&mut self, slots: &[u32], view_of: impl Fn(AssetId<Image>) -> Option<&'a TextureView>) {
        let mut changed = false;
        for &at in slots {
            let slot = &mut self.slots[at as usize];
            let found = slot.key.and_then(|(image, _)| view_of(image));
            let id = found.map(|f| f.id());
            if slot.key.is_some() && id.is_none() {
                self.waiting.push(at);
            }
            if id == slot.shown && self.views[at as usize].is_some() {
                continue;
            }
            slot.shown = id;
            let stand_in = slot.key.map_or(StandIn::White, |k| k.1);
            self.views[at as usize] = found.cloned().or_else(|| Some(self.stand_ins.as_ref()?[stand_in as usize].clone()));
            changed = true;
        }
        self.generation += u64::from(changed);
    }
}

/// Whether `pt_textures` can hold an image: a plain 2D view that a filtering sampler reads.
fn bindable(image: &GpuImage, features: bevy::render::settings::WgpuFeatures) -> bool {
    let d = &image.texture_descriptor;
    let plain = image.texture_view_descriptor.as_ref().and_then(|v| v.dimension).is_none_or(|v| v == TextureViewDimension::D2);
    d.dimension == TextureDimension::D2
        && d.size.depth_or_array_layers == 1
        && d.sample_count == 1
        && d.usage.contains(TextureUsages::TEXTURE_BINDING)
        && plain
        && d.format.sample_type(None, Some(features)) == Some(TextureSampleType::Float { filterable: true })
}

/// What a missing texture reads as, in [`StandIn`]'s order.
const STAND_INS: [[u8; 4]; 4] = [[255, 255, 255, 255], [128, 128, 255, 255], [0, 0, 0, 0], [255, 255, 0, 255]];

fn stand_ins(device: &RenderDevice, queue: &RenderQueue) -> [TextureView; 4] {
    STAND_INS.map(|texel| {
        let texture = device.create_texture_with_data(
            queue,
            &TextureDescriptor {
                label: Some("pt_stand_in"),
                size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            },
            TextureDataOrder::default(),
            &texel,
        );
        texture.create_view(&TextureViewDescriptor::default())
    })
}

/// The sampler an image's own stands for (nvf_pathtrace::SAMPLERS: u + 2 v, clamp 1). The run's
/// default sampler repeats (main.rs); a mirrored axis repeats here.
pub(super) fn sampler_of(sampler: &ImageSampler) -> u32 {
    let ImageSampler::Descriptor(d) = sampler else { return 0 };
    let clamps = |m: ImageAddressMode| u32::from(matches!(m, ImageAddressMode::ClampToEdge | ImageAddressMode::ClampToBorder));
    clamps(d.address_mode_u) + 2 * clamps(d.address_mode_v)
}

pub(super) fn samplers(device: &RenderDevice) -> Vec<Sampler> {
    let mode = |clamp: bool| if clamp { AddressMode::ClampToEdge } else { AddressMode::Repeat };
    (0..nvf_pathtrace::SAMPLERS)
        .map(|k| {
            device.create_sampler(&SamplerDescriptor {
                label: Some("pt_sampler"),
                address_mode_u: mode(k & 1 != 0),
                address_mode_v: mode(k & 2 != 0),
                mag_filter: FilterMode::Linear,
                min_filter: FilterMode::Linear,
                mipmap_filter: MipmapFilterMode::Linear,
                ..Default::default()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::uuid::Uuid;
    use bevy::image::ImageSamplerDescriptor;

    fn image(n: u128) -> AssetId<Image> {
        AssetId::Uuid { uuid: Uuid::from_u128(n) }
    }

    #[test]
    fn an_image_has_one_slot_a_stand_in_until_its_last_user_goes() {
        let mut s = Slots::default();
        let a = s.take(image(1), StandIn::White);
        assert_eq!(s.take(image(1), StandIn::White), a);
        let n = s.take(image(1), StandIn::Flat);
        assert_ne!(n, a, "another stand-in, another slot");
        s.release(a);
        assert_eq!(s.take(image(1), StandIn::White), a, "still held once");
        s.release(a);
        s.release(a);
        assert_eq!(s.take(image(2), StandIn::White), a, "free, and taken again");
        assert_eq!(s.of.len(), 2);
    }

    #[test]
    fn an_image_that_is_not_there_is_waited_for() {
        let mut s = Slots::default();
        let a = s.take(image(1), StandIn::White);
        let waiting = std::mem::take(&mut s.waiting);
        s.look(&waiting, |_| None);
        assert_eq!(s.waiting, [a]);
        assert_eq!(s.counts(), (0, 1));
        s.release(a);
        let waiting = std::mem::take(&mut s.waiting);
        s.look(&waiting, |_| panic!("a free slot has no image"));
        assert!(s.waiting.is_empty());
    }

    #[test]
    fn past_the_most_textures_the_first_slot_stands_in() {
        let mut s = Slots::default();
        for n in 0..u128::from(nvf_pathtrace::MOST_TEXTURES) {
            s.take(image(n), StandIn::White);
        }
        assert_eq!(s.take(image(1 << 40), StandIn::White), 0);
        assert_eq!(s.slots[0].users, 2);
        s.release(0);
        assert!(s.slots[0].key.is_some());
    }

    #[test]
    fn samplers_are_known_by_their_address_modes() {
        let of = |u, v| sampler_of(&ImageSampler::Descriptor(ImageSamplerDescriptor { address_mode_u: u, address_mode_v: v, ..default() }));
        use ImageAddressMode::*;
        assert_eq!([of(Repeat, Repeat), of(ClampToEdge, Repeat), of(Repeat, ClampToEdge), of(ClampToEdge, ClampToEdge), of(MirrorRepeat, Repeat)], [0, 1, 2, 3, 0]);
        assert_eq!(sampler_of(&ImageSampler::Default), 0);
    }
}
