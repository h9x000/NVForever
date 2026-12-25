//! Survey: how the glass of each lamp model sees the world past its own housing
//! (`nvf_assets::lamp_outlook`), one line for a model's shining shapes and one for each place for a bulb.
//!
//! cargo run --release -p nvf-assets --example lamp_survey -- <Data dir> <nif schema dir> <file with a model path a line> [shapes]
//! With a fourth word it tells of each shape as well, on stderr.

use bevy::asset::Assets;
use bevy::ecs::system::SystemState;
use bevy::math::Affine3A;
use bevy::prelude::*;
use nvf_assets::data::GameData;
use nvf_assets::lamp_outlook::{Body, Outlook, Told};
use nvf_assets::model::{ModelCache, ModelCtx};
use nvf_assets::NifMaterial;

/// As nvforever path_tracing/shine.rs `part`: lit in the file, pale in the picture, or neither.
fn shines(m: &NifMaterial, flood: bool, off: bool) -> Option<bool> {
    let (b, e) = (&m.base, m.base.emissive);
    let blended = matches!(b.alpha_mode, AlphaMode::Blend | AlphaMode::Add | AlphaMode::Multiply | AlphaMode::Premultiplied);
    if blended && (b.unlit || matches!(b.alpha_mode, AlphaMode::Add | AlphaMode::Multiply)) {
        return None;
    }
    if b.unlit || b.emissive_texture.is_some() || e.red.max(e.green).max(e.blue) > 0.05 {
        return Some(true);
    }
    let class = m.extension.class.as_ref().filter(|_| !blended)?;
    ((class.lens && !off) || (flood && class.luminance < 0.3)).then_some(false)
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    bevy::core_pipeline::core_3d::nvf_set_surface_buffer_path_tracing();
    let mut world = World::new();
    world.insert_resource(GameData::open(a[1].as_ref(), a[2].as_ref()).expect("game data"));
    world.init_resource::<ModelCache>();
    world.init_resource::<Assets<Mesh>>();
    world.init_resource::<Assets<NifMaterial>>();
    world.init_resource::<Assets<Image>>();
    world.init_resource::<nvf_assets::texture::TextureCache>();
    world.init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>();
    let mut state = SystemState::<ModelCtx>::new(&mut world);
    println!("model\tpart\tpieces\ttriangles\toutlook\tclosed\tone way\tleaks\tloses\tms\tdetail");
    for path in std::fs::read_to_string(&a[3]).expect("the list").lines().map(str::trim).filter(|l| !l.is_empty()) {
        let mut ctx = state.get_mut(&mut world).expect("the stores");
        let Some(model) = ctx.model(path) else {
            println!("{path}\tnot read");
            continue;
        };
        let file = path.rsplit('\\').next().unwrap_or(path).to_ascii_lowercase();
        let off = file.trim_end_matches(".nif").trim_end_matches(|c: char| c.is_ascii_digit() || c == '_').ends_with("off");
        let shapes: Vec<(&NifMaterial, Affine3A)> = model.shapes.iter().filter_map(|s| Some((ctx.materials.get(&s.material)?, s.transform))).collect();
        if a.len() > 4 {
            for (s, (m, _)) in model.shapes.iter().zip(&shapes) {
                let b = m.extension.lamp_body.as_deref();
                let (n, pale) = b.map_or((0, 0), |b| (b.triangles.len(), b.pale.iter().filter(|p| **p).count()));
                let alpha = m.extension.class.as_ref().map(|c| (c.class, c.luminance, c.lens));
                eprintln!("{file}\t{:?}\t{n} triangles, pale {pale} of {}, solid {:?}\t{:?}\tunlit {} glow map {} emissive {:?}\t{alpha:?}\tbulbs {}", s.name, b.map_or(0, |b| b.pale.len()), b.map(|b| (b.solid, b.holes.iter().filter(|h| **h).count(), b.two_sided)), m.base.alpha_mode, m.base.unlit, m.base.emissive_texture.is_some(), [m.base.emissive.red, m.base.emissive.green, m.base.emissive.blue], m.extension.bulbs.len());
            }
        }
        let bodies: Vec<(&Body, Affine3A)> = shapes.iter().filter_map(|(m, t)| Some((m.extension.lamp_body.as_deref()?, *t))).collect();
        let of = |lit: bool| shapes.iter().filter(|(m, _)| shines(m, file.contains("floodlight"), off) == Some(lit)).filter_map(|(m, t)| Some((m.extension.lamp_body.as_deref()?, *t))).collect::<Vec<_>>();
        let triangles: usize = bodies.iter().map(|b| b.0.triangles.len()).sum();
        let tell = |part: &str, n: usize, ask: &dyn Fn() -> (Outlook, Told)| {
            let start = std::time::Instant::now();
            let (o, t) = ask();
            let ms = start.elapsed().as_secs_f32() * 1000.0;
            let name = format!("{o:?}").split([' ', '{']).next().unwrap_or("").to_string();
            println!("{path}\t{part}\t{n}\t{triangles}\t{name}\t{:.2}\t{:.2}\t{:.2}\t{:.2}\t{ms:.1}\t{o:.2?}", t.closed, t.one_way, t.leaks, t.loses);
        };
        let (lit, pale) = (of(true), of(false));
        if !lit.is_empty() {
            tell("lit", lit.len(), &|| Outlook::of(false, &lit, &bodies));
        } else if !pale.is_empty() {
            let found = pale.iter().filter(|b| b.0.pale.contains(&true)).count();
            tell("pale", found, &|| Outlook::of(true, &pale, &bodies));
        } else {
            let spots: Vec<_> = shapes.iter().flat_map(|(m, t)| m.extension.bulbs.iter().map(move |s| (*s, *t))).collect();
            if spots.is_empty() {
                println!("{path}\tnone\t0\t{triangles}");
            }
            for (s, t) in spots {
                let at = t.transform_point3(s.at);
                tell(if s.under { "under" } else { "hollow" }, 1, &|| Outlook::of_bulb(at, s.radius, &bodies));
            }
        }
    }
}
