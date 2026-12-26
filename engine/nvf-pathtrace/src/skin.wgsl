// Vertices the structures need moved (docs/design/path-tracing.md) [design]. Its own text, not after
// contract.wgsl.
//
//   skin    a skinned mesh by its joints, into scene space, as Bevy's `skin_model` weighs them, 6 words
//           each: position, normal;
//   cards   a tree's leaf cards, or the upright cards of distant trees, in the mesh's own space, as
//           whole vertices of 12 words (grass.wgsl's). The picture turns each card to the eye
//           (tree.wesl); a ray has no such eye, so each card stands in a plane of its own, taken from
//           where it hangs, and stays in it.

struct Job {
    first_vertex: u32,       // in vertices of the slab
    count: u32,
    stride: u32,             // words, as every offset here
    normal_at: u32,          // NONE: up
    joint_at: u32,           // skin: Uint16x4
    weight_at: u32,          // skin: Float32x4
    first_joint: u32,        // skin: in joints
    corner_at: u32,          // cards: the corner's offset in the card's plane (UV_1)
    out_at: u32,             // words into `deformed`
    uv_at: u32,              // cards: NONE: 0
    color_at: u32,           // cards: NONE: white
    stands: u32,             // cards: bit 0: they do not lean; bit 1: most are left out
}

const NONE: u32 = 0xffffffffu;
// The share of a shrub's cards that rays meet [design]: its crown has two thousand of them, nearly all air, and
// each a ray tries costs it. These few stop more of the light instead (materials/translate.rs `TWIGS_PASS`).
const TWIGS_KEPT: f32 = 0.125;

@group(0) @binding(0) var<uniform> job: Job;
@group(0) @binding(1) var<storage, read> vertices: array<u32>;
// Three rows a joint: scene space from the mesh's bind pose.
@group(0) @binding(2) var<storage, read> joints: array<vec4<f32>>;
@group(0) @binding(3) var<storage, read_write> deformed: array<u32>;

fn word_of(vertex: u32, at: u32) -> f32 {
    return bitcast<f32>(vertices[(job.first_vertex + vertex) * job.stride + at]);
}

fn words3_of(vertex: u32, at: u32) -> vec3<f32> {
    return vec3<f32>(word_of(vertex, at), word_of(vertex, at + 1u), word_of(vertex, at + 2u));
}

fn normal_of(vertex: u32) -> vec3<f32> {
    if job.normal_at == NONE {
        return vec3<f32>(0.0, 0.0, 1.0);
    }
    return words3_of(vertex, job.normal_at);
}

fn put(vertex: u32, position: vec3<f32>, normal: vec3<f32>) {
    let to = job.out_at + vertex * 6u;
    let n = normal / max(length(normal), 1e-20);
    deformed[to] = bitcast<u32>(position.x);
    deformed[to + 1u] = bitcast<u32>(position.y);
    deformed[to + 2u] = bitcast<u32>(position.z);
    deformed[to + 3u] = bitcast<u32>(n.x);
    deformed[to + 4u] = bitcast<u32>(n.y);
    deformed[to + 5u] = bitcast<u32>(n.z);
}

@compute @workgroup_size(64)
fn skin(@builtin(global_invocation_id) id: vec3<u32>) {
    let vertex = id.x;
    if vertex >= job.count {
        return;
    }
    let at = (job.first_vertex + vertex) * job.stride;
    let low = vertices[at + job.joint_at];
    let high = vertices[at + job.joint_at + 1u];
    var which = array<u32, 4>(low & 0xffffu, low >> 16u, high & 0xffffu, high >> 16u);
    var x = vec4<f32>(0.0);
    var y = vec4<f32>(0.0);
    var z = vec4<f32>(0.0);
    for (var i = 0u; i < 4u; i++) {
        let w = word_of(vertex, job.weight_at + i);
        let j = (job.first_joint + which[i]) * 3u;
        x += w * joints[j];
        y += w * joints[j + 1u];
        z += w * joints[j + 2u];
    }
    let p = vec4<f32>(words3_of(vertex, 0u), 1.0);
    let n = normal_of(vertex);
    put(vertex, vec3<f32>(dot(x, p), dot(y, p), dot(z, p)), vec3<f32>(dot(x.xyz, n), dot(y.xyz, n), dot(z.xyz, n)));
}

@compute @workgroup_size(64)
fn cards(@builtin(global_invocation_id) id: vec3<u32>) {
    let vertex = id.x;
    if vertex >= job.count {
        return;
    }
    // Every corner of a card stands at the same point, so all of them take the same plane.
    let p = words3_of(vertex, 0u);
    let turn = fract(sin(dot(p, vec3<f32>(12.9898, 78.233, 37.719))) * 43758.547) * 6.2831853;
    let lean = select(1.0, 0.0, (job.stands & 1u) != 0u) * (fract(sin(dot(p, vec3<f32>(39.346, 11.135, 83.155))) * 24634.635) - 0.5) * 1.2;
    let right = vec3<f32>(cos(turn), sin(turn), 0.0);
    // The game's z is up.
    let up = vec3<f32>(-sin(turn) * sin(lean), cos(turn) * sin(lean), cos(lean));
    var corner = vec2<f32>(word_of(vertex, job.corner_at), word_of(vertex, job.corner_at + 1u));
    if (job.stands & 2u) != 0u && fract(sin(dot(p, vec3<f32>(63.726, 10.873, 45.164))) * 31415.927) >= TWIGS_KEPT {
        // All its corners in one point, which no ray meets.
        corner = vec2<f32>(0.0);
    }
    let n = normal_of(vertex);
    let at = p + right * corner.x + up * corner.y;
    var uv = vec2<f32>(0.0);
    if job.uv_at != NONE {
        uv = vec2<f32>(word_of(vertex, job.uv_at), word_of(vertex, job.uv_at + 1u));
    }
    var colour = vec3<f32>(1.0);
    if job.color_at != NONE {
        colour = words3_of(vertex, job.color_at);
    }
    let whole = array<f32, 12>(at.x, at.y, at.z, n.x, n.y, n.z, uv.x, uv.y, colour.x, colour.y, colour.z, 1.0);
    for (var i = 0u; i < 12u; i++) {
        deformed[job.out_at + vertex * 12u + i] = bitcast<u32>(whole[i]);
    }
}
