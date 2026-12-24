// Fills the lamp grid (aim.wgsl): one invocation a cell, every lamp's sphere against the cell's box.
// After contract.wgsl, common.wgsl and aim.wgsl.

@group(0) @binding(1) var<storage, read_write> pt_grid_out: PtGrid;

@compute @workgroup_size(64)
fn pt_lamp_grid(@builtin(global_invocation_id) id: vec3<u32>) {
    let near = id.x < PT_GRID_CELLS;
    let size = select(PT_GRID_FAR, PT_GRID_NEAR, near);
    let corner = pt_grid_from(pt_frame.eye, size);
    if id.x == 0u {
        pt_grid_out.near_from = corner;
    } else if id.x == PT_GRID_CELLS {
        pt_grid_out.far_from = corner;
    }
    let i = id.x % PT_GRID_CELLS;
    let least = corner + size * vec3<f32>(vec3(i % PT_GRID.x, (i / PT_GRID.x) % PT_GRID.y, i / (PT_GRID.x * PT_GRID.y)));
    // A little wider than the cell: a place on its edge may round into it.
    let half_edge = 0.5 * size + 0.05;
    let middle = least + 0.5 * size;
    let lamps = min(pt_info.lamp_count, 32u * PT_GRID_WORDS);
    for (var word = 0u; word < PT_GRID_WORDS; word++) {
        var bits = 0u;
        for (var k = 32u * word; k < min(32u * word + 32u, lamps); k++) {
            let off = max(abs(pt_lamps[k].position - middle) - half_edge, vec3(0.0));
            bits |= u32(dot(off, off) < pt_lamps[k].range * pt_lamps[k].range) << (k % 32u);
        }
        pt_grid_out.masks[PT_GRID_WORDS * id.x + word] = bits;
    }
}
