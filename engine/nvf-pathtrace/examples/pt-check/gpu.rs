//! A device that can run the kernels, with every feature and limit its adapter has (as the game's).

use std::future::Future;
use std::task::{Context, Poll, Waker};

/// wgpu's futures are done when the device is polled.
pub fn block_on<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(out) => return out,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

pub struct Gpu {
    pub device: wgpu::Device,
    #[allow(dead_code)] // The first kernel's check submits on it.
    pub queue: wgpu::Queue,
    pub name: String,
}

impl Gpu {
    /// The first Vulkan adapter the kernels run on, a discrete one first.
    pub fn open() -> Result<Gpu, String> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(desc);
        let mut adapters = block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
        adapters.sort_by_key(|a| a.get_info().device_type != wgpu::DeviceType::DiscreteGpu);
        let mut refused = Vec::new();
        for adapter in adapters {
            let name = adapter.get_info().name;
            if let Err(why) = nvf_pathtrace::supported(adapter.features(), &adapter.limits()) {
                refused.push(format!("{name}: {why}"));
                continue;
            }
            let descriptor = wgpu::DeviceDescriptor {
                label: Some("pt-check"),
                required_features: nvf_pathtrace::FEATURES | (adapter.features() & (wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)),
                required_limits: adapter.limits(),
                // SAFETY: ray queries are used as documented; the check is a program of its own.
                experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
                ..Default::default()
            };
            let (device, queue) = block_on(adapter.request_device(&descriptor)).map_err(|e| format!("{name}: {e}"))?;
            return Ok(Gpu { device, queue, name });
        }
        Err(refused.join("; "))
    }
}
