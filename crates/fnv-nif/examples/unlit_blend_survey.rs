//! Survey of what is drawn unlit and blended by alpha (SRC_ALPHA / INV_SRC_ALPHA): smoke, dust and mist,
//! but also flames and glows. One line a texture, a kind (a particle system or a placed shape) and an
//! emissive colour: how many shapes have it, and one file that does. For the rule that tells what
//! scatters light from what sends its own (docs/design/path-tracing.md "Smoke, dust and marks").
//!
//! cargo run --release -p fnv-nif --example unlit_blend_survey -- <schema dir> <archive.bsa>...

use fnv_nif::scene::{scene_objects, Decoded};
use fnv_nif::{NifFile, Schema};
use std::collections::{BTreeMap, HashMap};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let schema = Schema::load_dir(std::path::Path::new(&a[1])).unwrap();
    let mut found: BTreeMap<(String, &str, String), (usize, String)> = BTreeMap::new();
    for arc in &a[2..] {
        let mut bsa = fnv_bsa::Archive::open(arc).unwrap();
        let entries: Vec<(String, fnv_bsa::FileRecord)> = bsa.entries().map(|e| (e.path(), e.record.clone())).filter(|(p, _)| p.ends_with(".nif")).collect();
        for (path, rec) in entries {
            let Ok(data) = bsa.extract(&rec) else { continue };
            let Ok(file) = NifFile::parse(&data, Some(&schema)) else { continue };
            let dec = Decoded::new(&file, &data, &schema);
            let objects = scene_objects(&file, &dec);
            let parents: HashMap<usize, Option<usize>> = objects.iter().map(|o| (o.block, o.parent)).collect();
            for (block, b) in file.blocks.iter().enumerate() {
                let particles = matches!(b.type_name.as_str(), "NiParticleSystem" | "BSStripParticleSystem");
                if !particles && !matches!(b.type_name.as_str(), "NiTriShape" | "NiTriStrips" | "BSSegmentedTriShape") {
                    continue;
                }
                let mut chain = vec![block];
                let mut at = parents.get(&block).copied().flatten().or_else(|| objects.iter().find(|o| o.children.contains(&block)).map(|o| o.block));
                while let Some(p) = at.filter(|_| chain.len() < 256) {
                    chain.push(p);
                    at = parents.get(&p).copied().flatten();
                }
                let (mut alpha, mut texture, mut emissive) = (None, None, String::from("none"));
                for &c in chain.iter().rev() {
                    for &r in dec.blocks[c].as_ref().ok().and_then(|s| s.refs("properties")).unwrap_or_default() {
                        let Some(s) = dec.get(r) else { continue };
                        match file.blocks[r as usize].type_name.as_str() {
                            "NiAlphaProperty" => alpha = s.int("flags"),
                            "NiMaterialProperty" => {
                                let e = s.floats("emissive_color").map(|e| e.iter().map(|v| format!("{v:.2}")).collect::<Vec<_>>().join(" ")).unwrap_or_default();
                                emissive = format!("{e} x {:.2}", s.float("emissive_mult").unwrap_or(1.0));
                            }
                            "BSShaderNoLightingProperty" => texture = Some(s.text("file_name").unwrap_or("").to_ascii_lowercase()),
                            t if t.ends_with("ShaderProperty") || t.ends_with("LightingProperty") => texture = None,
                            _ => {}
                        }
                    }
                }
                let (Some(texture), Some(flags)) = (texture, alpha) else { continue };
                if flags & 1 == 0 || (flags >> 1) & 0xF != 6 || (flags >> 5) & 0xF != 7 {
                    continue;
                }
                let entry = found.entry((texture, if particles { "particles" } else { "shape" }, emissive)).or_insert_with(|| (0, path.clone()));
                entry.0 += 1;
            }
        }
    }
    for ((texture, kind, emissive), (n, path)) in found {
        println!("{texture}\t{kind}\t{emissive}\t{n}\t{path}");
    }
}
