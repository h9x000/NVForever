//! What aims rays at light, made anew each frame ahead of the kernels that trace ([`Aim`],
//! contract.wgsl's group 3 as `aim.wgsl` declares it): the lamp grid (`lamp_grid.wgsl`).

use crate::layout::kernel;
use crate::trace::{COMMON, Entries, Kernel, group};
use wgpu::{BufferUsages, ShaderStages};

/// Group 3 and what reads it: after the contract, ahead of the kernel's own text.
pub const AIM: &str = include_str!("aim.wgsl");
const LAMP_GRID: &str = include_str!("lamp_grid.wgsl");

/// aim.wgsl's `PT_GRID_CELLS` and `PT_GRID_WORDS`, and the words ahead of the cells.
const GRID_CELLS: u32 = 32 * 16 * 32;
const GRID_WORDS: u32 = 16;
const GRID_HEAD: u32 = 8;
const GROUP: u32 = 64;

/// Group 3's buffers and the kernels that fill them.
pub struct Aim {
    lamps: Kernel,
    grid: wgpu::Buffer,
    group: wgpu::BindGroup,
}

/// Group 3's layout.
pub fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    Entries::storage(ShaderStages::COMPUTE).read().layout(device, "pt_aim")
}

fn grid_text() -> String {
    kernel(&[COMMON, AIM, LAMP_GRID])
}

impl Aim {
    /// `scene`: contract.wgsl's group 1 as the kernels that trace take it.
    pub(crate) fn new(device: &wgpu::Device, scene: &wgpu::BindGroupLayout, cache: Option<&wgpu::PipelineCache>) -> Result<Aim, String> {
        let entries = Entries::new(ShaderStages::COMPUTE).buffer();
        let lamps = Kernel::new(device, "pt_lamp_grid", "pt_lamp_grid", grid_text(), &entries, &[scene], cache)?;
        let (grid, group) = crate::scoped(device, "pt_aim", || {
            let grid = device.create_buffer(&wgpu::BufferDescriptor { label: Some("pt_lamp_grid"), size: 4 * u64::from(GRID_HEAD + 2 * GRID_CELLS * GRID_WORDS), usage: BufferUsages::STORAGE, mapped_at_creation: false });
            let group = group(device, "pt_aim", &layout(device), vec![grid.as_entire_binding()]);
            (grid, group)
        })?;
        Ok(Aim { lamps, grid, group })
    }

    /// The frame's, ahead of the first kernel that takes [`Self::group`].
    pub(crate) fn record(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, frame: &wgpu::Buffer, scene: &wgpu::BindGroup) {
        let own = group(device, "pt_lamp_grid", &self.lamps.layout, vec![frame.as_entire_binding(), self.grid.as_entire_binding()]);
        self.lamps.dispatch(encoder, &[&own, scene], [(2 * GRID_CELLS).div_ceil(GROUP), 1, 1]);
    }

    /// Group 3, for the frame's other kernels: right once the tracer has recorded.
    pub fn group(&self) -> &wgpu::BindGroup {
        &self.group
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::tests::validated;

    #[test]
    fn the_grid_is_as_long_as_the_shader_has_it() {
        let module = validated("lamp grid", &grid_text());
        let grid = module.types.iter().find(|(_, t)| t.name.as_deref() == Some("PtGrid")).expect("PtGrid").1;
        let naga::TypeInner::Struct { members, .. } = &grid.inner else { panic!("PtGrid is no struct") };
        assert_eq!(members.last().expect("masks").offset, 4 * GRID_HEAD);
        assert!(AIM.contains(&format!("const PT_GRID_CELLS: u32 = {GRID_CELLS}u;")) && AIM.contains(&format!("const PT_GRID_WORDS: u32 = {GRID_WORDS}u;")));
        // A bit for every lamp the tables take (nvforever path_tracing/lights.rs `MOST_LAMPS`).
        assert_eq!(32 * GRID_WORDS, 512);
    }
}
