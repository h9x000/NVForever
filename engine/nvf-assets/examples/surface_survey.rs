//! Survey of the path tracer's classes (docs/design/path-tracing.md "The look", nvf-assets
//! surface_class.rs) over every model of the game: one line a shape, by tabs: the model, the shape, its
//! texture, the class, the collision's class, role, specular flag, glossiness, environment map, the
//! mask's mean and spread, the colour's mean luminance and spread, its mean colour, then roughness, reflectance (F0),
//! metalness and the metal's gain at the mask's mean and at its mean plus one and a half spreads, and how flat
//! its normal map is.
//!
//! cargo run --release -p nvf-assets --example surface_survey -- <Data dir> <nif schema dir> <archive>... > survey.tsv

use fnv_vfs::Vfs;
use nvf_assets::data::GameData;
use nvf_assets::nif_spawn::surface_class_survey;
use nvf_assets::surface_class::read_look;
use nvf_assets::texture::{read_texel_stats, resolved_path, TexelStats};
use std::collections::HashMap;
use std::io::Write;
use std::sync::{Arc, Mutex};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 {
        eprintln!("usage: surface_survey <Data dir> <nif schema dir> <archive>...");
        std::process::exit(2);
    }
    let vfs = Vfs::open(a[1].as_ref(), &a[3..]).expect("archives");
    let schema = fnv_nif::Schema::load_dir(a[2].as_ref()).expect("schema");
    let data = GameData::new(Arc::new(vfs), Arc::new(schema));
    let known: Mutex<HashMap<String, Option<TexelStats>>> = Mutex::default();
    let stats = |raw: &str| {
        let path = resolved_path(raw, |p| data.vfs.exists(p));
        if let Some(&s) = known.lock().unwrap().get(&path) {
            return s;
        }
        let s = read_texel_stats(&data, &path);
        known.lock().unwrap().insert(path, s);
        s
    };
    let models = data.vfs.paths(|k| k.ends_with(".nif"));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(12));
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(path) = models.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let Some(bytes) = data.read(path) else { continue };
                    let mut lines = String::new();
                    for (name, texture, s) in surface_class_survey(&bytes, &data.schema, stats) {
                        let look = s.look();
                        let at = |mask: f32| {
                            let [rough, reflectance, metal, gain] = read_look(look, mask);
                            format!("{rough:.2}\t{:.4}\t{metal:.2}\t{gain:.1}", 0.16 * reflectance * reflectance)
                        };
                        let (spread, [r, g, b]) = stats(&texture).map_or((0.0, [0.0; 3]), |s| (s.spread, s.colour.to_array()));
                        lines += &format!(
                            "{path}\t{name}\t{}\t{:?}\t{}\t{:?}\t{}\t{}\t{}\t{:.3}\t{:.3}\t{:.3}\t{spread:.3}\t{r:.3}\t{g:.3}\t{b:.3}\t{}\t{}\t{:.2}\n",
                            texture.to_ascii_lowercase().replace('/', "\\"),
                            s.class,
                            s.family.map_or("-".to_string(), |f| format!("{f:?}")),
                            s.role,
                            s.specular,
                            s.glossiness,
                            s.mirrors,
                            s.mask.mean,
                            s.mask.spread,
                            s.luminance,
                            at(s.mask.mean),
                            at(s.mask.mean + 1.5 * s.mask.spread),
                            s.flat.unwrap_or(f32::NAN),
                        );
                    }
                    let _ = std::io::stdout().lock().write_all(lines.as_bytes());
                }
            });
        }
    });
}
