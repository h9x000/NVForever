//! Scenes made in code, on the real bind groups (`nvf_pathtrace::SceneLayouts`).

use nvf_pathtrace::SceneLayouts;
use nvf_pathtrace::aim::{Emitter, Emitters, Listed};
use nvf_pathtrace::layout::{self, Cloud, Geometry, Info, Instance, Lamp, Material, bytes};

pub type V3 = [f32; 3];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn scale(a: V3, s: f32) -> V3 {
    a.map(|x| x * s)
}
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub fn normalize(a: V3) -> V3 {
    scale(a, 1.0 / dot(a, a).sqrt())
}

/// Triangles with normals.
#[derive(Clone, Default)]
pub struct Shape {
    vertices: Vec<[f32; 6]>,
    indices: Vec<u32>,
}

impl Shape {
    /// The parallelogram at `at` along `u` and `v`, facing `u` x `v`.
    pub fn quad(mut self, at: V3, u: V3, v: V3) -> Shape {
        let n = normalize(cross(u, v));
        let first = self.vertices.len() as u32;
        for p in [at, add(at, u), add(add(at, u), v), add(at, v)] {
            self.vertices.push([p[0], p[1], p[2], n[0], n[1], n[2]]);
        }
        self.indices.extend([0, 1, 2, 0, 2, 3].map(|i| first + i));
        self
    }

    pub fn cuboid(self, least: V3, most: V3) -> Shape {
        let [x, y, z] = sub(most, least);
        let (x, y, z) = ([x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, z]);
        self.quad(least, z, y).quad(add(least, x), y, z).quad(least, x, z).quad(add(least, y), z, x).quad(least, y, x).quad(add(least, z), x, y)
    }

    pub fn sphere(self, center: V3, radius: f32) -> Shape {
        self.ball(center, radius, 96)
    }

    /// A sphere of `rings` rows of flat triangles, shaded as a round one.
    pub fn ball(mut self, center: V3, radius: f32, rings: u32) -> Shape {
        let first = self.vertices.len() as u32;
        for i in 0..=rings {
            for j in 0..=2 * rings {
                let (theta, phi) = (std::f32::consts::PI * i as f32 / rings as f32, std::f32::consts::PI * j as f32 / rings as f32);
                let n = [theta.sin() * phi.cos(), theta.cos(), theta.sin() * phi.sin()];
                let p = add(center, scale(n, radius));
                self.vertices.push([p[0], p[1], p[2], n[0], n[1], n[2]]);
            }
        }
        for i in 0..rings {
            for j in 0..2 * rings {
                let a = first + i * (2 * rings + 1) + j;
                let b = a + 2 * rings + 1;
                self.indices.extend([a, a + 1, b, b, a + 1, b + 1]);
            }
        }
        self
    }
}

pub struct Object {
    pub shape: Shape,
    pub material: Material,
    pub mask: u8,
    /// Its way a frame.
    pub speed: V3,
}

pub fn object(shape: Shape, material: Material) -> Object {
    Object { shape, material, mask: layout::MASK_WORLD, speed: [0.0; 3] }
}

pub fn paint(base: V3, roughness: f32) -> Material {
    Material { base: [base[0], base[1], base[2], 1.0], roughness, reflectance: 0.5, ..Material::default() }
}

pub fn metal(base: V3, roughness: f32) -> Material {
    Material { metallic: 1.0, ..paint(base, roughness) }
}

pub fn lamp(position: V3, light: V3, range: f32, radius: f32) -> Lamp {
    Lamp { position, range, light, radius, direction: [0.0, -1.0, 0.0], cos_outer: -2.0, cos_inner: 0.0, flags: 0, id: 0 }
}

pub struct Plan {
    pub objects: Vec<Object>,
    pub lamps: Vec<Lamp>,
    pub info: Info,
    /// The sky cube's one colour a face (0 to 1), +x -x +y -y +z -z.
    pub sky: [V3; 6],
}

/// A scene on the device.
pub struct Scene {
    pub scene: wgpu::BindGroup,
    pub arrays: wgpu::BindGroup,
    pub moves: wgpu::Buffer,
    tlas: wgpu::Tlas,
    blases: Vec<wgpu::Blas>,
    objects: Vec<(u8, V3)>,
    /// The triangles of each object that glows, 0 of one that does not; whether they are listed.
    glowing: Vec<u32>,
    pub list: bool,
    emitters: Emitters,
    pub listed: Listed,
}

impl Scene {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, layouts: &SceneLayouts, plan: &Plan) -> Scene {
        use wgpu::util::DeviceExt;
        let storage = |label: &str, words: &[u32], extra| {
            let contents = if words.is_empty() { vec![0; 64] } else { bytes(words) };
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents: &contents, usage: wgpu::BufferUsages::STORAGE | extra })
        };
        let (mut vertices, mut indices) = (Vec::new(), Vec::new());
        let (mut instances, mut geometries, mut materials) = (Vec::new(), Vec::new(), Vec::new());
        let mut places = Vec::new();
        for (i, o) in plan.objects.iter().enumerate() {
            let (first_vertex, first_index) = (vertices.len() as u32 / 6, indices.len() as u32);
            vertices.extend(o.shape.vertices.iter().flatten().map(|f| f.to_bits()));
            indices.extend(&o.shape.indices);
            places.push((first_vertex, first_index));
            geometries.extend(
                Geometry { vertex_slab: 0, index_slab: 0, first_vertex, first_index, stride: 6, normal_at: 3, uv0_at: layout::NONE, uv1_at: layout::NONE, tangent_at: layout::NONE, color_at: layout::NONE, deformed_slab: layout::NONE, deformed_first: 0 }.words(),
            );
            instances.extend(Instance { geometry: i as u32, material: i as u32, flags: o.material.flags, shine: 0 }.words());
            materials.extend(o.material.words());
        }
        let input = wgpu::BufferUsages::BLAS_INPUT;
        let (vertices, indices) = (storage("check_vertices", &vertices, input), storage("check_indices", &indices, input));
        let flags = wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE;
        let sizes: Vec<_> = plan
            .objects
            .iter()
            .map(|o| wgpu::BlasTriangleGeometrySizeDescriptor {
                vertex_format: wgpu::VertexFormat::Float32x3,
                vertex_count: o.shape.vertices.len() as u32,
                index_format: Some(wgpu::IndexFormat::Uint32),
                index_count: Some(o.shape.indices.len() as u32),
                flags: wgpu::AccelerationStructureGeometryFlags::OPAQUE,
            })
            .collect();
        let blases: Vec<_> = sizes
            .iter()
            .map(|size| device.create_blas(&wgpu::CreateBlasDescriptor { label: None, flags, update_mode: wgpu::AccelerationStructureUpdateMode::Build }, wgpu::BlasGeometrySizeDescriptors::Triangles { descriptors: vec![size.clone()] }))
            .collect();
        let tlas = device.create_tlas(&wgpu::CreateTlasDescriptor { label: None, max_instances: plan.objects.len() as u32, flags, update_mode: wgpu::AccelerationStructureUpdateMode::Build });
        let builds: Vec<_> = blases
            .iter()
            .zip(&sizes)
            .zip(&places)
            .map(|((blas, size), (first_vertex, first_index))| wgpu::BlasBuildEntry {
                blas,
                geometry: wgpu::BlasGeometries::TriangleGeometries(vec![wgpu::BlasTriangleGeometry { size, vertex_buffer: &vertices, first_vertex: *first_vertex, vertex_stride: 24, index_buffer: Some(&indices), first_index: Some(*first_index), transform_buffer: None, transform_buffer_offset: None }]),
            })
            .collect();
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.build_acceleration_structures(&builds, []);
        queue.submit([encoder.finish()]);

        let info = Info { lamp_count: plan.lamps.len() as u32, ..plan.info };
        let texture = |layers, texels: &[[f32; 4]]| {
            let texels: Vec<u8> = texels.iter().flatten().map(|f| (f * 255.0 + 0.5) as u8).collect();
            device.create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: layers }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[] },
                wgpu::util::TextureDataOrder::LayerMajor,
                &texels,
            )
        };
        let sky = texture(6, &plan.sky.map(|c| [c[0], c[1], c[2], 1.0])).create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::Cube), ..Default::default() });
        let white = texture(1, &[[1.0; 4]]).create_view(&Default::default());
        let sampler = device.create_sampler(&Default::default());
        let lamps: Vec<u32> = plan.lamps.iter().flat_map(Lamp::words).collect();
        let none = wgpu::BufferUsages::empty();
        let tables = [storage("info", &info.words(), none), storage("instances", &instances, none), storage("geometries", &geometries, none), storage("materials", &materials, none), storage("lamps", &lamps, none), storage("extra", &[], none)];
        let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: tlas.as_binding() }];
        entries.extend(tables.iter().enumerate().map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32 + 1, resource: b.as_entire_binding() }));
        entries.push(wgpu::BindGroupEntry { binding: 7, resource: wgpu::BindingResource::TextureView(&sky) });
        entries.push(wgpu::BindGroupEntry { binding: 8, resource: wgpu::BindingResource::Sampler(&sampler) });
        let cloud = device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("cloud"), contents: &bytes(&Cloud::default().words()), usage: wgpu::BufferUsages::UNIFORM });
        entries.push(wgpu::BindGroupEntry { binding: 9, resource: cloud.as_entire_binding() });
        entries.push(wgpu::BindGroupEntry { binding: 10, resource: wgpu::BindingResource::TextureView(&white) });
        entries.push(wgpu::BindGroupEntry { binding: 11, resource: wgpu::BindingResource::Sampler(&sampler) });
        let scene = device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("check_scene"), layout: &layouts.scene, entries: &entries });
        let arrays = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("check_arrays"),
            layout: &layouts.arrays,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::BufferArray(&[vertices.as_entire_buffer_binding()]) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::BufferArray(&[indices.as_entire_buffer_binding()]) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureViewArray(&[&white]) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::SamplerArray(&[&sampler; layout_samplers()]) },
            ],
        });
        let moves: Vec<u32> = plan.objects.iter().flat_map(|o| [o.speed[0], o.speed[1], o.speed[2], f32::from(o.mask)].map(f32::to_bits)).collect();
        let moves = storage("check_moves", &moves, none);
        let glows = |m: &Material| m.flags & layout::FLAG_HAS_LAMP == 0 && m.emissive.iter().any(|e| *e > 0.0);
        let glowing = plan.objects.iter().map(|o| if glows(&o.material) { o.shape.indices.len() as u32 / 3 } else { 0 }).collect();
        let mut emitters = Emitters::new(device);
        let listed = emitters.flush(device, queue, [0.0; 3]).clone();
        Scene { scene, arrays, moves, tlas, blases, glowing, list: true, emitters, listed, objects: plan.objects.iter().map(|o| (o.mask, o.speed)).collect() }
    }

    /// The instances where they are at frame `time`, built.
    pub fn place(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, time: f32) {
        for (i, (mask, speed)) in self.objects.iter().enumerate() {
            let [x, y, z] = scale(*speed, time);
            let to_scene = [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, y, 0.0, 0.0, 1.0, z];
            self.tlas[i] = Some(wgpu::TlasInstance::new(&self.blases[i], to_scene, i as u32, *mask));
            let triangles = self.glowing[i];
            self.emitters.set(i as u32, (self.list && triangles > 0).then_some(Emitter { triangles, to_scene }));
        }
        self.listed = self.emitters.flush(device, queue, [0.0; 3]).clone();
        encoder.build_acceleration_structures([], [&self.tlas]);
    }
}

const fn layout_samplers() -> usize {
    nvf_pathtrace::SAMPLERS as usize
}
