use std::sync::Arc;

use bytemuck::{NoUninit, cast_slice};
use eframe::egui::{TextureId, epaint::mutex::RwLock};
use eframe::egui_wgpu::{self, RenderState};
use eframe::wgpu::{self, util::DeviceExt};

use slicer_view::geometry::Geometry;
use slicer_view::scene::Colors;

use crate::layers::{Bead, Toolpaths};

pub const PALETTE: usize = 128;

const ITEM: &str = r#"
struct Item {
    view_projection: mat4x4<f32>,
    model: mat4x4<f32>,
    palette: array<vec4<f32>, 128>,
    eye: vec4<f32>,
    bed: vec4<f32>,
    shadow: vec4<f32>,
    scan: vec4<f32>,
    scanning: vec4<f32>,
}
@group(0) @binding(0) var<uniform> item: Item;

fn lit(own: vec3<f32>, world: vec3<f32>) -> vec4<f32> {
    let albedo = max(own, vec3(0.055));
    let to_eye = normalize(item.eye.xyz - world);
    var normal = normalize(cross(dpdx(world), dpdy(world)));
    if (dot(normal, to_eye) < 0.0) { normal = -normal; }
    let key = normalize(vec3(-0.45, -0.65, 0.95));
    let facing = max(dot(normal, to_eye), 0.0);
    let sky = 0.5 + 0.5 * normal.z;
    let light = 0.40 + 0.13 * sky + 0.27 * facing + 0.26 * max(dot(normal, key), 0.0);
    let gloss = 0.08 * pow(max(dot(normal, normalize(key + to_eye)), 0.0), 24.0);
    let darkness = 1.0 - smoothstep(0.02, 0.22, max(own.r, max(own.g, own.b)));
    let rim = (0.09 + 0.20 * darkness) * pow(1.0 - facing, 3.0) + 0.035 * darkness * max(dot(normal, key), 0.0);
    return vec4(albedo * light + vec3(gloss + rim), 1.0);
}
"#;

const CANVAS: &str = r#"
@group(0) @binding(1) var<storage, read> vertices: array<f32>;
@group(0) @binding(2) var<storage, read> corners: array<u32>;
@group(0) @binding(3) var<storage, read> paint: array<u32>;
@group(0) @binding(4) var<storage, read> marks: array<u32>;

struct Varying {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) @interpolate(perspective, sample) share: vec3<f32>,
    @location(2) @interpolate(flat) face: u32,
}

@vertex fn canvas_vertex(@builtin(vertex_index) index: u32) -> Varying {
    let at = corners[index] * 3u;
    let world = item.model * vec4(vertices[at], vertices[at + 1u], vertices[at + 2u], 1.0);
    let side = index % 3u;
    return Varying(item.view_projection * world, world.xyz, vec3(f32(side == 0u), f32(side == 1u), f32(side == 2u)), index / 3u);
}

@fragment fn canvas_fragment(v: Varying) -> @location(0) vec4<f32> {
    var part = 0u;
    if (v.share.x > 0.5) { part = 3u; } else if (v.share.y > 0.5) { part = 2u; } else if (v.share.z > 0.5) { part = 1u; }
    let color = (paint[v.face] >> (part * 8u)) & 127u;
    let mark = marks[u32(item.bed.z) + v.face];
    var own = item.palette[color].rgb;
    let fresh = item.palette[(mark >> 8u) & 127u].rgb;
    if ((mark & 4u) != 0u) { own = fresh; } else if ((mark & 3u) != 0u) { own = mix(own, fresh, 0.55); }
    return lit(own, v.world);
}

@fragment fn canvas_id(v: Varying) -> @location(0) vec2<u32> {
    return vec2(u32(item.bed.w), v.face);
}
"#;

const PULLED: &str = r#"
@group(0) @binding(1) var<storage, read> regions: array<u32>;
@group(0) @binding(2) var<storage, read> paint: array<u32>;
@group(0) @binding(3) var<storage, read> corners: array<u32>;
@group(0) @binding(4) var<storage, read> places: array<f32>;

struct Piece { @builtin(position) clip: vec4<f32>, @location(0) world: vec3<f32>, @location(1) @interpolate(flat) index: u32 }

fn corner(at: u32) -> vec3<f32> {
    let place = corners[at] * 3u;
    return (item.model * vec4(places[place], places[place + 1u], places[place + 2u], 1.0)).xyz;
}

@vertex fn mesh_vertex(@builtin(vertex_index) at: u32) -> Piece {
    let world = corner(at);
    return Piece(item.view_projection * vec4(world, 1.0), world, at / 3u);
}

@vertex fn shadow_vertex(@builtin(vertex_index) at: u32) -> Piece {
    let place = corner(at);
    let world = vec3(place.xy + place.z * vec2(0.22, 0.16), 0.0);
    return Piece(item.view_projection * vec4(world, 1.0), world, at / 3u);
}

@fragment fn mesh_fragment(v: Piece) -> @location(0) vec4<f32> {
    return painted(v.world, paint[regions[v.index]]);
}

@fragment fn id_fragment(v: Piece) -> @location(0) vec2<u32> {
    return vec2(u32(item.bed.w), regions[v.index]);
}

@fragment fn shadow_fragment(v: Piece) -> @location(0) vec4<f32> {
    if (v.world.x < 0.0 || v.world.y < 0.0 || v.world.x > item.bed.x || v.world.y > item.bed.y) { discard; }
    return vec4(item.shadow.rgb, 1.0);
}
"#;

const PIECES: &str = r#"
@group(0) @binding(1) var<storage, read> regions: array<u32>;
@group(0) @binding(2) var<storage, read> paint: array<u32>;

struct Varying { @builtin(position) clip: vec4<f32>, @location(0) world: vec3<f32> }

@vertex fn mesh_vertex(@location(0) position: vec3<f32>) -> Varying {
    let world = item.model * vec4(position, 1.0);
    return Varying(item.view_projection * world, world.xyz);
}

@fragment fn mesh_fragment(v: Varying, @builtin(primitive_index) index: u32) -> @location(0) vec4<f32> {
    return painted(v.world, paint[regions[index]]);
}

@fragment fn id_fragment(v: Varying, @builtin(primitive_index) index: u32) -> @location(0) vec2<u32> {
    return vec2(u32(item.bed.w), regions[index]);
}

@vertex fn shadow_vertex(@location(0) position: vec3<f32>) -> Varying {
    var world = (item.model * vec4(position, 1.0)).xyz;
    world = vec3(world.xy + world.z * vec2(0.22, 0.16), 0.0);
    return Varying(item.view_projection * vec4(world, 1.0), world);
}
@fragment fn shadow_fragment(v: Varying) -> @location(0) vec4<f32> {
    if (v.world.x < 0.0 || v.world.y < 0.0 || v.world.x > item.bed.x || v.world.y > item.bed.y) { discard; }
    return vec4(item.shadow.rgb, 1.0);
}
"#;

const PAINTED: &str = r#"
fn painted(world: vec3<f32>, slot: u32) -> vec4<f32> {
    var color = lit(item.palette[slot & 127u].rgb, world).rgb;
    if (item.scanning.x > 0.0) {
        let above = world.z - item.scan.w;
        if (item.scanning.x > 1.5 && above > 0.0) { color = mix(color, item.shadow.rgb, 0.68); }
        color = mix(color, item.scan.rgb, 0.9 * (1.0 - smoothstep(item.scanning.y * 0.4, item.scanning.y, abs(above))));
    }
    return vec4(color, 1.0);
}
"#;

const SHADER: &str = r#"
struct Bead { @builtin(position) clip: vec4<f32>, @location(0) world: vec3<f32>, @location(1) @interpolate(flat) color: u32 }

@vertex fn bead_vertex(@builtin(vertex_index) index: u32, @location(0) ends: vec4<f32>, @location(1) size: vec3<f32>, @location(2) color: u32) -> Bead {
    var corners = array<vec2<u32>, 6>(vec2(0u, 0u), vec2(1u, 0u), vec2(1u, 1u), vec2(0u, 0u), vec2(1u, 1u), vec2(0u, 1u));
    var ring = array<vec2<f32>, 4>(vec2(0.5, -0.5), vec2(0.0, 0.0), vec2(-0.5, -0.5), vec2(0.0, -1.0));
    let corner = corners[index % 6u];
    let around = ring[(index / 6u + corner.y) % 4u];
    let along = ends.zw - ends.xy;
    let direction = along / max(length(along), 1e-6);
    let reach = direction * size.z * 0.4;
    let base = select(ends.xy - reach, ends.zw + reach, corner.x == 1u);
    let flat_place = base + vec2(-direction.y, direction.x) * around.x * size.z;
    let world = vec3(flat_place, size.x + around.y * size.y);
    return Bead(item.view_projection * vec4(world, 1.0), world, color);
}

@fragment fn bead_fragment(v: Bead) -> @location(0) vec4<f32> {
    var albedo = max(item.palette[v.color & 255u & 127u].rgb, vec3(0.055));
    if (item.palette[127].x > 0.5) {
        albedo = select(vec3(0.78), item.palette[126].rgb, (v.color & 256u) != 0u);
    }
    let to_eye = normalize(item.eye.xyz - v.world);
    var normal = normalize(cross(dpdx(v.world), dpdy(v.world)));
    if (dot(normal, to_eye) < 0.0) { normal = -normal; }
    let key = normalize(vec3(-0.45, -0.65, 0.95));
    let light = 0.44 + 0.14 * (0.5 + 0.5 * normal.z) + 0.22 * max(dot(normal, to_eye), 0.0) + 0.28 * max(dot(normal, key), 0.0);
    return vec4(albedo * light, 1.0);
}

struct Flat { @builtin(position) clip: vec4<f32>, @location(0) color: vec3<f32> }
@vertex fn flat_vertex(@location(0) position: vec3<f32>, @location(1) color: vec3<f32>) -> Flat {
    return Flat(item.view_projection * vec4(position, 1.0), color);
}
@fragment fn flat_fragment(v: Flat) -> @location(0) vec4<f32> { return vec4(v.color, 1.0); }
@fragment fn ghost_fragment(v: Flat) -> @location(0) vec4<f32> { return vec4(v.color, 0.5); }

struct Mark { background: vec4<f32>, line: vec4<f32>, halo: vec4<f32> }
@group(0) @binding(0) var<uniform> mark: Mark;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var ids: texture_2d<u32>;
@group(0) @binding(3) var<storage, read> flags: array<u32>;

@vertex fn screen_vertex(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    return vec4(f32(i32(index & 1u) * 4 - 1), f32(i32(index >> 1u) * 4 - 1), 0.0, 1.0);
}

fn flag(at: vec2<i32>) -> u32 {
    let inside = clamp(at, vec2(0), vec2<i32>(textureDimensions(ids)) - 1);
    let id = textureLoad(ids, inside, 0).rg;
    if (id.x == 0u) { return 0u; }
    return flags[flags[id.x - 1u] + id.y] & 3u;
}

@fragment fn screen_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(position.xy);
    let color = textureLoad(picture, at, 0).rgb;
    let own = flag(at);
    if (mark.background.w > 0.5) {
        let id = textureLoad(ids, at, 0).r;
        if (id == 0u || own > 0u) { return vec4(color, 1.0); }
        let grey = dot(color, vec3(0.3, 0.6, 0.1));
        return vec4(mix(mix(color, vec3(grey), 0.7), mark.background.rgb, 0.72), 1.0);
    }
    var near = array<f32, 3>(0.0, 0.0, 0.0);
    var other = 0.0;
    let reach = i32(ceil(mark.line.w)) + 1;
    for (var y = -reach; y <= reach; y++) {
        for (var x = -reach; x <= reach; x++) {
            let found = flag(at + vec2(x, y));
            let weight = clamp(mark.line.w + 1.0 - length(vec2(f32(x), f32(y))), 0.0, 1.0);
            near[min(found, 2u)] = max(near[min(found, 2u)], weight);
            if (found == 0u) { other = max(other, clamp(2.0 - length(vec2(f32(x), f32(y))), 0.0, 1.0)); }
        }
    }
    var result = color;
    if (own == 0u) {
        result = mix(result, mark.halo.rgb, near[2] * 0.45);
        result = mix(result, mark.line.rgb, near[1]);
    } else if (own == 1u) {
        result = mix(result, mark.halo.rgb, other * 0.85);
    }
    return vec4(result, 1.0);
}
"#;

#[derive(Clone, PartialEq)]
pub struct Item {
    pub piece: usize,
    pub mesh: usize,
    pub level: usize,
    pub model: glam::Mat4,
    pub colors: Colors,
    pub palette: Arc<Vec<[f32; 4]>>,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Scan {
    pub height: f32,
    pub band: f32,
    pub fades: bool,
    pub color: [f32; 3],
}

#[derive(Clone, PartialEq)]
pub struct View {
    pub scan: Option<Scan>,
    pub size: [u32; 2],
    pub view_projection: glam::Mat4,
    pub eye: [f32; 3],
    pub background: [f32; 3],
    pub shadow: [f32; 3],
    pub bed: [f32; 2],
    pub items: Vec<Item>,
    pub plate: Vec<[f32; 6]>,
    pub lines: Vec<[f32; 6]>,
    pub ghost: Vec<[f32; 6]>,
    pub paths: Option<Paths>,
}

#[derive(Clone)]
pub struct Paths {
    pub source: Arc<Toolpaths>,
    pub shown: [std::ops::Range<u32>; 2],
    pub palette: Arc<Vec<[f32; 4]>>,
}

impl PartialEq for Paths {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source, &other.source) && self.shown == other.shown && self.palette == other.palette
    }
}

struct GpuPaths {
    source: std::sync::Weak<Toolpaths>,
    buffers: [wgpu::Buffer; 2],
}

pub struct Marks {
    pub only: bool,
    pub background: [f32; 3],
    pub line: [f32; 3],
    pub halo: [f32; 3],
    pub width: f32,
    pub flags: Arc<Vec<u32>>,
}

struct Part {
    indices: wgpu::Buffer,
    regions: wgpu::Buffer,
    count: u32,
}

struct GpuMesh {
    source: Arc<Geometry>,
    positions: wgpu::Buffer,
    levels: Vec<Part>,
}

struct CanvasPart {
    vertices: wgpu::Buffer,
    corners: wgpu::Buffer,
    paint: wgpu::Buffer,
    count: u32,
}

#[derive(Clone, PartialEq)]
pub struct Canvas {
    pub size: [u32; 2],
    pub view_projection: glam::Mat4,
    pub eye: [f32; 3],
    pub background: [f32; 3],
    pub models: Vec<glam::Mat4>,
    pub starts: Vec<u32>,
    pub palette: Vec<[f32; 4]>,
}

struct Target {
    size: [u32; 2],
    picture: wgpu::TextureView,
    color: Option<wgpu::TextureView>,
    depth: wgpu::TextureView,
    id: TextureId,
}

struct Overlay {
    size: [u32; 2],
    ids: wgpu::TextureView,
    depth: wgpu::TextureView,
    marked: wgpu::TextureView,
    id: TextureId,
}

pub struct Renderer {
    state: RenderState,
    layout: wgpu::BindGroupLayout,
    piece_layout: wgpu::BindGroupLayout,
    pulls: bool,
    screen_layout: wgpu::BindGroupLayout,
    mesh: wgpu::RenderPipeline,
    shadow: wgpu::RenderPipeline,
    plate: wgpu::RenderPipeline,
    line: wgpu::RenderPipeline,
    ghost: wgpu::RenderPipeline,
    ids: wgpu::RenderPipeline,
    beads: wgpu::RenderPipeline,
    canvas_layout: wgpu::BindGroupLayout,
    canvas: wgpu::RenderPipeline,
    canvas_ids: wgpu::RenderPipeline,
    canvas_parts: Vec<CanvasPart>,
    canvas_marks: Option<wgpu::Buffer>,
    paths: Option<GpuPaths>,
    screen: wgpu::RenderPipeline,
    dummy: wgpu::Buffer,
    meshes: Vec<GpuMesh>,
    targets: Vec<Option<Target>>,
    overlay: Option<Overlay>,
    samples: u32,
    pub wait: bool,
}

const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const IDS: wgpu::TextureFormat = wgpu::TextureFormat::Rg32Uint;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

fn bytes<T: NoUninit>(values: &[T]) -> &[u8] {
    cast_slice(values)
}

fn entry(binding: u32, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty, count: None }
}

fn buffer_type(ty: wgpu::BufferBindingType) -> wgpu::BindingType {
    wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None }
}

impl Renderer {
    pub fn new(state: RenderState) -> Self {
        let device = &state.device;
        let samples = if state.adapter.get_info().device_type == wgpu::DeviceType::Cpu { 1 } else { 4 };
        let module = |source: &str| device.create_shader_module(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(source.into()) });
        let split = SHADER.find("struct Mark").unwrap_or(SHADER.len());
        let pulls = !device.features().contains(wgpu::Features::PRIMITIVE_INDEX);
        let scene = module(&[ITEM, &SHADER[..split]].concat());
        let pieces = module(&if pulls { [ITEM, PAINTED, PULLED].concat() } else { ["enable primitive_index;", ITEM, PAINTED, PIECES].concat() });
        let (screen, sketch) = (module(&SHADER[split..]), module(&[ITEM, CANVAS].concat()));
        let uniform = buffer_type(wgpu::BufferBindingType::Uniform);
        let storage = buffer_type(wgpu::BufferBindingType::Storage { read_only: true });
        let texture = |sample_type| wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
        let bindings = |entries: &[wgpu::BindGroupLayoutEntry]| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries });
        let layout = bindings(&[entry(0, uniform), entry(1, storage), entry(2, storage)]);
        let piece_layout = if pulls { bindings(&[entry(0, uniform), entry(1, storage), entry(2, storage), entry(3, storage), entry(4, storage)]) } else { layout.clone() };
        let canvas_layout = bindings(&[entry(0, uniform), entry(1, storage), entry(2, storage), entry(3, storage), entry(4, storage)]);
        let screen_layout = bindings(&[
            entry(0, uniform),
            entry(1, texture(wgpu::TextureSampleType::Float { filterable: false })),
            entry(2, texture(wgpu::TextureSampleType::Uint)),
            entry(3, storage),
        ]);
        let pipeline = |module: &wgpu::ShaderModule, layout: &wgpu::BindGroupLayout, names: [&str; 2], topology, stride, format, samples, depth: Option<bool>| {
            let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
            let buffer = wgpu::VertexBufferLayout {
                array_stride: stride,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes[..(stride / 12) as usize],
            };
            let buffers = [Some(buffer)];
            let layout =
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(layout)], immediate_size: 0 });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(names[0]),
                    compilation_options: Default::default(),
                    buffers: if stride == 0 { &[] } else { &buffers },
                },
                primitive: wgpu::PrimitiveState { topology, ..Default::default() },
                depth_stencil: depth.map(|solid| wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(solid),
                    depth_compare: Some(if solid { wgpu::CompareFunction::LessEqual } else { wgpu::CompareFunction::Always }),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(names[1]),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState::from(format))],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let (triangles, lines) = (wgpu::PrimitiveTopology::TriangleList, wgpu::PrimitiveTopology::LineList);
        let stride = if pulls { 0 } else { 12 };
        let mesh = pipeline(&pieces, &piece_layout, ["mesh_vertex", "mesh_fragment"], triangles, stride, COLOR, samples, Some(true));
        let shadow = pipeline(&pieces, &piece_layout, ["shadow_vertex", "shadow_fragment"], triangles, stride, COLOR, samples, Some(false));
        let plate = pipeline(&scene, &layout, ["flat_vertex", "flat_fragment"], triangles, 24, COLOR, samples, Some(false));
        let line = pipeline(&scene, &layout, ["flat_vertex", "flat_fragment"], lines, 24, COLOR, samples, Some(false));
        let ghost = {
            let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3];
            let buffer = wgpu::VertexBufferLayout { array_stride: 24, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attributes };
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&layout),
                vertex: wgpu::VertexState { module: &scene, entry_point: Some("flat_vertex"), compilation_options: Default::default(), buffers: &[Some(buffer)] },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(false),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &scene,
                    entry_point: Some("ghost_fragment"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format: COLOR, blend: Some(wgpu::BlendState::ALPHA_BLENDING), write_mask: wgpu::ColorWrites::COLOR })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let ids = pipeline(&pieces, &piece_layout, ["mesh_vertex", "id_fragment"], triangles, stride, IDS, 1, Some(true));
        let screen = pipeline(&screen, &screen_layout, ["screen_vertex", "screen_fragment"], triangles, 0, COLOR, 1, None);
        let canvas = pipeline(&sketch, &canvas_layout, ["canvas_vertex", "canvas_fragment"], triangles, 0, COLOR, samples, Some(true));
        let canvas_ids = pipeline(&sketch, &canvas_layout, ["canvas_vertex", "canvas_id"], triangles, 0, IDS, 1, Some(true));
        let beads = {
            let attributes = wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x3, 2 => Uint32];
            let buffer = wgpu::VertexBufferLayout { array_stride: size_of::<Bead>() as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &attributes };
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: Some(&layout),
                vertex: wgpu::VertexState { module: &scene, entry_point: Some("bead_vertex"), compilation_options: Default::default(), buffers: &[Some(buffer)] },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: samples, ..Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &scene,
                    entry_point: Some("bead_fragment"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState::from(COLOR))],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let dummy =
            device.create_buffer(&wgpu::BufferDescriptor { label: None, size: 16, usage: wgpu::BufferUsages::STORAGE, mapped_at_creation: false });
        Renderer {
            layout,
            piece_layout,
            pulls,
            screen_layout,
            mesh,
            shadow,
            plate,
            line,
            ghost,
            ids,
            beads,
            canvas_layout,
            canvas,
            canvas_ids,
            canvas_parts: Vec::new(),
            canvas_marks: None,
            paths: None,
            screen,
            dummy,
            meshes: vec![],
            targets: vec![],
            overlay: None,
            samples,
            wait: false,
            state,
        }
    }

    pub fn describe(&self) -> String {
        let info = self.state.adapter.get_info();
        format!("{:?} {}{}", info.backend, info.name, if self.pulls { ", corners looked up" } else { "" })
    }

    pub fn software(&self) -> bool {
        self.samples == 1
    }

    fn buffer(&self, contents: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        let contents = if contents.is_empty() { &[0; 24] } else { contents };
        self.state.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents, usage })
    }

    fn texture(&self, size: [u32; 2], format: wgpu::TextureFormat, samples: u32) -> wgpu::TextureView {
        let sampled = if samples == 1 && format != DEPTH { wgpu::TextureUsages::TEXTURE_BINDING } else { wgpu::TextureUsages::empty() };
        let descriptor = wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | sampled,
            view_formats: &[],
        };
        self.state.device.create_texture(&descriptor).create_view(&Default::default())
    }

    fn register(&self, renderer: &RwLock<egui_wgpu::Renderer>, view: &wgpu::TextureView, old: Option<TextureId>) -> TextureId {
        let mut renderer = renderer.write();
        if let Some(old) = old {
            renderer.free_texture(&old);
        }
        renderer.register_native_texture(&self.state.device, view, wgpu::FilterMode::Linear)
    }

    pub fn forget(&mut self) {
        self.meshes = Vec::new();
        self.paths = None;
        self.clear_canvas();
        let mut renderer = self.state.renderer.write();
        let targets = std::mem::take(&mut self.targets).into_iter().flatten().map(|target| target.id);
        targets.chain(self.overlay.take().map(|overlay| overlay.id)).for_each(|id| renderer.free_texture(&id));
    }

    pub fn set_meshes(&mut self, meshes: &[Arc<Geometry>]) {
        if self.meshes.len() == meshes.len() && self.meshes.iter().zip(meshes).all(|(a, b)| Arc::ptr_eq(&a.source, b)) {
            return;
        }
        self.meshes.clear();
        self.meshes = meshes
            .iter()
            .map(|mesh| GpuMesh {
                source: mesh.clone(),
                positions: self.buffer(bytes(&mesh.positions), if self.pulls { wgpu::BufferUsages::STORAGE } else { wgpu::BufferUsages::VERTEX }),
                levels: mesh
                    .levels
                    .iter()
                    .map(|level| Part {
                        indices: self.buffer(bytes(&level.indices), if self.pulls { wgpu::BufferUsages::STORAGE } else { wgpu::BufferUsages::INDEX }),
                        regions: self.buffer(bytes(&level.regions), wgpu::BufferUsages::STORAGE),
                        count: level.indices.len() as u32,
                    })
                    .collect(),
            })
            .collect();
    }

    fn bind(&self, view: &View, item: Option<&Item>, level: usize) -> wgpu::BindGroup {
        let mut data: Vec<f32> = view.view_projection.to_cols_array().to_vec();
        data.extend(item.map_or(glam::Mat4::IDENTITY, |i| i.model).to_cols_array());
        match item {
            Some(item) => data.extend(item.palette.as_flattened()),
            None => data.resize(data.len() + PALETTE * 4, 0.0),
        }
        data.extend(view.eye);
        data.push(0.0);
        data.extend([view.bed[0], view.bed[1], 0.0, item.map_or(0.0, |i| i.piece as f32 + 1.0)]);
        data.extend(view.shadow);
        data.push(0.0);
        match view.scan {
            Some(scan) => data.extend([scan.color[0], scan.color[1], scan.color[2], scan.height, if scan.fades { 2.0 } else { 1.0 }, scan.band, 0.0, 0.0]),
            None => data.extend([0.0; 8]),
        }
        let uniform = self.buffer(bytes(&data), wgpu::BufferUsages::UNIFORM);
        let paint = item.map(|i| self.buffer(bytes(&i.colors.0), wgpu::BufferUsages::STORAGE));
        let regions = item.map_or(&self.dummy, |i| &self.meshes[i.mesh].levels[level].regions);
        let mut entries = vec![
            wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: regions.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 2, resource: paint.as_ref().unwrap_or(&self.dummy).as_entire_binding() },
        ];
        if let Some(item) = item.filter(|_| self.pulls) {
            let mesh = &self.meshes[item.mesh];
            entries.push(wgpu::BindGroupEntry { binding: 3, resource: mesh.levels[level].indices.as_entire_binding() });
            entries.push(wgpu::BindGroupEntry { binding: 4, resource: mesh.positions.as_entire_binding() });
        }
        let layout = if item.is_some() { &self.piece_layout } else { &self.layout };
        self.state.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries })
    }

    fn bind_palette(&self, view: &View, palette: &Arc<Vec<[f32; 4]>>) -> wgpu::BindGroup {
        let mut data: Vec<f32> = view.view_projection.to_cols_array().to_vec();
        data.extend(glam::Mat4::IDENTITY.to_cols_array());
        data.extend(palette.as_flattened());
        data.extend(view.eye);
        data.extend([0.0, view.bed[0], view.bed[1], 0.0, 0.0]);
        data.extend(view.shadow);
        data.extend([0.0; 9]);
        let uniform = self.buffer(bytes(&data), wgpu::BufferUsages::UNIFORM);
        self.state.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: self.dummy.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: self.dummy.as_entire_binding() },
            ],
        })
    }

    fn draw(&self, pass: &mut wgpu::RenderPass, bound: &wgpu::BindGroup, mesh: usize, level: usize) {
        let mesh = &self.meshes[mesh];
        let part = &mesh.levels[level];
        pass.set_bind_group(0, bound, &[]);
        if self.pulls {
            return pass.draw(0..part.count, 0..1);
        }
        pass.set_vertex_buffer(0, mesh.positions.slice(..));
        pass.set_index_buffer(part.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..part.count, 0, 0..1);
    }

    fn pass(&self, color: &wgpu::TextureView, resolve: Option<&wgpu::TextureView>, clear: wgpu::Color, depth: Option<&wgpu::TextureView>, work: impl FnOnce(&mut wgpu::RenderPass)) {
        let mut encoder = self.state.device.create_command_encoder(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: color,
                depth_slice: None,
                resolve_target: resolve,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: depth.map(|view| wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        work(&mut pass);
        drop(pass);
        self.state.queue.submit([encoder.finish()]);
        if self.wait {
            self.finish();
        }
    }

    fn prepare_overlay(&mut self, size: [u32; 2]) {
        if self.overlay.as_ref().is_none_or(|o| o.size != size) {
            let old = self.overlay.take().map(|o| o.id);
            let (ids, depth) = (self.texture(size, IDS, 1), self.texture(size, DEPTH, 1));
            let marked = self.texture(size, COLOR, 1);
            let id = self.register(&self.state.renderer, &marked, old);
            self.overlay = Some(Overlay { size, ids, depth, marked, id });
        }
    }

    pub fn set_canvas(&mut self, parts: &[(&[f32], &[u32], &[u32])], marks: &[u32]) {
        const WRITTEN: wgpu::BufferUsages = wgpu::BufferUsages::STORAGE.union(wgpu::BufferUsages::COPY_DST);
        let part = |(vertices, corners, paint): &(&[f32], &[u32], &[u32])| CanvasPart {
            vertices: self.buffer(bytes(vertices), wgpu::BufferUsages::STORAGE),
            corners: self.buffer(bytes(corners), wgpu::BufferUsages::STORAGE),
            paint: self.buffer(bytes(paint), WRITTEN),
            count: corners.len() as u32,
        };
        self.canvas_parts = parts.iter().map(part).collect();
        self.canvas_marks = Some(self.buffer(bytes(marks), WRITTEN));
    }

    pub fn clear_canvas(&mut self) {
        self.canvas_parts.clear();
        self.canvas_marks = None;
    }

    pub fn paint_canvas(&self, part: usize, paint: &[u32]) {
        if let Some(part) = self.canvas_parts.get(part) {
            self.state.queue.write_buffer(&part.paint, 0, bytes(paint));
        }
    }

    pub fn mark_canvas(&self, start: usize, marks: &[u32]) {
        if let Some(buffer) = self.canvas_marks.as_ref().filter(|_| !marks.is_empty()) {
            self.state.queue.write_buffer(buffer, start as u64 * 4, bytes(marks));
        }
    }

    fn bind_canvas(&self, view: &Canvas, at: usize) -> Option<wgpu::BindGroup> {
        let (part, marks) = (self.canvas_parts.get(at)?, self.canvas_marks.as_ref()?);
        let mut data: Vec<f32> = view.view_projection.to_cols_array().to_vec();
        data.extend(view.models[at].to_cols_array());
        data.extend(view.palette.as_flattened());
        data.extend(view.eye);
        data.extend([0.0, 0.0, 0.0, view.starts[at] as f32, at as f32 + 1.0]);
        data.extend([0.0; 12]);
        let uniform = self.buffer(bytes(&data), wgpu::BufferUsages::UNIFORM);
        let buffers = [&uniform, &part.vertices, &part.corners, &part.paint, marks];
        let entries: Vec<wgpu::BindGroupEntry> =
            buffers.iter().enumerate().map(|(at, buffer)| wgpu::BindGroupEntry { binding: at as u32, resource: buffer.as_entire_binding() }).collect();
        Some(self.state.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.canvas_layout, entries: &entries }))
    }

    fn draw_canvas(&self, pass: &mut wgpu::RenderPass, bound: &[wgpu::BindGroup]) {
        for (part, bound) in self.canvas_parts.iter().zip(bound) {
            pass.set_bind_group(0, bound, &[]);
            pass.draw(0..part.count, 0..1);
        }
    }

    pub fn render_canvas(&mut self, view: &Canvas) -> TextureId {
        self.prepare_target(0, view.size);
        let Some(target) = self.targets[0].as_ref() else { return TextureId::default() };
        let bound: Vec<_> = (0..view.models.len()).filter_map(|at| self.bind_canvas(view, at)).collect();
        let [r, g, b] = view.background.map(f64::from);
        let (color, resolve) = target.color.as_ref().map_or((&target.picture, None), |color| (color, Some(&target.picture)));
        self.pass(color, resolve, wgpu::Color { r, g, b, a: 1.0 }, Some(&target.depth), |pass| {
            pass.set_pipeline(&self.canvas);
            self.draw_canvas(pass, &bound);
        });
        target.id
    }

    pub fn render_canvas_ids(&mut self, view: &Canvas) {
        self.prepare_overlay(view.size);
        let Some(overlay) = self.overlay.as_ref() else { return };
        let bound: Vec<_> = (0..view.models.len()).filter_map(|at| self.bind_canvas(view, at)).collect();
        self.pass(&overlay.ids, None, wgpu::Color::TRANSPARENT, Some(&overlay.depth), |pass| {
            pass.set_pipeline(&self.canvas_ids);
            self.draw_canvas(pass, &bound);
        });
    }

    pub fn outline_canvas(&self, line: [f32; 3], halo: [f32; 3], width: f32) -> Option<TextureId> {
        let data = [[0.0; 4], [line[0], line[1], line[2], width], [halo[0], halo[1], halo[2], 0.0]];
        self.outline(0, &data, self.canvas_marks.as_ref()?)
    }

    fn prepare_target(&mut self, slot: usize, size: [u32; 2]) {
        if self.targets.len() <= slot {
            self.targets.resize_with(slot + 1, || None);
        }
        if self.targets[slot].as_ref().is_none_or(|t| t.size != size) {
            let old = self.targets[slot].take().map(|t| t.id);
            let picture = self.texture(size, COLOR, 1);
            let color = (self.samples > 1).then(|| self.texture(size, COLOR, self.samples));
            let depth = self.texture(size, DEPTH, self.samples);
            let id = self.register(&self.state.renderer, &picture, old);
            self.targets[slot] = Some(Target { size: size, picture, color, depth, id });
        }
    }

    pub fn render(&mut self, slot: usize, view: &View) -> TextureId {
        self.prepare_target(slot, view.size);
        if let Some(paths) = &view.paths
            && self.paths.as_ref().is_none_or(|known| !std::ptr::eq(known.source.as_ptr(), Arc::as_ptr(&paths.source)))
        {
            let buffers = [&paths.source.outside, &paths.source.inside].map(|beads| self.buffer(bytes(beads), wgpu::BufferUsages::VERTEX));
            self.paths = Some(GpuPaths { source: Arc::downgrade(&paths.source), buffers });
        } else if slot == 0 && view.paths.is_none() {
            self.paths = None;
        }
        let Some(target) = self.targets[slot].as_ref() else { return TextureId::default() };
        let beads = view.paths.as_ref().map(|paths| self.bind_palette(view, &paths.palette));
        let flat = self.bind(view, None, 0);
        let plate = self.buffer(bytes(&view.plate), wgpu::BufferUsages::VERTEX);
        let lines = self.buffer(bytes(&view.lines), wgpu::BufferUsages::VERTEX);
        let ghost = (!view.ghost.is_empty()).then(|| self.buffer(bytes(&view.ghost), wgpu::BufferUsages::VERTEX));
        let coarse = |item: &Item| {
            let level = self.meshes[item.mesh].source.level_for(if self.software() { 12_000 } else { 100_000 } / view.items.len().max(1)).max(item.level);
            if self.pulls { item.level } else { level }
        };
        let bound: Vec<_> = view.items.iter().map(|item| self.bind(view, Some(item), item.level)).collect();
        let [r, g, b] = view.background.map(f64::from);
        let (color, resolve) = target.color.as_ref().map_or((&target.picture, None), |color| (color, Some(&target.picture)));
        self.pass(color, resolve, wgpu::Color { r, g, b, a: 1.0 }, Some(&target.depth), |pass| {
            pass.set_bind_group(0, &flat, &[]);
            pass.set_pipeline(&self.plate);
            pass.set_vertex_buffer(0, plate.slice(..));
            pass.draw(0..view.plate.len() as u32, 0..1);
            if view.eye[2] > 0.0 {
                pass.set_pipeline(&self.shadow);
                for (item, bound) in view.items.iter().zip(&bound) {
                    self.draw(pass, bound, item.mesh, coarse(item));
                }
            }
            pass.set_bind_group(0, &flat, &[]);
            pass.set_pipeline(&self.line);
            pass.set_vertex_buffer(0, lines.slice(..));
            pass.draw(0..view.lines.len() as u32, 0..1);
            pass.set_pipeline(&self.mesh);
            for (item, bound) in view.items.iter().zip(&bound) {
                self.draw(pass, bound, item.mesh, item.level);
            }
            if let (Some(paths), Some(known), Some(bound)) = (&view.paths, &self.paths, &beads) {
                pass.set_pipeline(&self.beads);
                pass.set_bind_group(0, bound, &[]);
                for (buffer, shown) in known.buffers.iter().zip(&paths.shown).filter(|(_, shown)| !shown.is_empty()) {
                    pass.set_vertex_buffer(0, buffer.slice(..));
                    pass.draw(0..24, shown.clone());
                }
            }
            if let Some(ghost) = &ghost {
                pass.set_bind_group(0, &flat, &[]);
                pass.set_pipeline(&self.ghost);
                pass.set_vertex_buffer(0, ghost.slice(..));
                pass.draw(0..view.ghost.len() as u32, 0..1);
            }
        });
        target.id
    }

    pub fn finish(&self) {
        let _ = self.state.device.poll(wgpu::PollType::wait_indefinitely());
    }

    pub fn render_ids(&mut self, view: &View) {
        self.prepare_overlay(view.size);
        let Some(overlay) = self.overlay.as_ref() else { return };
        let level = |item: &Item| if self.software() { item.level.max(self.meshes[item.mesh].source.level_for(400_000 / view.items.len().max(1))) } else { item.level };
        let bound: Vec<_> = view.items.iter().map(|item| self.bind(view, Some(item), level(item))).collect();
        self.pass(&overlay.ids, None, wgpu::Color::TRANSPARENT, Some(&overlay.depth), |pass| {
            pass.set_pipeline(&self.ids);
            for (item, bound) in view.items.iter().zip(&bound) {
                self.draw(pass, bound, item.mesh, level(item));
            }
        });
    }

    pub fn mark(&self, slot: usize, marks: &Marks) -> Option<TextureId> {
        let with = |color: [f32; 3], last: f32| [color[0], color[1], color[2], last];
        let data = [with(marks.background, f32::from(marks.only)), with(marks.line, marks.width), with(marks.halo, 0.0)];
        self.outline(slot, &data, &self.buffer(bytes(&marks.flags), wgpu::BufferUsages::STORAGE))
    }

    fn outline(&self, slot: usize, data: &[[f32; 4]; 3], flags: &wgpu::Buffer) -> Option<TextureId> {
        let (target, overlay) = (self.targets.get(slot)?.as_ref()?, self.overlay.as_ref()?);
        let uniform = self.buffer(bytes(data), wgpu::BufferUsages::UNIFORM);
        let bound = self.state.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.screen_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&target.picture) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&overlay.ids) },
                wgpu::BindGroupEntry { binding: 3, resource: flags.as_entire_binding() },
            ],
        });
        self.pass(&overlay.marked, None, wgpu::Color::BLACK, None, |pass| {
            pass.set_pipeline(&self.screen);
            pass.set_bind_group(0, &bound, &[]);
            pass.draw(0..3, 0..1);
        });
        Some(overlay.id)
    }
}
