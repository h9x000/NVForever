//! The path tracer's kernels on scenes made in code, on a device of the check's own.
//!
//! ```text
//! cargo run --release -p nvf-pathtrace --example pt-check
//! ```

mod gpu;

fn main() {
    match gpu::Gpu::open() {
        Ok(gpu) => {
            let made = nvf_pathtrace::scoped(&gpu.device, "the scene's layouts", || nvf_pathtrace::SceneLayouts::new(&gpu.device));
            match made {
                Ok(_) => println!("pt-check: {}: PASS", gpu.name),
                Err(why) => {
                    println!("pt-check: {}: FAIL: {why}", gpu.name);
                    std::process::exit(1);
                }
            }
        }
        Err(why) => println!("pt-check: unsupported: {why}"),
    }
}
