// A patch of grass as triangles (docs/design/path-tracing.md) [design]: each of its plants from the
// model's vertices and the plant's record, as nvforever's grass.wesl places, sways, sinks and colours
// them in the picture at the same time, so that a blade's shadow starts at the blade. Whole vertices
// of 12 words, in the patch's own (its cell's) space. Its own text, not after contract.wgsl.

struct Job {
    x: vec4<f32>, y: vec4<f32>, z: vec4<f32>,  // the world from the patch, three rows
    wind: vec4<f32>,         // GrassParams' `wind`, `motion`
    motion: vec4<f32>,
    eye: vec4<f32>,          // the eye in the world; w: seconds
    shape: vec4<f32>,        // x: the model's reach across; y: 1 with the canopy's normals and colours
    first_plant: u32,        // in records of `plants`
    plants: u32,
    vertices: u32,           // of one plant
    out_at: u32,             // words into `whole`
}

// grass.wesl `GrassRecord`: there is what each holds of a model's vertex and of a plant.
struct Record { a: vec4<f32>, b: vec4<f32>, c: vec4<f32> }

@group(0) @binding(0) var<uniform> job: Job;
@group(0) @binding(1) var<storage, read> model: array<Record>;
@group(0) @binding(2) var<storage, read> plants: array<Record>;
@group(0) @binding(3) var<storage, read_write> whole: array<f32>;
@group(0) @binding(4) var burn_map: texture_2d<f32>;

fn to_world(p: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(dot(job.x, vec4<f32>(p, 1.0)), dot(job.y, vec4<f32>(p, 1.0)), dot(job.z, vec4<f32>(p, 1.0)));
}

// A way in the world as one in the patch's space, which is turned and scaled evenly.
fn from_world(d: vec3<f32>) -> vec3<f32> {
    return (d.x * job.x.xyz + d.y * job.y.xyz + d.z * job.z.xyz) / dot(job.x.xyz, job.x.xyz);
}

// grass.wesl `burn_at`.
fn burn_at(world: vec3<f32>) -> f32 {
    let square = vec2<i32>(floor(vec2<f32>(world.x, -world.z) / 64.0));
    return textureLoad(burn_map, ((square % 512) + 512) % 512, 0).r;
}

// grass.wesl `lean_onto`.
fn lean_onto(n: vec3<f32>, v: vec3<f32>) -> vec3<f32> {
    if n.z < -0.9999 {
        return vec3<f32>(-v.x, v.y, -v.z);
    }
    let a = vec3<f32>(-n.y, n.x, 0.0);
    return v * n.z + cross(a, v) + a * (dot(a, v) / (1.0 + n.z));
}

// grass.wesl `grass_canopy_normal`.
fn canopy_normal(offset: vec3<f32>, ground: vec3<f32>, max_h: f32, max_r: f32) -> vec3<f32> {
    let height = max(dot(offset, ground), 0.0);
    let horiz = offset - ground * dot(offset, ground);
    let tip = clamp(height / max(max_h, 1.0), 0.0, 1.0);
    let rad = clamp(length(horiz) / max(max_r, 1.0), 0.0, 1.0);
    let n = horiz * (0.55 + 0.65 * max(tip, rad * 0.7)) + ground * (max(0.85 - 0.30 * tip, 0.40) * max(max_r, 6.0));
    let l = length(n);
    return select(ground, n / l, l > 1e-6);
}

// grass.wesl `deform`: how far a vertex is from where it grew, in the world.
fn moved(world: vec3<f32>, sway: f32, height: f32, burn: f32) -> vec3<f32> {
    let along = job.wind.xyz;
    let across = vec3<f32>(-along.z, 0.0, along.x);
    let phase = 6.2831853 * (dot(world, along) / 900.0 + dot(world, across) / 2300.0);
    let t = job.eye.w * job.motion.x;
    let swing = 0.5 + 0.35 * sin(t - phase) + 0.15 * sin(2.31 * t - 1.7 * phase);
    let push = along * (job.wind.w * sway * swing);
    let far = clamp((distance(job.eye.xyz, world + push) - job.motion.y) / max(job.motion.z, 1.0), 0.0, 1.0);
    return push - vec3<f32>(0.0, max(far, saturate(burn * 2.0 - 1.0)) * (height + 24.0), 0.0);
}

fn put(at: u32, v: vec3<f32>) {
    whole[at] = v.x;
    whole[at + 1u] = v.y;
    whole[at + 2u] = v.z;
}

@compute @workgroup_size(64)
fn grass(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= job.plants * job.vertices {
        return;
    }
    let plant = plants[job.first_plant + id.x / job.vertices];
    let v = model[id.x % job.vertices];
    let across = plant.b.w;
    let tall = plant.c.z;
    let spot = plant.a.xyz;
    let ground = plant.b.xyz;
    let canopy = job.shape.y > 0.5;

    let scaled = vec3<f32>(v.a.xy * across, v.a.z * tall);
    var turned = vec3<f32>(plant.c.x * scaled.x - plant.c.y * scaled.y, plant.c.y * scaled.x + plant.c.x * scaled.y, scaled.z);
    if plant.c.w > 0.5 {
        turned = lean_onto(ground, turned);
    }
    let sway = v.a.w;
    let height = max(turned.z, 0.0);
    let foot = to_world(spot);
    let burn = burn_at(foot);

    var normal = ground;
    var colour = v.c.rgb * plant.a.w * mix(1.0, 0.05, saturate(burn * 2.0));
    if canopy {
        normal = canopy_normal(turned, ground, max(job.motion.w * tall, 6.0), max(job.shape.x * across, 4.0));
        normal += normalize(from_world(job.wind.xyz) + vec3<f32>(0.0, 0.0, 1e-9)) * (saturate(sway * job.wind.w / 60.0) * 0.25);
        let h1 = fract(sin(dot(foot.xz, vec2<f32>(12.9898, 78.233))) * 43758.5453);
        let h2 = fract(sin(dot(foot.xz, vec2<f32>(39.3468, 11.135))) * 24634.6345);
        colour *= mix(vec3<f32>(1.06, 1.01, 0.90), vec3<f32>(0.93, 1.02, 0.96), h2) * mix(0.86, 1.14, h1);
        // The fragment stage's darker root.
        let tip = saturate(max(sway, height / max(job.motion.w, 6.0)));
        colour *= mix(0.68, 1.0, smoothstep(0.0, 0.28, tip));
    }

    // A record of no plant (both scales 0) leaves a point, which no ray meets.
    let to = job.out_at + id.x * 12u;
    put(to, spot + turned + select(from_world(moved(to_world(spot + turned), sway, height, burn)), vec3<f32>(0.0), across == 0.0 && tall == 0.0));
    put(to + 3u, normal / max(length(normal), 1e-20));
    whole[to + 6u] = v.b.x;
    whole[to + 7u] = v.b.y;
    put(to + 8u, colour);
    whole[to + 11u] = 1.0;
}
