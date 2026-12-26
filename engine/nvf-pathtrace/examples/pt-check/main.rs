//! The path tracer's kernels on scenes made in code, on a device of the check's own.
//!
//! ```text
//! cargo run --release -p nvf-pathtrace --example pt-check
//! ```
//!
//! Each line says what was held to what, and PASS or FAIL; the pictures are in `target/pt-check`.
//! The kernels' text is the game's; `library.wgsl` stands in for the scene's library.

mod gpu;
mod rig;
mod scene;

use nvf_pathtrace::fog::{Bank, Medium, Shaft, Shafts};
use nvf_pathtrace::layout::{FLAG_CULL_BACK, FLAG_HAS_LAMP, FLAG_SKIN, FLAG_UNLIT, INFO_SKY, Info, MASK_ACTOR, MASK_FIXTURE, MASK_WORLD, Material};
use nvf_pathtrace::trace::{FRAME_HURRY, FRAME_WARY, WARY_FRAMES};
use rig::{CACHED, Camera, GAME, Light, Picture, Rig, Run, TRUTH, Way, along, halton};
use scene::{Object, Plan, Scene, Shape, V3, lamp, metal, object, paint};
use std::f32::consts::PI;

struct Checks {
    failed: usize,
}

impl Checks {
    fn say(&mut self, ok: bool, what: String) {
        println!("pt-check: {}: {what}", if ok { "PASS" } else { "FAIL" });
        self.failed += usize::from(!ok);
    }

    fn near(&mut self, what: &str, found: f64, truth: f64, within: f64) {
        let off = found / truth - 1.0;
        self.say(off.abs() <= within, format!("{what}: {found:.4} against {truth:.4} ({:+.2} %, {:.1} % allowed)", off * 100.0, within * 100.0));
    }

    fn sound(&mut self, what: &str, run: &Run) {
        let [diffuse, specular] = run.history.result();
        let bad: usize = [&run.main, &run.raw.diffuse, &run.raw.specular, diffuse, specular].map(|v| run.picture(v).unsound()).iter().sum();
        self.say(bad == 0, format!("{what}: {bad} texels not finite or negative"));
    }
}

fn mean_of(run: &mut Run, scene: &mut Scene, camera: Camera, way: Way, frames: u32) -> Picture {
    run.restart();
    for _ in 0..frames {
        run.frame(scene, camera, [0.0; 2], way, Light::Mean);
    }
    run.picture(&run.main)
}

/// A white sphere under a white sky gives back what it gets.
fn furnace(rig: &Rig, checks: &mut Checks) {
    let materials: [(&str, Material); 6] = [
        ("white paint, roughness 1", paint([1.0; 3], 1.0)),
        ("white paint, roughness 0.3", paint([1.0; 3], 0.3)),
        ("white metal, roughness 0.1", metal([1.0; 3], 0.1)),
        ("white metal, roughness 0.5", metal([1.0; 3], 0.5)),
        ("white metal, roughness 1", metal([1.0; 3], 1.0)),
        ("white leaf", Material { transmission: 0.5, ..paint([1.0; 3], 0.8) }),
    ];
    let mut run = Run::new(rig, [256, 256]);
    let camera = Camera { eye: [0.0, 0.0, 300.0], to: [0.0; 3], fov: 0.4 };
    for (name, material) in materials {
        let plan = Plan { objects: vec![object(Shape::default().sphere([0.0; 3], 50.0), material)], lamps: vec![], info: Info { flags: INFO_SKY, sky_scale: 1.0, ..Info::default() }, sky: [[1.0; 3]; 6] };
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        // Light that went through a leaf comes out again over many bounces.
        let picture = mean_of(&mut run, &mut scene, camera, Way { bounces: 16, ..TRUTH }, 128);
        // The sphere's disc, whole.
        let radius = 50.0 / 300.0 / (2.0 * 0.2f32.tan()) * 0.97;
        checks.near(&format!("furnace, {name}"), picture.mean(|x, y| (x - 0.5).hypot(y - 0.5) < radius), 1.0, 0.04);
    }
}

/// A plane under one lamp: the game's falloff, whatever the lamp's radius.
fn plane(rig: &Rig, checks: &mut Checks) {
    const LIGHT: f32 = 3.0;
    const RANGE: f32 = 500.0;
    let mut run = Run::new(rig, [256, 256]);
    let camera = Camera { eye: [0.0, 400.0, 0.01], to: [0.0; 3], fov: 0.8 };
    for radius in [0.0, 8.0, 40.0] {
        let plan = Plan {
            objects: vec![object(Shape::default().quad([-2000.0, 0.0, 2000.0], [4000.0, 0.0, 0.0], [0.0, 0.0, -4000.0]), Material { reflectance: 0.0, ..paint([1.0; 3], 1.0) })],
            lamps: vec![lamp([0.0, 100.0, 0.0], [LIGHT; 3], RANGE, radius)],
            info: Info::default(),
            sky: [[0.0; 3]; 6],
        };
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        mean_of(&mut run, &mut scene, camera, Way { bounces: 0, ..TRUTH }, 256);
        let picture = run.mean_diffuse();
        let mut worst = 0.0f64;
        let mut at_worst = 0.0;
        for i in 8..120u32 {
            // Out from under the lamp along the picture's row; a pixel's place on the plane.
            let x = ((128 + i) as f32 + 0.5) / 256.0 * 2.0 - 1.0;
            let p = x * 0.4f32.tan() * 400.0;
            let d2 = p * p + 100.0 * 100.0;
            let u = d2 / (RANGE * RANGE);
            let w = (1.0 - u * u).max(0.0);
            let facing = 100.0 / d2.sqrt();
            // What the dielectric layer leaves: 1 - the split sum's bias (common.wgsl) at F0 = 0 and
            // roughness 1.
            let nov = 400.0 / (p * p + 400.0 * 400.0).sqrt();
            let bias = (1.0 - nov).powi(3) * (0.4399 - 1.5622 * nov + 1.8004 * nov * nov) / (10.5013 - 15.2326 * nov + 11.2269 * nov * nov);
            let left = 1.0 - bias.max(0.0);
            let truth = LIGHT * w * w * 0.22 / (u + 0.09) * facing / PI * left;
            let found = (0..16).map(|k| rig::luminance(&picture.texels[((120 + k) * 256 + 128 + i) as usize])).sum::<f64>() / 16.0;
            let off = found / f64::from(truth) - 1.0;
            if off.abs() > worst.abs() {
                (worst, at_worst) = (off, p);
            }
        }
        checks.say(worst.abs() < 0.03, format!("lamp of radius {radius} over a plane: at worst {:+.2} % off the falloff, {at_worst:.0} units out (3 % allowed)", worst * 100.0));
    }
}

fn room(size: V3, wall: Material, left: Material, right: Material) -> Vec<Object> {
    let [x, y, z] = size;
    let (dx, dy, dz) = ([2.0 * x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, 2.0 * z]);
    let whole = Shape::default().quad([-x, 0.0, -z], dz, dx).quad([-x, y, -z], dx, dz).quad([-x, 0.0, -z], dx, dy).quad([-x, 0.0, z], dy, dx);
    vec![object(whole, wall), object(Shape::default().quad([-x, 0.0, -z], dy, dz), left), object(Shape::default().quad([x, 0.0, -z], dz, dy), right)]
}

/// The closed box: lamps, one in a housing, a glowing panel, paint, metal and a glossy block.
fn cornell(moving: V3) -> Plan {
    let mut objects = room([200.0, 400.0, 200.0], paint([0.73; 3], 0.9), paint([0.63, 0.06, 0.05], 0.9), paint([0.12, 0.45, 0.09], 0.9));
    objects.push(object(Shape::default().sphere([-80.0, 70.0, -60.0], 70.0), metal([0.9, 0.7, 0.4], 0.3)));
    objects.push(object(Shape::default().cuboid([20.0, 0.0, -100.0], [130.0, 180.0, 10.0]), Material { reflectance: 0.6, ..paint([0.4, 0.5, 0.7], 0.35) }));
    objects.push(object(Shape::default().quad([-150.0, 399.0, 50.0], [80.0, 0.0, 0.0], [0.0, 0.0, 80.0]), Material { emissive: [2.0, 2.4, 3.0], ..paint([0.5; 3], 0.9) }));
    objects.push(Object { mask: MASK_FIXTURE, ..object(Shape::default().cuboid([-12.0, 330.0, -12.0], [12.0, 354.0, 12.0]), paint([0.5; 3], 0.8)) });
    objects.push(Object { speed: moving, ..object(Shape::default().cuboid([-60.0, 0.0, 60.0], [-10.0, 90.0, 110.0]), paint([0.7, 0.6, 0.3], 0.8)) });
    let lamps = vec![
        lamp([0.0, 342.0, 0.0], [1.2, 1.1, 0.9], 700.0, 6.0),
        lamp([150.0, 60.0, 120.0], [0.5, 0.25, 0.1], 300.0, 4.0),
        lamp([-170.0, 200.0, -150.0], [0.1, 0.2, 0.6], 400.0, 8.0),
        lamp([160.0, 300.0, -160.0], [0.5, 0.45, 0.4], 350.0, 3.0),
        lamp([-20.0, 20.0, 40.0], [0.05, 0.3, 0.1], 200.0, 2.0),
    ];
    Plan { objects, lamps, info: Info::default(), sky: [[0.0; 3]; 6] }
}

/// Ground, blocks and a leaf under a sun and a sky of six colours.
fn yard() -> Plan {
    let mut objects = vec![object(Shape::default().quad([-3000.0, 0.0, 3000.0], [6000.0, 0.0, 0.0], [0.0, 0.0, -6000.0]), paint([0.45, 0.38, 0.3], 0.9))];
    objects.push(object(Shape::default().cuboid([-150.0, 0.0, -100.0], [-40.0, 160.0, 10.0]), paint([0.6; 3], 0.6)));
    objects.push(object(Shape::default().sphere([50.0, 60.0, 0.0], 60.0), metal([0.8; 3], 0.25)));
    objects.push(object(Shape::default().quad([120.0, 20.0, 40.0], [90.0, 0.0, -60.0], [0.0, 140.0, 0.0]), Material { transmission: 0.5, ..paint([0.25, 0.5, 0.12], 0.7) }));
    let sun = scene::normalize([0.5, 0.7, -0.35]);
    Plan {
        objects,
        lamps: vec![],
        info: Info { flags: INFO_SKY, sky_scale: 1.0, sun_to: sun, sun_cos: 0.02f32.cos(), sun_light: [9.0, 8.0, 6.5], ..Info::default() },
        sky: [[0.5, 0.6, 0.9], [0.4, 0.5, 0.8], [0.3, 0.5, 1.0], [0.2; 3], [0.6, 0.6, 0.7], [0.5, 0.6, 0.8]],
    }
}

/// A dark room lit by what glows: tubes a hand from the wall, a one-sided window, a screen, a sign far
/// brighter than the rest, and one weak lamp or none.
fn neon(lamps: Vec<nvf_pathtrace::layout::Lamp>) -> Plan {
    let glow = |c: V3| Material { emissive: c, ..paint([0.1; 3], 0.9) };
    let mut objects = room([300.0, 260.0, 300.0], paint([0.6, 0.58, 0.55], 0.85), paint([0.5, 0.2, 0.2], 0.9), paint([0.2, 0.3, 0.5], 0.9));
    for (k, c) in [[30.0, 3.0, 6.0], [4.0, 22.0, 30.0], [30.0, 18.0, 3.0]].into_iter().enumerate() {
        let y = 120.0 + 30.0 * k as f32;
        objects.push(object(Shape::default().cuboid([-120.0, y, -297.0], [90.0, y + 3.0, -294.0]), glow(c)));
    }
    objects.push(object(Shape::default().quad([298.0, 90.0, -80.0], [0.0, 0.0, 120.0], [0.0, 90.0, 0.0]), Material { flags: FLAG_CULL_BACK, ..glow([1.5, 1.8, 2.4]) }));
    objects.push(object(Shape::default().quad([-298.0, 60.0, 60.0], [0.0, 50.0, 0.0], [0.0, 0.0, 70.0]), Material { flags: FLAG_UNLIT, ..glow([0.6, 2.0, 0.8]) }));
    objects.push(object(Shape::default().sphere([120.0, 40.0, -120.0], 40.0), metal([0.9, 0.8, 0.6], 0.25)));
    objects.push(object(Shape::default().cuboid([-110.0, 0.0, -150.0], [-20.0, 90.0, -70.0]), Material { reflectance: 0.6, ..paint([0.5; 3], 0.4) }));
    objects.push(object(Shape::default().quad([-40.0, 0.5, 60.0], [100.0, 0.0, 0.0], [0.0, 0.0, -90.0]), paint([0.3; 3], 0.15)));
    Plan { objects, lamps, info: Info::default(), sky: [[0.0; 3]; 6] }
}

const NEON: Camera = Camera { eye: [40.0, 130.0, 280.0], to: [0.0, 100.0, -300.0], fov: 1.2 };

/// The glowing surfaces asked for light directly against the paths' own rays alone, one bounce longer,
/// which is the same light.
fn glowing(rig: &Rig, checks: &mut Checks) {
    let mut run = Run::new(rig, [320, 240]);
    let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &neon(vec![]));
    scene.list = false;
    let alone = mean_of(&mut run, &mut scene, NEON, Way { bounces: 4, ..TRUTH }, 12000);
    let alone = run.without_glow(&alone);
    alone.write("neon-alone.ppm");
    let one = |run: &mut Run, scene: &mut Scene, bounces| {
        run.restart();
        run.frame(scene, NEON, [0.0; 2], Way { bounces, ..GAME }, Light::Raw);
        let picture = run.picture(&run.main);
        run.without_glow(&picture)
    };
    let before = one(&mut run, &mut scene, 3).error(&alone);
    scene.list = true;
    for (what, way) in [("32 points", TRUTH), ("2 points", Way { candidates: 2, ..TRUTH })] {
        let mean = mean_of(&mut run, &mut scene, NEON, way, 6000);
        let mean = run.without_glow(&mean);
        mean.write(&format!("neon-{}.ppm", way.candidates));
        checks.near(&format!("neon, {what}, against the paths alone"), mean.mean(|_, _| true), alone.mean(|_, _| true), 0.01);
        // By blocks: thin tubes are the paths' worst case, and a pixel of theirs stays noisy.
        let error = mean.coarse().error(&alone.coarse());
        checks.say(error < 0.001, format!("neon, {what}: relative squared error of blocks of 8 x 8 pixels {error:.5} against the paths alone (0.001 allowed)"));
    }
    // What the game's clamp on bounced light costs, which bites where light is found by chance.
    let clamped = |run: &mut Run, scene: &mut Scene, bounces| {
        let mean = mean_of(run, scene, NEON, Way { bounces, ..GAME }, 6000);
        (run.without_glow(&mean).mean(|_, _| true) / alone.mean(|_, _| true) - 1.0) * 100.0
    };
    let direct = clamped(&mut run, &mut scene, 3);
    scene.list = false;
    let by_chance = clamped(&mut run, &mut scene, 4);
    scene.list = true;
    checks.say(direct.abs() < by_chance.abs(), format!("neon, as the game runs it: {direct:+.2} % off, with the paths alone {by_chance:+.2} %"));
    let after = one(&mut run, &mut scene, 3).error(&alone);
    checks.say(after < before, format!("neon, one frame's relative squared error: {after:.3}, with the paths alone {before:.3}"));
}

const BOX: Camera = Camera { eye: [0.0, 200.0, 195.0], to: [0.0, 150.0, -200.0], fov: 1.45 };
const YARD: Camera = Camera { eye: [40.0, 150.0, 420.0], to: [20.0, 70.0, 0.0], fov: 0.9 };

/// The integrator's ways to the same answer against the plain one.
fn agreement(rig: &Rig, checks: &mut Checks) {
    let mut run = Run::new(rig, [320, 240]);
    for (name, plan, camera) in [("box", cornell([0.0; 3]), BOX), ("yard", yard(), YARD)] {
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        let plain = run.brute(&mut scene, camera, 3, 1500);
        plain.write(&format!("{name}-brute.ppm"));
        // What the eye sees glowing is not of the light the kernels find.
        let shown = |p: &Picture| {
            let mut p = p.clone();
            for (t, b) in p.texels.iter_mut().zip(&plain.texels) {
                if b[3] == 0.0 {
                    *t = [0.0; 4];
                }
            }
            p
        };
        for (what, way) in [("every lamp, shared with the rays", TRUTH), ("one lamp taken evenly", Way { candidates: 1, ..TRUTH }), ("two candidates", Way { candidates: 2, ..TRUTH })] {
            let mean = mean_of(&mut run, &mut scene, camera, way, 3000);
            let mean = shown(&run.without_glow(&mean));
            mean.write(&format!("{name}-{way}.ppm", way = way.candidates));
            checks.near(&format!("{name}, {what}"), mean.mean(|_, _| true), plain.mean(|_, _| true), 0.01);
            let error = mean.error(&plain);
            checks.say(error < 0.004, format!("{name}, {what}: relative squared error {error:.5} against the plain integrator (0.004 allowed)"));
        }
        let mean = mean_of(&mut run, &mut scene, camera, GAME, 3000);
        let mean = shown(&run.without_glow(&mean));
        checks.near(&format!("{name}, as the game runs it (clamped, smooth surfaces roughened after a bounce)"), mean.mean(|_, _| true), plain.mean(|_, _| true), 0.03);
    }
}

/// Lamps and glowing surfaces chosen from together, against the plain integrator.
fn mixed(rig: &Rig, checks: &mut Checks) {
    let mut run = Run::new(rig, [320, 240]);
    let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &neon(vec![lamp([-150.0, 200.0, 100.0], [0.4, 0.35, 0.3], 500.0, 5.0)]));
    let plain = run.brute(&mut scene, NEON, 3, 4000);
    for (what, way) in [("all of both", TRUTH), ("2 of each", Way { candidates: 2, ..TRUTH })] {
        let mean = mean_of(&mut run, &mut scene, NEON, way, 6000);
        let mut mean = run.without_glow(&mean);
        for (t, b) in mean.texels.iter_mut().zip(&plain.texels) {
            if b[3] == 0.0 {
                *t = [0.0; 4];
            }
        }
        checks.near(&format!("neon and a lamp, {what}"), mean.mean(|_, _| true), plain.mean(|_, _| true), 0.01);
        let error = mean.coarse().error(&plain.coarse());
        checks.say(error < 0.001, format!("neon and a lamp, {what}: relative squared error of blocks of 8 x 8 pixels {error:.5} against the plain integrator (0.001 allowed)"));
    }
}

/// A lit bulb with its placed lamp in it over a metal floor: the floor shows the light once, not the lamp's
/// highlight and the bulb's glow. The truth has the lamp alone. A near mirror shows the bulb itself, and the
/// lamp's highlight is still over it, which is printed.
fn bulb(rig: &Rig, checks: &mut Checks) {
    const R: f32 = 6.0;
    let at = [0.0, 80.0, -100.0];
    // As bright as gives the light its lamp gives 100 units away.
    let lamp_light = 1.0f32;
    let u = 100.0f32 * 100.0 / (500.0 * 500.0);
    let glow = lamp_light * (1.0 - u * u).powi(2) * 0.22 / (u + 0.09) * 100.0 * 100.0 / (PI * R * R);
    let plan = |roughness: f32, glow: f32| Plan {
        objects: vec![
            object(Shape::default().quad([-200.0, 0.0, 200.0], [400.0, 0.0, 0.0], [0.0, 0.0, -400.0]), metal([0.9; 3], roughness)),
            Object { mask: MASK_FIXTURE, ..object(Shape::default().ball(at, R, 24), Material { emissive: [glow; 3], flags: FLAG_HAS_LAMP, reflectance: 0.0, ..paint([0.0; 3], 1.0) }) },
        ],
        lamps: vec![lamp(at, [lamp_light; 3], 500.0, R)],
        info: Info::default(),
        sky: [[0.0; 3]; 6],
    };
    let camera = Camera { eye: [0.0, 80.0, 200.0], to: [0.0, 0.0, 50.0], fov: 0.8 };
    let mut run = Run::new(rig, [320, 240]);
    for roughness in [0.5, 0.35, 0.25, 0.1] {
        let mut dark = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan(roughness, 0.0));
        // No bounce: the plain integrator knows no lamp whose bulb it stands on.
        let truth = run.brute(&mut dark, camera, 0, 1500).mean(|_, _| true);
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan(roughness, glow));
        let found = mean_of(&mut run, &mut scene, camera, Way { bounces: 1, ..TRUTH }, 3000);
        found.write(&format!("bulb-{roughness}.ppm"));
        let found = found.mean(|_, _| true);
        if roughness > 0.24 {
            checks.near(&format!("a bulb and its lamp over metal of roughness {roughness}"), found, truth, 0.03);
        } else {
            println!("pt-check: a bulb and its lamp over metal of roughness {roughness}: {found:.4}, the lamp alone {truth:.4}");
        }
    }
}

/// Many lamps through the lamp grid, against the plain integrator's one of them all.
fn grid(rig: &Rig, checks: &mut Checks) {
    let mut run = Run::new(rig, [320, 240]);
    let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &hall());
    let plain = run.brute(&mut scene, HALL, 1, 6000);
    for (what, way) in [("every lamp in reach", Way { bounces: 1, ..TRUTH }), ("3 candidates", Way { bounces: 1, candidates: 3, ..TRUTH })] {
        let mean = mean_of(&mut run, &mut scene, HALL, way, 3000);
        checks.near(&format!("hall, {what}"), mean.mean(|_, _| true), plain.mean(|_, _| true), 0.01);
    }
}

/// A hall of 80 lamps, pillars and things lying about.
fn hall() -> Plan {
    let pattern = |m: Material, cell: f32| Material { spare: [cell, 0.0, 0.0, 0.0, 0.0, 0.0], ..m };
    let mut objects = room([1000.0, 350.0, 1000.0], pattern(paint([0.55, 0.5, 0.45], 0.8), 64.0), paint([0.5, 0.3, 0.2], 0.8), paint([0.3, 0.4, 0.45], 0.8));
    let mut seed = 7u32;
    let mut random = move || {
        seed = seed.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
        (seed >> 8) as f32 / 16_777_216.0
    };
    for i in 0..5 {
        for j in 0..5 {
            let (x, z) = (-800.0 + 400.0 * i as f32, -800.0 + 400.0 * j as f32);
            objects.push(object(Shape::default().cuboid([x - 30.0, 0.0, z - 30.0], [x + 30.0, 350.0, z + 30.0]), pattern(paint([0.6, 0.58, 0.5], 0.7), 40.0)));
        }
    }
    for k in 0..120 {
        let (x, z, s) = (random() * 1800.0 - 900.0, random() * 1800.0 - 900.0, 10.0 + 35.0 * random());
        let color = [0.2 + 0.7 * random(), 0.2 + 0.7 * random(), 0.2 + 0.7 * random()];
        let rough = 0.15 + 0.8 * random();
        let material = if k % 4 == 0 { metal(color, rough) } else { paint(color, rough) };
        let shape = if k % 5 == 0 { Shape::default().sphere([x, s, z], s) } else { Shape::default().cuboid([x - s, 0.0, z - s], [x + s, 2.0 * s, z + s]) };
        objects.push(object(shape, material));
    }
    let lamps = (0..80)
        .map(|_| {
            let at = [random() * 1900.0 - 950.0, 60.0 + 260.0 * random(), random() * 1900.0 - 950.0];
            lamp(at, [0.3 + 0.5 * random(), 0.3 + 0.4 * random(), 0.1 + 0.5 * random()], 250.0 + 350.0 * random(), 2.0 + 5.0 * random())
        })
        .collect();
    Plan { objects, lamps, info: Info::default(), sky: [[0.0; 3]; 6] }
}

const HALL: Camera = Camera { eye: [-560.0, 130.0, 620.0], to: [100.0, 90.0, -200.0], fov: 1.1 };

/// The denoised picture against the converged one: standing, walking, turning, and with things
/// moving; and how much a still picture flickers.
fn denoised(rig: &Rig, checks: &mut Checks) {
    let size = [960, 540];
    let mut run = Run::new(rig, size);
    let moved = |c: Camera, way: V3, turn: V3, t: f32| Camera { eye: along(c.eye, way, t), to: along(c.to, turn, t), ..c };
    let still = [0.0; 3];
    // The light cache brings the light of all further bounces, so the converged picture has them too.
    let whole = Way { bounces: 10, ..GAME };
    // (name, scene, camera, the eye's way a frame, what it looks at's, allowed error)
    let cases = [
        ("box-still", cornell(still), BOX, still, still, 0.004),
        ("box-moving-block", cornell([1.5, 0.0, 0.0]), BOX, still, still, 0.006),
        ("yard-still", yard(), YARD, still, still, 0.004),
        ("yard-walk", yard(), YARD, [2.0, 0.0, -2.0], [2.0, 0.0, -2.0], 0.008),
        ("neon-still", neon(vec![]), NEON, still, still, 0.01),
        ("neon-walk", neon(vec![]), NEON, [1.5, 0.0, -1.5], [1.5, 0.0, -1.5], 0.02),
        ("hall-still", hall(), HALL, still, still, 0.01),
        ("hall-walk", hall(), HALL, [3.0, 0.0, -1.0], [3.0, 0.0, -1.0], 0.02),
        ("hall-turn", hall(), HALL, still, [12.0, 0.0, 8.0], 0.02),
    ];
    for (name, plan, camera, way, turn, allowed) in cases {
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        const FRAMES: u32 = 64;
        run.restart();
        run.settle(&mut scene, camera, CACHED);
        run.seed(0);
        for i in 0..FRAMES {
            run.frame(&mut scene, moved(camera, way, turn, i as f32), [0.0; 2], CACHED, Light::Denoised);
        }
        let picture = run.picture(&run.main);
        checks.sound(name, &run);
        let end = moved(camera, way, turn, (FRAMES - 1) as f32);
        run.seed(FRAMES - 1);
        run.restart();
        run.frame(&mut scene, end, [0.0; 2], CACHED, Light::Raw);
        let raw = run.picture(&run.main);
        // The converged picture of the same instant.
        run.restart();
        let truth = run.mean_at(&mut scene, end, whole, 2048, (FRAMES - 1) as f32);
        let error = picture.error(&truth);
        picture.write(&format!("{name}-denoised.ppm"));
        truth.write(&format!("{name}-truth.ppm"));
        raw.write(&format!("{name}-raw.ppm"));
        checks.say(error < allowed, format!("{name}: denoised, relative squared error {error:.5} ({allowed} allowed); one raw frame {:.3}; brightness {:+.2} %", raw.error(&truth), (picture.mean(|_, _| true) / truth.mean(|_, _| true) - 1.0) * 100.0));
    }
    // Flicker: a still picture under the upscaler's jitter, from one frame to the next.
    for (name, plan, camera) in [("box", cornell(still), BOX), ("hall", hall(), HALL)] {
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        for (what, jittered) in [("without jitter", false), ("with jitter", true)] {
            run.restart();
            run.settle(&mut scene, camera, CACHED);
            let jitter = |i| if jittered { halton(i) } else { [0.0; 2] };
            for i in 0..96 {
                run.frame(&mut scene, camera, jitter(i), CACHED, Light::Denoised);
            }
            let first = run.picture(&run.main);
            run.frame(&mut scene, camera, jitter(96), CACHED, Light::Denoised);
            let change = run.picture(&run.main).error(&first).sqrt();
            // What the converged picture itself does between the same two frames, its own noise taken
            // off: under jitter a pixel on an edge shows one surface, then the other.
            let steady = if jittered {
                let converged = |run: &mut Run, scene: &mut Scene, i: u32| {
                    run.restart();
                    for _ in 0..384 {
                        run.frame(scene, camera, jitter(i), whole, Light::Mean);
                    }
                    run.picture(&run.main)
                };
                let [before, again, after] = [95, 95, 96].map(|i| converged(&mut run, &mut scene, i));
                (after.error(&before) - again.error(&before)).max(0.0).sqrt()
            } else {
                0.0
            };
            checks.say(change < steady + 0.01, format!("{name} {what}: the picture changes by {:.2} % (root mean square) from frame to frame, the converged one by {:.2} % (1 % more allowed)", change * 100.0, steady * 100.0));
            if jittered {
                // What an upscaler makes of it: the mean over the jitter's round.
                let round = |run: &mut Run, scene: &mut Scene, way: Way, light: Light, frames: u32| {
                    let mut sum = vec![[0.0f32; 4]; (size[0] * size[1]) as usize];
                    for i in 0..frames {
                        run.frame(scene, camera, halton(i), way, light);
                        for (s, t) in sum.iter_mut().zip(run.picture(&run.main).texels) {
                            *s = std::array::from_fn(|k| s[k] + t[k] / frames as f32);
                        }
                    }
                    Picture { size, texels: sum }
                };
                run.restart();
                run.settle(&mut scene, camera, CACHED);
                for i in 0..96 {
                    run.frame(&mut scene, camera, jitter(i), CACHED, Light::Denoised);
                }
                let ours = round(&mut run, &mut scene, CACHED, Light::Denoised, 32);
                let truth = round(&mut run, &mut scene, whole, Light::Raw, 512);
                ours.write(&format!("{name}-jittered-denoised.ppm"));
                truth.write(&format!("{name}-jittered-truth.ppm"));
                let error = ours.error(&truth);
                checks.say(error < 0.006, format!("{name} over a round of the jitter: relative squared error {error:.5} (0.006 allowed); brightness {:+.2} %", (ours.mean(|_, _| true) / truth.mean(|_, _| true) - 1.0) * 100.0));
            }
        }
    }
}

/// The air of the checks; air.wgsl has the same numbers.
const NO_BANK: Bank = Bank { near: 0.0, extinction: 0.0, light: [0.0; 3], scatters: 0.0, tints: 0.0, height: 0.0, clear: 0.0, turns: 0.0, goes_on: 0.0, soft: 0.0 };
const AIR: Medium = Medium {
    end: 4000.0, thins: 4000.0, near: 300.0, albedo: 0.95, extinction: 4e-4, phase: 0.5, height: 0.0, ground: 0.0, wisps: 0.0, smoke: 0.0, smoke_room: [1.0; 2], even: 0.0, room: 1.0, sky: 1.0, beams: 1.0, halves: 0.0, bank: NO_BANK, dust: 0.0, dust_height: 0.0, patches: 0.0, dust_albedo: [0.0; 3], rays: 1.0, sun: 1.0, shafts: Shafts { contrast: 0.0, more: 0.0, near: 1.0, far: 0.0 }, pane_spread: 0.0, begins: 0.0, drift: [0.0; 3],
    share: 0.08, quick_share: 0.25, candidates: 12,
};

/// Under a black sky the light of sheltered places is on a floor beneath a wide roof, and not on an open one.
fn shelter(rig: &Rig, checks: &mut Checks) {
    let mut run = Run::new(rig, [128, 128]);
    let camera = Camera { eye: [0.0, 60.0, 0.0], to: [60.0, 0.0, 0.0], fov: 0.5 };
    let floor = |y: f32| Shape::default().cuboid([-9000.0, y - 10.0, -9000.0], [9000.0, y, 9000.0]);
    let info = Info { flags: INFO_SKY, sky_scale: 1.0, shelter: [0.4; 3], ..Info::default() };
    let under = |roof: bool| {
        let shape = if roof { floor(0.0).cuboid([-9000.0, 100.0, -9000.0], [9000.0, 110.0, 9000.0]) } else { floor(0.0) };
        Plan { objects: vec![object(shape, Material { reflectance: 0.0, ..paint([0.5; 3], 1.0) })], lamps: vec![], info, sky: [[0.0; 3]; 6] }
    };
    for (name, roof) in [("under a roof", true), ("in the open", false)] {
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &under(roof));
        let light = mean_of(&mut run, &mut scene, camera, GAME, 256).mean(|_, _| true);
        if roof {
            checks.near(&format!("sheltered light {name}"), light, 0.2, 0.03);
        } else {
            checks.say(light < 1e-4, format!("sheltered light {name}: {light:.5} (none)"));
        }
    }
}

/// A black room with a post before its lamp, and one the sun falls into through a slot in the roof: what
/// is seen is the light in the air alone.
fn dark_room(slot: bool) -> Plan {
    let black = || Material { reflectance: 0.0, ..paint([0.0; 3], 1.0) };
    let mut shell = Shape::default()
        .cuboid([-420.0, -20.0, -420.0], [420.0, 0.0, 420.0])
        .cuboid([-420.0, 0.0, -420.0], [-400.0, 300.0, 420.0])
        .cuboid([400.0, 0.0, -420.0], [420.0, 300.0, 420.0])
        .cuboid([-420.0, 0.0, -420.0], [420.0, 300.0, -400.0])
        .cuboid([-420.0, 0.0, 400.0], [420.0, 300.0, 420.0])
        .cuboid([-420.0, 300.0, -420.0], [if slot { -40.0 } else { 420.0 }, 320.0, 420.0]);
    if slot {
        shell = shell.cuboid([40.0, 300.0, -420.0], [420.0, 320.0, 420.0]);
    }
    let mut objects = vec![object(shell, black())];
    let mut lamps = Vec::new();
    let mut info = Info { flags: INFO_SKY, ..Info::default() };
    if slot {
        info = Info { sun_to: scene::normalize([0.35, 1.0, 0.1]), sun_cos: 1.0, sun_light: [6.0, 5.5, 4.5], ..info };
    } else {
        objects.push(object(Shape::default().cuboid([-75.0, 0.0, -115.0], [-45.0, 300.0, -85.0]), black()));
        objects.push(object(Shape::default().quad([390.0, 100.0, -100.0], [0.0, 0.0, 200.0], [0.0, 100.0, 0.0]), Material { emissive: [1.5, 0.4, 0.3], ..black() }));
        lamps.push(lamp([0.0, 180.0, -100.0], [6.0, 5.0, 3.5], 900.0, 0.1));
        // Another room's, behind the wall: none of it may come through.
        lamps.push(lamp([-450.0, 150.0, 0.0], [0.0, 0.0, 40.0], 900.0, 0.1));
    }
    Plan { objects, lamps, info, sky: [[0.0; 3]; 6] }
}

/// `p` where `plain` has something.
fn masked(p: &Picture, plain: &Picture) -> Picture {
    Picture { size: p.size, texels: p.texels.iter().zip(&plain.texels).map(|(t, b)| if b[3] > 0.0 { *t } else { [0.0; 4] }).collect() }
}

/// `plain` less the pixels within two of one it has nothing for: the frames' jitter takes a thin glowing
/// tube into its neighbours.
fn clear_of_glow(plain: &Picture) -> Picture {
    let [w, h] = plain.size.map(|v| v as usize);
    let texels = (0..w * h).map(|i| {
        let (x, y) = (i % w, i / w);
        let near = |a: usize, most: usize| a.saturating_sub(2)..(a + 3).min(most);
        if near(y, h).all(|v| near(x, w).all(|u| plain.texels[v * w + u][3] > 0.0)) { plain.texels[i] } else { [0.0; 4] }
    });
    Picture { size: plain.size, texels: texels.collect() }
}

/// How blotchy `p` is: the root mean square and the largest of its blocks' (16 pixels) difference from
/// `plain`, over the picture's mean. Blocks `plain` has a hole in are left out.
fn blotches(p: &Picture, plain: &Picture) -> (f64, f64) {
    let [w, h] = plain.size.map(|v| v as usize);
    let level = |t: &[f32; 4]| f64::from(t[0] + t[1] + t[2]) / 3.0;
    let mut off = Vec::new();
    for (by, bx) in (0..h / 16).flat_map(|y| (0..w / 16).map(move |x| (y, x))) {
        let cells: Vec<usize> = (0..256).map(|i| (by * 16 + i / 16) * w + bx * 16 + i % 16).collect();
        if cells.iter().all(|c| plain.texels[*c][3] > 0.0) {
            off.push(cells.iter().map(|c| level(&p.texels[*c]) - level(&plain.texels[*c])).sum::<f64>() / 256.0);
        }
    }
    let mean = plain.mean(|_, _| true);
    let square = off.iter().map(|d| d * d).sum::<f64>() / off.len() as f64;
    (square.sqrt() / mean, off.iter().fold(0.0, |m: f64, d| m.max(d.abs())) / mean)
}

/// The light in the air against the plain one: still, walking, and once its lamp is out.
fn air(rig: &Rig, checks: &mut Checks) {
    let camera = Camera { eye: [0.0, 130.0, 380.0], to: [0.0, 140.0, -100.0], fov: 1.2 };
    let way = Way { bounces: 0, ..GAME };
    let mut run = Run::new(rig, [640, 360]);
    for (name, slot) in [("lamp behind a post", false), ("sun through a slot", true)] {
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &dark_room(slot));
        run.medium = Some((AIR, vec![], false));
        let plain = run.plain_air(&mut scene, camera, 400);
        plain.write(&format!("air-{slot}-plain.ppm"));
        run.restart();
        let mut last: Option<Picture> = None;
        for i in 0..96 {
            run.frame(&mut scene, camera, halton(i), way, Light::Raw);
            if i == 94 {
                last = Some(run.picture(&run.main));
            }
        }
        let still = run.picture(&run.main);
        still.write(&format!("air-{slot}.ppm"));
        checks.near(&format!("air, {name}"), masked(&still, &plain).mean(|_, _| true), plain.mean(|_, _| true), 0.05);
        let error = masked(&still, &plain).error(&plain);
        checks.say(error < 0.02, format!("air, {name}: relative squared error {error:.5} (0.02 allowed)"));
        if let Some(last) = last {
            let change = masked(&still, &plain).error(&masked(&last, &plain)).sqrt();
            checks.say(change < 0.02, format!("air, {name}: changes by {:.2} % from frame to frame (2 % allowed)", change * 100.0));
        }
        if !slot {
            let blue = |p: &Picture| p.texels.iter().map(|t| f64::from(t[2])).sum::<f64>() / p.texels.iter().map(|t| f64::from(t[0])).sum::<f64>();
            let (ours, theirs) = (blue(&masked(&still, &plain)), blue(&plain));
            checks.near("air: the colour, with a blue lamp behind the wall", ours, theirs, 0.05);
        }
        // Walking: this instant's picture against the plain one from there.
        run.restart();
        let there = |i: u32| Camera { eye: along(camera.eye, [1.5, 0.0, -1.5], i as f32), to: along(camera.to, [1.5, 0.0, -1.5], i as f32), ..camera };
        for i in 0..64 {
            run.frame(&mut scene, there(i), halton(i), way, Light::Raw);
        }
        let walked = run.picture(&run.main);
        walked.write(&format!("air-{slot}-walk.ppm"));
        let walked_plain = run.plain_air(&mut scene, there(63), 400);
        walked_plain.write(&format!("air-{slot}-walk-plain.ppm"));
        let error = masked(&walked, &walked_plain).error(&walked_plain);
        checks.say(error < 0.03, format!("air, {name}, walking: relative squared error {error:.5} (0.03 allowed)"));
        // Its light gone: what the average still holds 15 frames on.
        let mut dark = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &Plan { lamps: vec![], info: Info { flags: INFO_SKY, ..Info::default() }, ..dark_room(slot) });
        run.restart();
        for i in 0..79 {
            run.frame(if i < 64 { &mut scene } else { &mut dark }, camera, halton(i), way, Light::Raw);
        }
        let left = masked(&run.picture(&run.main), &plain).mean(|_, _| true) / masked(&still, &plain).mean(|_, _| true);
        checks.say(left < 0.35, format!("air, {name}: {:.0} % of the light is left 15 frames after it went (35 % allowed)", left * 100.0));
    }
    // Glowing surfaces, asked directly against one ray any way; the walls black, as above.
    let mut plan = neon(vec![]);
    for o in &mut plan.objects {
        o.material = Material { emissive: o.material.emissive, flags: o.material.flags, reflectance: 0.0, ..paint([0.0; 3], 1.0) };
    }
    let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
    run.medium = Some((AIR, vec![], false));
    let plain = clear_of_glow(&run.plain_air(&mut scene, NEON, 2000));
    run.restart();
    for i in 0..96 {
        run.frame(&mut scene, NEON, halton(i), way, Light::Raw);
    }
    let still = run.picture(&run.main);
    still.write("air-neon.ppm");
    plain.write("air-neon-plain.ppm");
    // How uneven it is ten frames after a reset and later, and what it was when a ray had to find the
    // tubes by chance.
    for (name, list, frames, most) in [("3 frames after a reset", true, 3, f64::MAX), ("10 frames after a reset", true, 10, 0.15), ("settled", true, 64, 0.15), ("settled, the tubes not listed", false, 64, f64::MAX)] {
        scene.list = list;
        run.restart();
        for i in 0..frames {
            run.frame(&mut scene, NEON, halton(i), way, Light::Raw);
        }
        let (usual, largest) = blotches(&masked(&run.picture(&run.main), &plain), &plain);
        checks.say(usual < most, format!("air, neon, {name}: blotches of {:.1} % of the light, the largest {:.0} %", usual * 100.0, largest * 100.0));
    }
    checks.near("air, neon", masked(&still, &plain).mean(|_, _| true), plain.mean(|_, _| true), 0.05);
}

/// Daylight from an opening in the left wall, straight across the view: by hand, and with a post in it.
fn shafts(rig: &Rig, checks: &mut Checks) {
    let camera = Camera { eye: [0.0, 150.0, 380.0], to: [0.0, 150.0, -100.0], fov: 1.2 };
    let way = Way { bounces: 0, ..GAME };
    let medium = Medium { phase: 0.0, wisps: 0.0, dust: 0.0, height: 0.0, ..AIR };
    let shaft = Shaft { a: [-395.0, 150.0, -100.0], axis: [1.0, 0.0, 0.0], length: 600.0, u: [0.0, 1.0, 0.0], v: [0.0, 0.0, 1.0], half_a: [40.0; 2], half_b: [40.0; 2], lean: [0.0; 2], light: [10.0; 3], falls: [0.0; 2] };
    let mut run = Run::new(rig, [640, 360]);
    run.medium = Some((medium, vec![shaft], false));
    // The way through it: a wall with no lit window in it lets light in by nine tenths of the opening.
    let thick = 80.0 * 0.9;
    // What is left of its light so far in: PT_SHAFT_FADE and PT_SHAFT_GONE of fog.wgsl.
    let gone = ((395.0_f32 / 600.0 - 1.0) / (5.0 - 1.0)).clamp(0.0, 1.0);
    let left = 1.0 - gone * gone * (3.0 - 2.0 * gone);
    let truth = f64::from(medium.extinction * medium.albedo * 10.0 / (4.0 * PI) * thick * left * (-medium.extinction * 480.0).exp());
    for (name, post) in [("open", false), ("a post in it", true)] {
        let mut plan = Plan { lamps: vec![], ..dark_room(false) };
        plan.objects.truncate(1);
        if post {
            plan.objects.push(object(Shape::default().cuboid([-200.0, 0.0, -160.0], [-190.0, 300.0, -40.0]), Material { reflectance: 0.0, ..paint([0.0; 3], 1.0) }));
        }
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        run.restart();
        for i in 0..96 {
            run.frame(&mut scene, camera, halton(i), way, Light::Raw);
        }
        let picture = run.picture(&run.main);
        picture.write(&format!("shaft-{post}.ppm"));
        let found = picture.mean(|x, y| (0.47..0.53).contains(&x) && (0.49..0.51).contains(&y));
        if post {
            checks.say(found < 0.02 * truth, format!("a shaft of daylight, {name}: {found:.5}, none allowed past it"));
        } else {
            checks.near(&format!("a shaft of daylight, {name}"), found, truth, 0.15);
        }
    }
    // Four lit panes in the wall, and dark bars between them: a beam each. Seen from nearer, along the upper
    // two and along the bar under them, a metre and three metres into the room.
    let camera = Camera { eye: [-200.0, 150.0, 120.0], to: [-200.0, 150.0, -100.0], fov: 1.2 };
    let mut plan = Plan { lamps: vec![], ..dark_room(false) };
    plan.objects.truncate(1);
    for (y, z) in [(154.0, -136.0), (154.0, -96.0), (114.0, -136.0), (114.0, -96.0)] {
        plan.objects.push(object(Shape::default().quad([-399.0, y, z], [0.0, 0.0, 32.0], [0.0, 32.0, 0.0]), Material { emissive: [6.0; 3], reflectance: 0.0, ..paint([0.0; 3], 1.0) }));
    }
    let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
    let mut seen = |spread: f32| {
        run.medium = Some((Medium { pane_spread: spread, room: 0.0, ..medium }, vec![shaft], false));
        run.restart();
        for i in 0..96 {
            run.frame(&mut scene, camera, halton(i), way, Light::Raw);
        }
        let picture = run.picture(&run.main);
        picture.write(&format!("shaft-panes-{spread}.ppm"));
        // The picture's height is 2 tan(0.6) x 220 = 301 units there, its width 535.
        [-330.0f32, -190.0].map(|x| {
            let at = |y: f32| picture.mean(|u, v| (u - (0.5 + (x + 200.0) / 535.0)).abs() < 0.02 && (v - (0.5 - (y - 150.0) / 301.0)).abs() < 0.008);
            at(150.0) / at(170.0)
        })
    };
    let ([near, far], wide) = (seen(0.02), seen(0.2));
    checks.say(near < 0.45 && near < far && far < 0.8, format!("a window's bar in the air: {near:.2} of its panes' light a metre in, {far:.2} three metres in"));
    checks.say(wide[1] > 0.9, format!("where the light spreads ten times as wide: {:.2}", wide[1]));
}

/// The same daylight on the wall across the room: the panes' shape in it, as bright as they say, and a post's
/// shadow.
fn sunlit(rig: &Rig, checks: &mut Checks) {
    let camera = Camera { eye: [-150.0, 150.0, -100.0], to: [390.0, 150.0, -100.0], fov: 0.6 };
    let way = Way { bounces: 0, ..GAME };
    let clear = Medium { extinction: 0.0, dust: 0.0, room: 0.0, ..AIR };
    let shaft = Shaft { a: [-395.0, 150.0, -100.0], axis: [1.0, 0.0, 0.0], length: 600.0, u: [0.0, 1.0, 0.0], v: [0.0, 0.0, 1.0], half_a: [40.0; 2], half_b: [40.0; 2], lean: [0.0; 2], light: [10.0; 3], falls: [0.2, 0.005] };
    for post in [false, true] {
        let mut plan = Plan { lamps: vec![], ..dark_room(false) };
        plan.objects.truncate(1);
        plan.objects.push(object(Shape::default().quad([399.0, 50.0, -200.0], [0.0, 0.0, 200.0], [0.0, 200.0, 0.0]), Material { reflectance: 0.0, ..paint([0.8; 3], 1.0) }));
        // Four panes, lit too weakly to light the room themselves.
        for (y, z) in [(154.0, -136.0), (154.0, -96.0), (114.0, -136.0), (114.0, -96.0)] {
            plan.objects.push(object(Shape::default().quad([-399.0, y, z], [0.0, 0.0, 32.0], [0.0, 32.0, 0.0]), Material { emissive: [0.01; 3], reflectance: 0.0, ..paint([0.0; 3], 1.0) }));
        }
        if post {
            plan.objects.push(object(Shape::default().cuboid([-200.0, 0.0, -140.0], [-190.0, 300.0, -100.0]), Material { reflectance: 0.0, ..paint([0.0; 3], 1.0) }));
        }
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        let mut run = Run::new(rig, [640, 360]);
        run.medium = Some((clear, vec![shaft], false));
        for i in 0..64 {
            run.frame(&mut scene, camera, halton(i), way, Light::Mean);
        }
        let picture = run.picture(&run.main);
        picture.write(&format!("sunlit-{post}.ppm"));
        // The far wall stands 550 units off: 340 high in the picture and 605 wide; z runs to the right.
        let at = |y: f32, z: f32| picture.mean(|u, v| (u - (0.5 + (z + 100.0) / 605.0)).abs() < 0.006 && (v - (0.5 - (y - 150.0) / 340.0)).abs() < 0.01);
        let (panes, bar, beside) = ([at(170.0, -120.0), at(170.0, -80.0), at(130.0, -120.0), at(130.0, -80.0)], at(170.0, -100.0), at(210.0, -100.0));
        println!("pt-check: daylight on a wall, a post {post}: panes {panes:.4?}, the bar {bar:.4}, beside {beside:.4}");
        checks.say(beside < 0.01 * panes[1].max(panes[0]) && bar < 0.4 * panes[1].max(panes[0]), "daylight on a wall: dark beside the window's shape, and its bar in it".into());
        // One pane in two is behind the post, whichever side of the picture that is.
        let (least, most) = (panes[0].min(panes[1]), panes[0].max(panes[1]));
        checks.say(if post { least < 0.02 * most } else { least > 0.9 * most }, format!("daylight on a wall, a post {post}: its two sides {least:.4} and {most:.4}"));
    }
}

/// Shadow contrast: a yard in a low sun, half of it behind a wall, there a lamp and a dark shed.
fn shade(rig: &Rig, checks: &mut Checks) {
    const DRAWN: f32 = 0.4;
    let grey = |c: f32| Material { reflectance: 0.0, ..paint([c; 3], 1.0) };
    let mut objects = vec![object(Shape::default().quad([-3000.0, 0.0, 3000.0], [6000.0, 0.0, 0.0], [0.0, 0.0, -6000.0]), grey(0.5))];
    objects.push(object(Shape::default().cuboid([-20.0, 0.0, -600.0], [0.0, 400.0, 600.0]), grey(0.5)));
    // Open toward the yard.
    for (least, most) in [([-300.0, 150.0, -400.0], [-100.0, 160.0, -200.0]), ([-300.0, 0.0, -400.0], [-290.0, 150.0, -200.0]), ([-300.0, 0.0, -400.0], [-100.0, 150.0, -390.0]), ([-110.0, 0.0, -400.0], [-100.0, 150.0, -200.0])] {
        objects.push(object(Shape::default().cuboid(least, most), grey(0.5)));
    }
    let info = Info { flags: INFO_SKY, sky_scale: 1.0, sun_to: scene::normalize([1.0, 0.8, 0.0]), sun_cos: 0.0047f32.cos(), sun_light: [8.0; 3], ..Info::default() };
    let plan = Plan { objects, lamps: vec![lamp([-150.0, 60.0, 0.0], [2.5; 3], 600.0, 4.0)], info, sky: [[0.05; 3]; 6] };
    let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
    let camera = Camera { eye: [-500.0, 520.0, 700.0], to: [-120.0, 40.0, -120.0], fov: 1.1 };
    let mut run = Run::new(rig, [480, 270]);
    let dark = Plan { lamps: vec![], info: Info { flags: 0, ..plan.info }, ..plan };
    let mut only_sun = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &dark);
    let sun = mean_of(&mut run, &mut only_sun, camera, Way { bounces: 0, ..TRUTH }, 64).coarse();
    let way = |shade| Way { shade, ..CACHED };
    let mut settled = |camera, shade| {
        run.restart();
        for _ in 0..200 {
            run.frame(&mut scene, camera, [0.0; 2], way(shade), Light::Raw);
        }
        // A mean of frames whose cells and whose mean are settled.
        let mut sum: Option<Picture> = None;
        for _ in 0..400 {
            run.frame(&mut scene, camera, [0.0; 2], way(shade), Light::Raw);
            let p = run.picture(&run.main);
            match &mut sum {
                None => sum = Some(p),
                Some(s) => s.texels.iter_mut().zip(&p.texels).for_each(|(s, p)| (0..4).for_each(|k| s[k] += p[k])),
            }
        }
        let mut sum = sum.expect("frames");
        sum.texels.iter_mut().for_each(|t| t.iter_mut().for_each(|c| *c /= 400.0));
        sum
    };
    let (was, now) = (settled(camera, 0.0), settled(camera, DRAWN));
    was.write("shade-was.ppm");
    now.write("shade-now.ppm");
    let (was, now) = (was.coarse(), now.coarse());
    let most_sun = sun.texels.iter().map(rig::luminance).fold(0.0, f64::max);
    let of = |lit: bool| -> Vec<(f64, f64)> {
        let here = |s: f64| if lit { s > 0.6 * most_sun } else { s == 0.0 };
        // Not the sky, which nothing lights.
        was.texels.iter().zip(&now.texels).zip(&sun.texels).filter(|((a, _), s)| rig::luminance(a) > 0.0 && here(rig::luminance(s))).map(|((a, b), _)| (rig::luminance(a), rig::luminance(b))).collect()
    };
    let (lit, mut shaded) = (of(true), of(false));
    let mean = |v: &[(f64, f64)], f: &dyn Fn(&(f64, f64)) -> f64| v.iter().map(f).sum::<f64>() / v.len().max(1) as f64;
    checks.near("shadow contrast, what the sun shines on", mean(&lit, &|v| v.1), mean(&lit, &|v| v.0), 0.02);
    shaded.sort_by(|a, b| a.0.total_cmp(&b.0));
    let tenth = shaded.len() / 10;
    let (low, high) = (&shaded[..tenth], &shaded[shaded.len() - tenth..]);
    let [low_was, low_now, high_was, high_now] = [mean(low, &|v| v.0), mean(low, &|v| v.1), mean(high, &|v| v.0), mean(high, &|v| v.1)];
    checks.say(low_now > 1.1 * low_was && high_now < 0.9 * high_was, format!("shadow contrast, in the shade: the darkest tenth {low_was:.4} to {low_now:.4}, the brightest {high_was:.4} to {high_now:.4}"));
    checks.near("shadow contrast, in the shade: the mean to the eye", mean(&shaded, &|v| v.1.max(0.0).sqrt()), mean(&shaded, &|v| v.0.max(0.0).sqrt()), 0.25);
    let brightest = shaded.iter().map(|v| v.1).fold(0.0, f64::max);
    checks.say(brightest < mean(&lit, &|v| v.0), format!("shadow contrast, the brightest in the shade {brightest:.4}, in the sun {:.4}", mean(&lit, &|v| v.0)));
    // Seen from elsewhere, the same place is as bright: looking down at the ground by the shed, near and with all of the yard.
    let spot = |p: &Picture| p.mean(|u, v| (u - 0.5).abs() < 0.03 && (v - 0.5).abs() < 0.03);
    let views = [[-250.0, 300.0, 120.0], [-700.0, 600.0, 500.0], [-900.0, 200.0, 0.0]].map(|eye| {
        let camera = Camera { eye, to: [-250.0, 0.0, 100.0], fov: if eye[1] == 300.0 { 0.5 } else { 1.1 } };
        spot(&settled(camera, DRAWN)) / spot(&settled(camera, 0.0))
    });
    let (least, most) = (views.iter().copied().fold(f64::MAX, f64::min), views.iter().copied().fold(0.0, f64::max));
    checks.say(most < 1.2 * least, format!("shadow contrast, one place from three sides becomes {views:.3?} times as bright"));
}

const SKIN: V3 = [0.75, 0.55, 0.45];

fn skin(base: V3) -> Material {
    Material { flags: FLAG_SKIN | FLAG_CULL_BACK, reflectance: 0.42, ..paint(base, 0.47) }
}

/// A head of 20 cm with an ear 4 mm thick on either side, a brow that shades it, on a painted neck.
fn head() -> Plan {
    let mut objects = vec![object(Shape::default().sphere([0.0; 3], 7.0).cuboid([-11.0, -2.0, -0.14], [-6.0, 3.0, 0.14]).cuboid([6.0, -2.0, -0.14], [11.0, 3.0, 0.14]), skin(SKIN))];
    objects.push(object(Shape::default().cuboid([-9.0, 4.0, 4.0], [9.0, 4.6, 12.0]), paint([0.3, 0.25, 0.2], 0.9)));
    objects.push(object(Shape::default().cuboid([-3.0, -20.0, -3.0], [3.0, -6.5, 3.0]), paint([0.4, 0.4, 0.45], 0.9)));
    Plan {
        objects,
        lamps: vec![],
        info: Info { flags: INFO_SKY, sky_scale: 0.3, sun_to: scene::normalize([0.6, 0.6, 0.55]), sun_cos: 0.0047f32.cos(), sun_light: [4.0, 3.8, 3.5], ..Info::default() },
        sky: [[0.5, 0.6, 0.9]; 6],
    }
}

const FACE: Camera = Camera { eye: [0.0, 0.0, 45.0], to: [0.0; 3], fov: 0.5 };

/// Light through skin: nothing gained or lost, red the farthest, and only in skin.
fn scattering(rig: &Rig, checks: &mut Checks) {
    let mut run = Run::new(rig, [256, 256]);
    let plain = |way: Way| Way { skin: 0.0, ..way };
    let white = Info { flags: INFO_SKY, sky_scale: 1.0, ..Info::default() };
    // White skin under a white sky, thick and thin.
    for (name, shape, eye, edge) in [("a ball of 20 cm", Shape::default().sphere([0.0; 3], 7.0), 42.0, 0.32), ("a leaf 3 mm thick", Shape::default().cuboid([-7.0, -7.0, -0.1], [7.0, 7.0, 0.1]), 42.0, 0.3)] {
        let plan = Plan { objects: vec![object(shape, Material { reflectance: 0.42, ..skin([1.0; 3]) })], lamps: vec![], info: white, sky: [[1.0; 3]; 6] };
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        let camera = Camera { eye: [0.0, 0.0, eye], to: [0.0; 3], fov: 0.4 };
        let picture = mean_of(&mut run, &mut scene, camera, Way { bounces: 8, ..TRUTH }, 256);
        checks.near(&format!("skin, furnace, {name}"), picture.mean(|x, y| (x - 0.5).hypot(y - 0.5) < edge), 1.0, 0.02);
    }
    // A flat wall half in the shadow of an edge.
    let sun = |to: V3| Info { sun_to: scene::normalize(to), sun_cos: 0.0047f32.cos(), sun_light: [PI; 3], ..Info::default() };
    let half = |material| Plan { objects: vec![object(Shape::default().quad([-40.0, -40.0, 0.0], [80.0, 0.0, 0.0], [0.0, 80.0, 0.0]), material), object(Shape::default().quad([-80.0, -80.0, 5.0], [80.0, 0.0, 0.0], [0.0, 160.0, 0.0]), paint([0.0; 3], 1.0))], lamps: vec![], info: sun([0.0, 0.0, 1.0]), sky: [[0.0; 3]; 6] };
    // Under the edge, so that the shadow's border is seen from the lit side.
    let camera = Camera { eye: [9.0, 0.0, 9.0], to: [0.0; 3], fov: 0.12 };
    let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &half(skin([1.0; 3])));
    let direct = Way { bounces: 0, ..TRUTH };
    mean_of(&mut run, &mut scene, camera, plain(direct), 1024);
    let sharp = run.mean_diffuse();
    mean_of(&mut run, &mut scene, camera, direct, 4096);
    let soft = run.mean_diffuse();
    soft.write("skin-edge.ppm");
    let lit = |p: &Picture, k: usize, of: &dyn Fn(f32) -> bool| {
        let (sum, count) = p.texels.iter().enumerate().filter(|(i, _)| of(((*i as u32 % 256) as f32 + 0.5) / 256.0)).fold((0.0f64, 0u32), |(s, c), (_, t)| (s + f64::from(t[k]), c + 1));
        sum / f64::from(count.max(1))
    };
    let names = ["red", "green", "blue"];
    for (k, name) in names.iter().enumerate() {
        checks.near(&format!("skin, a wall half in shadow, {name}"), lit(&soft, k, &|_| true), lit(&sharp, k, &|_| true), 0.02);
        checks.say(lit(&soft, k, &|x| x > 0.95) <= lit(&sharp, k, &|x| x > 0.95) * 1.01, format!("skin, its lit side, {name}: {:.4} against {:.4} plain", lit(&soft, k, &|x| x > 0.95), lit(&sharp, k, &|x| x > 0.95)));
    }
    let dark = [0, 1, 2].map(|k| lit(&soft, k, &|x| (0.3..0.48).contains(&x)));
    checks.say(dark[0] > 1.5 * dark[1] && dark[1] > dark[2] && lit(&sharp, 0, &|x| (0.3..0.48).contains(&x)) < 1e-3, format!("skin, just inside the shadow: {dark:.4?} (red the farthest)"));
    // The sun behind it: through an ear, not through a head.
    let mut through = Vec::new();
    for thick in [3.0f32, 6.0, 200.0] {
        let z = thick / 14.3;
        let plan = Plan { objects: vec![object(Shape::default().cuboid([-20.0, -20.0, -z], [20.0, 20.0, 0.0]), skin([1.0; 3]))], lamps: vec![], info: sun([0.0, 0.0, -1.0]), sky: [[0.0; 3]; 6] };
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        mean_of(&mut run, &mut scene, Camera { eye: [0.0, 0.0, 20.0], to: [0.0; 3], fov: 0.2 }, direct, 256);
        let p = run.mean_diffuse();
        through.push([0, 1, 2].map(|k| lit(&p, k, &|_| true)));
    }
    let [ear, thicker, block] = [through[0], through[1], through[2]];
    checks.say(ear[0] > 0.05 && ear[0] < 0.5 && ear[0] > ear[1] && ear[1] > ear[2] && thicker[0] < ear[0] && block == [0.0; 3], format!("skin, the sun behind 3 mm, 6 mm and 200 mm (the lit side has 1): {ear:.3?}, {thicker:.3?}, {block:.3?}"));
    // A coarse ball in a low sun against a fine one: no triangle dark that should be lit. With a bar
    // before it, whose shadow stays. Without the skin's mark the fault is there to be seen.
    let ball = |rings, material: Material, mask: u8, bar: bool| Plan {
        objects: std::iter::once(Object { mask, ..object(Shape::default().ball([0.0; 3], 7.0, rings), material) }).chain(bar.then(|| object(Shape::default().cuboid([1.5, -9.0, 7.3], [2.3, 9.0, 7.5]), paint([0.0; 3], 1.0)))).collect(),
        lamps: vec![],
        info: sun([1.0, 0.15, 0.35]),
        sky: [[0.0; 3]; 6],
    };
    let camera = Camera { eye: [0.0, 0.0, 42.0], to: [0.0; 3], fov: 0.4 };
    let mut look = |rings, material, mask, bar, name: &str| {
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &ball(rings, material, mask, bar));
        mean_of(&mut run, &mut scene, camera, plain(direct), 256);
        let p = run.mean_diffuse();
        p.write(name);
        p
    };
    let unmarked = Material { flags: FLAG_CULL_BACK, ..skin([1.0; 3]) };
    // The share of the texels the fine one has `here` that the coarse one has `bad`, off the outline.
    let share = |fine: &Picture, p: &Picture, here: &dyn Fn(f32) -> bool, bad: &dyn Fn(f32, f32) -> bool| {
        let all: Vec<(f32, f32)> = fine.texels.iter().zip(&p.texels).enumerate().filter(|(i, (f, _))| ((i % 256) as f32 - 127.5).hypot((i / 256) as f32 - 127.5) < 95.0 && here(f[0])).map(|(_, (f, t))| (f[0], t[0])).collect();
        all.iter().filter(|(f, t)| bad(*f, *t)).count() as f64 / all.len().max(1) as f64
    };
    let fine = look(192, skin([1.0; 3]), MASK_WORLD, false, "ball-fine.ppm");
    let [dark, worn, dark_plain] = [(skin([1.0; 3]), MASK_WORLD, "ball-skin.ppm"), (unmarked, MASK_ACTOR, "ball-worn.ppm"), (unmarked, MASK_WORLD, "ball-plain.ppm")].map(|(m, mask, name)| share(&fine, &look(14, m, mask, false, name), &|f| f > 0.1, &|f, t| t < 0.75 * f));
    checks.say(dark < 0.01 && dark_plain > 2.0 * dark && dark_plain > 0.01, format!("skin, a coarse ball in a low sun: {:.2} % of it a quarter too dark or more ({:.2} % without the mark)", dark * 100.0, dark_plain * 100.0));
    checks.say(worn < 0.01, format!("cloth, the same ball: {:.2} %", worn * 100.0));
    let fine = look(192, skin([1.0; 3]), MASK_WORLD, true, "ball-bar-fine.ppm");
    for (name, m, mask) in [("skin", skin([1.0; 3]), MASK_WORLD), ("cloth", unmarked, MASK_ACTOR)] {
        let leaks = share(&fine, &look(14, m, mask, true, &format!("ball-bar-{name}.ppm")), &|f| f < 1e-4, &|_, t| t > 0.1);
        checks.say(leaks < 0.03, format!("{name}, a bar before it: {:.2} % of the shade wrongly lit", leaks * 100.0));
    }
    // Nothing else changes: to the last bit.
    let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &cornell([0.0; 3]));
    let [with, without] = [GAME, plain(GAME)].map(|way| {
        run.restart();
        run.seed(5);
        run.frame(&mut scene, BOX, [0.0; 2], way, Light::Raw);
        run.picture(&run.main)
    });
    checks.say(with.texels == without.texels, "skin, a room with none in it is the same to the last bit".into());

    // A face, for the eye, and how restless it is.
    let mut run = Run::new(rig, [960, 540]);
    let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &head());
    for (name, way) in [("plain", plain(GAME)), ("skin", GAME)] {
        let truth = mean_of(&mut run, &mut scene, FACE, way, 2048);
        truth.write(&format!("face-{name}-truth.ppm"));
        run.restart();
        run.seed(0);
        run.frame(&mut scene, FACE, [0.0; 2], way, Light::Raw);
        let raw = run.picture(&run.main);
        run.restart();
        run.seed(0);
        for _ in 0..64 {
            run.frame(&mut scene, FACE, [0.0; 2], way, Light::Denoised);
        }
        let first = run.picture(&run.main);
        checks.sound(&format!("face, {name}"), &run);
        run.frame(&mut scene, FACE, [0.0; 2], way, Light::Denoised);
        let next = run.picture(&run.main);
        next.write(&format!("face-{name}-denoised.ppm"));
        let error = next.error(&truth);
        checks.say(error < 0.006, format!("face, {name}: denoised, relative squared error {error:.5} (0.006 allowed); one raw frame {:.3}; from frame to frame {:.2} %", raw.error(&truth), next.error(&first).sqrt() * 100.0));
    }
}

/// The trace of a face that fills a 4K picture, with light through its skin and without.
fn skin_times(rig: &Rig) {
    let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &head());
    let near = Camera { eye: [0.0, 0.0, 14.0], to: [0.0; 3], fov: 0.5 };
    let mut run = Run::new(rig, [3840, 2160]);
    for (name, skin) in [("without scattering", 0.0), ("with it", GAME.skin), ("without, again", 0.0), ("with it, again", GAME.skin)] {
        let mut all: Vec<f64> = Vec::new();
        for i in 0..40 {
            run.frame(&mut scene, near, halton(i), Way { skin, ..GAME }, Light::Denoised);
            if i >= 10 {
                all.push(run.times()[0]);
            }
        }
        all.sort_by(f64::total_cmp);
        println!("pt-check: a face filling 3840 x 2160, {name}: trace {:.2} ms", all[all.len() / 2]);
    }
}

/// The light cache against the plain integrator with bounces to spare, and what it does for one frame.
fn cached(rig: &Rig, checks: &mut Checks) {
    let mut run = Run::new(rig, [320, 240]);
    let lit = vec![lamp([-150.0, 200.0, 100.0], [0.4, 0.35, 0.3], 500.0, 5.0)];
    for (name, plan, camera) in [("box", cornell([0.0; 3]), BOX), ("yard", yard(), YARD), ("neon", neon(lit), NEON), ("hall", hall(), HALL)] {
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        let truth = run.brute(&mut scene, camera, 10, 3000);
        let held = |run: &mut Run, picture: Picture| {
            let mut out = run.without_glow(&picture);
            for (t, b) in out.texels.iter_mut().zip(&truth.texels) {
                if b[3] == 0.0 {
                    *t = [0.0; 4];
                }
            }
            out
        };
        let mean = mean_of(&mut run, &mut scene, camera, CACHED, 3000);
        let mean = held(&mut run, mean);
        mean.write(&format!("{name}-cached.ppm"));
        truth.write(&format!("{name}-all-bounces.ppm"));
        checks.near(&format!("{name}, with the light cache, against 10 bounces"), mean.mean(|_, _| true), truth.mean(|_, _| true), 0.04);
        let error = mean.coarse().error(&truth.coarse());
        checks.say(error < 0.01, format!("{name}, with the light cache: relative squared error of blocks of 8 x 8 pixels {error:.5} (0.01 allowed)"));
        // One frame, the cache as it stands, and the same without.
        run.frame(&mut scene, camera, [0.0; 2], CACHED, Light::Raw);
        let with = run.picture(&run.main);
        run.frame(&mut scene, camera, [0.0; 2], Way { flags: 0, ..CACHED }, Light::Raw);
        let without = run.picture(&run.main);
        let (with, without) = (held(&mut run, with), held(&mut run, without));
        println!("pt-check: {name}: one raw frame's relative squared error {:.3} with the cache, {:.3} without", with.error(&truth), without.error(&truth));
    }
}

/// How soon the light cache has the light: from empty, and after lamps go out and on again; and what its
/// settled picture does over time.
fn young(rig: &Rig, checks: &mut Checks) {
    const AT: [u32; 9] = [5, 10, 20, 30, 45, 64, 100, 200, 400];
    let mut run = Run::new(rig, [640, 360]);
    let whole = Way { bounces: 10, ..GAME };
    let way = Way { flags: CACHED.flags, ..GAME };
    // Every how many lamps one goes out.
    for (name, plan, camera, every) in [("box", cornell([0.0; 3]), BOX, 5), ("hall", hall(), HALL, 3)] {
        let mut out = Plan { lamps: plan.lamps.clone(), objects: vec![], ..plan };
        for lamp in out.lamps.iter_mut().step_by(every) {
            lamp.light = [0.0; 3];
        }
        let out = Plan { objects: plan.objects, ..out };
        let mut dark = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &out);
        let lit = Plan { lamps: plan.lamps, ..out };
        let mut lit = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &lit);
        let [bright, dim] = [&mut lit, &mut dark].map(|scene| mean_of(&mut run, scene, camera, whole, 1500).mean(|_, _| true));
        let mut follow = |run: &mut Run, scene: &mut Scene, what: &str, truth: f64, told: bool| {
            let mut said = String::new();
            let mut late = 0.0;
            for i in 1..=AT[8] {
                // The cache empties at the first frame anyway where nothing was before it.
                let flags = way.flags | if told && i == 1 { FRAME_HURRY } else { 0 } | if told && i <= WARY_FRAMES { FRAME_WARY } else { 0 };
                run.frame(scene, camera, [0.0; 2], Way { flags, ..way }, Light::Raw);
                if AT.contains(&i) {
                    let off = (run.picture(&run.main).mean(|_, _| true) / truth - 1.0) * 100.0;
                    said += &format!(" {i}: {off:+.2} %");
                    late = if i == 30 { off } else { late };
                }
            }
            if told {
                checks.say(late.abs() < 2.0, format!("{name}, {what}: brightness after 30 frames {late:+.2} % (2 % allowed);{said}"));
            } else {
                println!("pt-check: {name}, {what}: brightness after{said}");
            }
        };
        run.restart();
        follow(&mut run, &mut lit, "the light cache from empty", bright, true);
        follow(&mut run, &mut dark, "lamps out", dim, true);
        follow(&mut run, &mut lit, "lamps on again", bright, true);
        // By the cells' own judgement, as a lamp's flicker comes: slower.
        follow(&mut run, &mut dark, "lamps out, untold", dim, false);
        follow(&mut run, &mut lit, "lamps on again, untold", bright, false);
        // Slow change of a still, settled picture, in blocks of 8 x 8 pixels.
        run.settle(&mut lit, camera, way);
        let mut seen: Vec<Picture> = Vec::new();
        for i in 0..240 {
            run.frame(&mut lit, camera, [0.0; 2], way, Light::Denoised);
            if i % 10 == 0 {
                seen.push(run.picture(&run.main).coarse());
            }
        }
        let count = seen.len() as f64;
        let blocks = seen[0].texels.len();
        let boil = (0..blocks).map(|b| {
            let of: Vec<f64> = seen.iter().map(|p| rig::luminance(&p.texels[b])).collect();
            let mean = of.iter().sum::<f64>() / count;
            (of.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / count).sqrt() / mean.max(1e-3)
        });
        println!("pt-check: {name}, settled: blocks change by {:.3} % over 240 frames", boil.sum::<f64>() / blocks as f64 * 100.0);
    }
}

fn times(rig: &Rig) {
    for way in [GAME, CACHED, Way { shade: 0.4, ..CACHED }] {
        println!("pt-check: {} the light cache{}", if way.flags == 0 { "without" } else { "with" }, if way.shade > 0.0 { " and shadow contrast" } else { "" });
        times_of(rig, way);
    }
}

fn times_of(rig: &Rig, way: Way) {
    for (name, plan, camera) in [("hall of 80 lamps", hall(), HALL), ("neon", neon(vec![]), NEON), ("yard", yard(), YARD)] {
        let mut scene = Scene::new(&rig.gpu.device, &rig.gpu.queue, &rig.layouts, &plan);
        for size in [[1920, 1080], [2560, 1440], [3840, 2160]] {
            let mut run = Run::new(rig, size);
            run.medium = Some((AIR, vec![], false));
            let mut all: Vec<[f64; 4]> = Vec::new();
            for i in 0..80 {
                run.frame(&mut scene, camera, halton(i), way, Light::Denoised);
                if i >= 40 {
                    all.push(run.times());
                }
            }
            let middle = |k: usize| {
                let mut t: Vec<f64> = all.iter().map(|t| t[k]).collect();
                t.sort_by(f64::total_cmp);
                t[t.len() / 2]
            };
            let parts: Vec<String> = rig::PASSES.iter().enumerate().map(|(k, n)| format!("{n} {:.2} ms", middle(k))).collect();
            println!("pt-check: {name}, {} x {}: {}", size[0], size[1], parts.join(", "));
        }
    }
}

fn main() {
    let gpu = match gpu::Gpu::open() {
        Ok(gpu) => gpu,
        Err(why) => return println!("pt-check: unsupported: {why}"),
    };
    println!("pt-check: {}", gpu.name);
    let start = std::time::Instant::now();
    let rig = match Rig::new(gpu) {
        Ok(rig) => rig,
        Err(why) => {
            println!("pt-check: FAIL: {why}");
            std::process::exit(1);
        }
    };
    let only = std::env::args().nth(1);
    let wants = |name: &str| only.as_deref().is_none_or(|o| o == name);
    let mut checks = Checks { failed: 0 };
    if wants("furnace") {
        furnace(&rig, &mut checks);
    }
    if wants("plane") {
        plane(&rig, &mut checks);
    }
    if wants("agreement") {
        agreement(&rig, &mut checks);
    }
    if wants("young") {
        young(&rig, &mut checks);
    }
    if wants("grid") {
        grid(&rig, &mut checks);
    }
    if wants("glowing") {
        glowing(&rig, &mut checks);
        mixed(&rig, &mut checks);
    }
    if wants("bulb") {
        bulb(&rig, &mut checks);
    }
    if wants("cached") {
        cached(&rig, &mut checks);
    }
    if wants("denoised") {
        denoised(&rig, &mut checks);
    }
    if wants("air") {
        air(&rig, &mut checks);
    }
    if wants("shafts") {
        shafts(&rig, &mut checks);
        sunlit(&rig, &mut checks);
    }
    if wants("shade") {
        shade(&rig, &mut checks);
    }
    if wants("skin") {
        scattering(&rig, &mut checks);
        skin_times(&rig);
    }
    if wants("shelter") {
        shelter(&rig, &mut checks);
    }
    if wants("times") {
        times(&rig);
    }
    println!("pt-check: {} failed, {:.0} s", checks.failed, start.elapsed().as_secs_f64());
    if checks.failed > 0 {
        std::process::exit(1);
    }
}
