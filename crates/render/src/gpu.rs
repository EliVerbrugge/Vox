use std::collections::HashMap;

use bytemuck::{Pod, Zeroable};
use vs_core::glam::{Mat4, Vec3, Vec4Swizzles};
use wgpu::util::DeviceExt;

use crate::scene::{GroundMask, Instance, MAX_LIGHTS, MaskPatch, MeshData, MeshId, MeshOp, RenderQueue, Vertex};

const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW_SIZE: u32 = 2048;

/// What the renderer may spend per frame: lower settings for weak GPUs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quality {
    /// Shadow map edge in texels; 0 turns sun shadows off (and skips their pass).
    pub shadow_size: u32,
    /// Point lights shaded per pixel (the nearest ones to the camera's focus), at most
    /// [`MAX_LIGHTS`].
    pub max_lights: usize,
    /// Simple shading (no surface patterns, waves or colour variation): for rendering without
    /// a GPU, where every pixel's instructions count.
    pub simple: bool,
    /// Fine textures: grain, cracks, blades and leaves on every block up close (not with
    /// `simple`).
    pub fine_textures: bool,
}

impl Default for Quality {
    fn default() -> Self {
        Self { shadow_size: SHADOW_SIZE, max_lights: MAX_LIGHTS, simple: false, fine_textures: true }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    view_proj: [[f32; 4]; 4],
    light_view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    sun_dir: [f32; 4],
    sun_color: [f32; 4],
    sky_ambient: [f32; 4],
    ground_ambient: [f32; 4],
    fog: [f32; 4],
    /// x = 1 / shadow map size; y = 1 with fine textures; z = blocks a pixel covers, per block
    /// of distance.
    shadow_params: [f32; 4],
    /// x = number of point lights in use.
    light_info: [f32; 4],
    /// Point lights: xyz = position, w = radius; rgb = colour.
    light_pos: [[f32; 4]; MAX_LIGHTS],
    light_color: [[f32; 4]; MAX_LIGHTS],
    /// x, z = centre, y = radius (0: none), w = top of the cutaway.
    cutaway: [f32; 4],
    /// The ground mask: x, y = world x, z of its corner; z, w = 1 / its world width, depth
    /// (0: no mask).
    ground_mask: [f32; 4],
}

/// The ground mask on the GPU (see `GroundMask`): its texture's bind group and placement.
struct GpuMask {
    bind: wgpu::BindGroup,
    texture: wgpu::Texture,
    size: (u32, u32),
    /// As `Globals::ground_mask`.
    place: [f32; 4],
}

struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    /// Its triangles by the way they face (indices sorted so): see [`crate::scene::FaceGroup`].
    groups: Vec<crate::scene::FaceGroup>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FrameStats {
    pub draw_calls: u32,
    pub instances: u32,
    pub triangles: u64,
    pub meshes: u32,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    view_format: wgpu::TextureFormat,
    depth: wgpu::TextureView,
    pipeline: wgpu::RenderPipeline,
    /// The same with simple shading ([`Quality::simple`]).
    simple_pipeline: wgpu::RenderPipeline,
    /// Used while part of the world is cut away (see `Cutaway`).
    xray_pipeline: wgpu::RenderPipeline,
    ghost_pipeline: wgpu::RenderPipeline,
    shadow_pipeline: wgpu::RenderPipeline,
    shadow_view: wgpu::TextureView,
    shadow_bind: wgpu::BindGroup,
    shadow_layout: wgpu::BindGroupLayout,
    shadow_sampler: wgpu::Sampler,
    mask_layout: wgpu::BindGroupLayout,
    mask_sampler: wgpu::Sampler,
    mask: GpuMask,
    quality: Quality,
    /// Which graphics API and adapter this renders with (e.g. "WebGPU · …", "WebGL2 · …").
    backend_name: String,
    /// Frames submitted to the GPU, and how many it has finished (counted as it reports them).
    submitted: u64,
    gpu_done: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// A clock (ms) from the platform, to time how long the GPU takes per frame.
    clock: Option<fn() -> f64>,
    /// Submit-to-done times of finished frames (ms), until read.
    gpu_times: std::sync::Arc<std::sync::Mutex<Vec<f32>>>,
    /// Edge of the shadow map texture as made (kept while shadows are off).
    shadow_map_size: u32,
    globals: wgpu::Buffer,
    globals_bind: wgpu::BindGroup,
    instances: wgpu::Buffer,
    instance_capacity: usize,
    meshes: HashMap<MeshId, GpuMesh>,
    scratch: Vec<(MeshId, Instance)>,
    pub stats: FrameStats,
}

/// An instance tint's channel, sRGB to linear (as the shader did: a 2.2 power).
fn tint_to_linear(c: f32) -> f32 {
    c.max(0.0).powf(2.2)
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

impl Renderer {
    /// Create a renderer for `target` (on the web: a canvas element). In a browser it uses
    /// WebGPU where that works and WebGL2 where it doesn't (or always, with `webgl_only`).
    pub async fn new(target: impl Into<wgpu::SurfaceTarget<'static>>, width: u32, height: u32, webgl_only: bool) -> Result<Self, String> {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = if webgl_only { wgpu::Backends::GL } else { wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::PRIMARY | wgpu::Backends::GL };
        // (Asks the browser for a WebGPU adapter first: some offer WebGPU but have none to give,
        // e.g. Linux without Vulkan. Then it's WebGL2.)
        let instance = wgpu::util::new_instance_with_webgpu_detection(desc).await;
        let surface = instance.create_surface(target).map_err(|e| format!("create_surface: {e}"))?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|e| format!("No graphics adapter (neither WebGPU nor WebGL2 works in this browser): {e}"))?;
        let info = adapter.get_info();
        log::info!("GPU adapter: {info:?}");
        let gl = info.backend == wgpu::Backend::Gl;
        let backend_name = format!("{}{}", if gl { "WebGL2" } else if cfg!(target_arch = "wasm32") { "WebGPU" } else { info.backend.to_str() }, if info.name.is_empty() { String::new() } else { format!(" · {}", info.name) });

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("device"),
                required_limits: if gl { wgpu::Limits::downlevel_webgl2_defaults() } else { wgpu::Limits::downlevel_defaults() }.using_resolution(adapter.limits()),
                ..Default::default()
            })
            .await
            .map_err(|e| format!("request_device: {e}"))?;

        let mut config = surface
            .get_default_config(&adapter, width.max(1), height.max(1))
            .ok_or("surface not supported by adapter")?;
        // Render through an sRGB view so lighting math stays linear, whatever the canvas format.
        let view_format = config.format.add_srgb_suffix();
        if view_format != config.format {
            config.view_formats.push(view_format);
        }
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("mesh shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        // Group 0: per-frame globals (both passes).
        let globals = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let globals_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals bind"),
            layout: &globals_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() }],
        });

        // Group 1: the shadow map (main pass only; it's the render target of the shadow pass).
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let shadow_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });
        let (shadow_view, shadow_bind) = create_shadow_map(&device, &shadow_layout, &shadow_sampler, SHADOW_SIZE);

        // Group 2: the ground mask (main pass; a lit 1x1 texel until one is set).
        let mask_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ground mask sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mask_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ground mask layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let mask = create_mask(&device, &mask_layout, &mask_sampler, 1, 1);
        queue.write_texture(mask.texture.as_image_copy(), &[255], wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(1), rows_per_image: None }, wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 });

        let vertex_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm8x4, 2 => Unorm8x4];
        let instance_attrs = wgpu::vertex_attr_array![
            3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4
        ];
        let buffers = [
            Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &vertex_attrs,
            }),
            Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<Instance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &instance_attrs,
            }),
        ];

        let main_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh layout"),
            bind_group_layouts: &[Some(&globals_layout), Some(&shadow_layout), Some(&mask_layout)],
            immediate_size: 0,
        });
        // (The x-ray variant draws the backs of faces too, dark: where the world is cut away,
        // solid ground then shows as dark rock, not as sky.)
        let main_pipeline = |label: &str, cull: Option<wgpu::Face>, vs: &str, fs: &str| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&main_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some(vs),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            primitive: wgpu::PrimitiveState { cull_mode: cull, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: view_format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let pipeline = main_pipeline("mesh pipeline", Some(wgpu::Face::Back), "vs_main", "fs_main");
        let simple_pipeline = main_pipeline("simple mesh pipeline", Some(wgpu::Face::Back), "vs_simple", "fs_simple");
        let xray_pipeline = main_pipeline("x-ray pipeline", None, "vs_main", "fs_xray");

        // See-through draws: blended over the solid world, without writing depth (so they never
        // hide each other or what's behind them).
        let ghost_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ghost pipeline"),
            layout: Some(&main_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_ghost"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: view_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let shadow_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow pipeline layout"),
            bind_group_layouts: &[Some(&globals_layout)],
            immediate_size: 0,
        });
        let shadow_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow pipeline"),
            layout: Some(&shadow_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_shadow"),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            primitive: wgpu::PrimitiveState { cull_mode: Some(wgpu::Face::Back), ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: SHADOW_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: Default::default(),
                bias: wgpu::DepthBiasState { constant: 2, slope_scale: 2.0, clamp: 0.0 },
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });

        let instance_capacity = 1024;
        let instances = create_instance_buffer(&device, instance_capacity);
        let depth = create_depth(&device, &config);

        Ok(Self {
            surface,
            device,
            queue,
            config,
            view_format,
            depth,
            pipeline,
            simple_pipeline,
            xray_pipeline,
            ghost_pipeline,
            shadow_pipeline,
            shadow_view,
            shadow_bind,
            shadow_layout,
            shadow_sampler,
            mask_layout,
            mask_sampler,
            mask,
            quality: Quality::default(),
            backend_name,
            submitted: 0,
            gpu_done: Default::default(),
            clock: None,
            gpu_times: Default::default(),
            shadow_map_size: SHADOW_SIZE,
            globals,
            globals_bind,
            instances,
            instance_capacity,
            meshes: HashMap::new(),
            scratch: Vec::new(),
            stats: FrameStats::default(),
        })
    }

    /// Drop every uploaded mesh (e.g. when the game restarts with a fresh `RenderQueue`).
    pub fn clear_meshes(&mut self) {
        self.meshes.clear();
    }

    /// Change what each frame may spend (shadow resolution, point lights).
    pub fn set_quality(&mut self, quality: Quality) {
        self.quality = Quality { max_lights: quality.max_lights.min(MAX_LIGHTS), ..quality };
        if quality.shadow_size > 0 && quality.shadow_size != self.shadow_map_size {
            (self.shadow_view, self.shadow_bind) = create_shadow_map(&self.device, &self.shadow_layout, &self.shadow_sampler, quality.shadow_size);
            self.shadow_map_size = quality.shadow_size;
        }
    }

    /// Which graphics API and adapter this renders with.
    pub fn backend(&self) -> &str {
        &self.backend_name
    }

    /// Give the renderer a clock (ms) so it can time the GPU (see [`Renderer::take_gpu_times`]).
    pub fn set_clock(&mut self, clock: fn() -> f64) {
        self.clock = Some(clock);
    }

    /// How long each frame finished since the last call took on the GPU, from submit to done
    /// (ms; empty without a clock).
    pub fn take_gpu_times(&mut self) -> Vec<f32> {
        self.gpu_times.lock().map(|mut t| std::mem::take(&mut *t)).unwrap_or_default()
    }

    /// Frames submitted to the GPU so far, and how many of them it has finished (the gap is
    /// how far behind the GPU is).
    pub fn gpu_frames(&self) -> (u64, u64) {
        (self.submitted, self.gpu_done.load(std::sync::atomic::Ordering::Relaxed))
    }

    pub fn quality(&self) -> Quality {
        self.quality
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 || (width == self.config.width && height == self.config.height) {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.depth = create_depth(&self.device, &self.config);
    }

    /// Orthographic sun camera covering a circle of `radius` around `focus`, snapped to whole
    /// shadow-map texels so shadows don't shimmer when the camera moves.
    fn light_view_proj(dir: Vec3, focus: Vec3, radius: f32, map_size: u32) -> Mat4 {
        use vs_core::glam::camera::rh;
        let up = if dir.abs().dot(Vec3::Y) > 0.99 { Vec3::Z } else { Vec3::Y };
        let depth = radius * 2.0 + 200.0;
        let view = rh::view::look_to_mat4(focus - dir * (depth * 0.5), dir, up);
        let proj = rh::proj::directx::orthographic(-radius, radius, -radius, radius, 0.1, depth);
        let vp = proj * view;
        let texel = 2.0 / map_size as f32; // in NDC units
        let o = (vp * focus.extend(1.0)).xy();
        let snapped = (o / texel).round() * texel;
        Mat4::from_translation((snapped - o).extend(0.0)) * vp
    }

    /// Take a new ground mask (`None`: lit everywhere again).
    fn set_mask(&mut self, mask: Option<GroundMask>) {
        let Some(m) = mask.filter(|m| m.width > 0 && m.height > 0 && m.data.len() >= (m.width * m.height) as usize) else {
            self.mask.place = [0.0; 4];
            return;
        };
        // (Within what the GPU can take: larger masks are left out rather than failing.)
        let max = self.device.limits().max_texture_dimension_2d;
        if m.width > max || m.height > max {
            log::warn!("ground mask {}x{} is over the GPU's {max}: not drawn", m.width, m.height);
            self.mask.place = [0.0; 4];
            return;
        }
        if self.mask.size != (m.width, m.height) {
            self.mask = create_mask(&self.device, &self.mask_layout, &self.mask_sampler, m.width, m.height);
        }
        self.queue.write_texture(
            self.mask.texture.as_image_copy(),
            &m.data[..(m.width * m.height) as usize],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(m.width), rows_per_image: None },
            wgpu::Extent3d { width: m.width, height: m.height, depth_or_array_layers: 1 },
        );
        self.mask.place = [m.origin[0], m.origin[1], 1.0 / (m.width as f32 * m.texel), 1.0 / (m.height as f32 * m.texel)];
    }

    /// Change part of the ground mask (nothing if it doesn't lie within it).
    fn patch_mask(&mut self, p: &MaskPatch) {
        let (w, h) = self.mask.size;
        if self.mask.place[2] <= 0.0 || p.x + p.width > w || p.y + p.height > h || p.data.len() < (p.width * p.height) as usize {
            return;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.mask.texture, mip_level: 0, origin: wgpu::Origin3d { x: p.x, y: p.y, z: 0 }, aspect: wgpu::TextureAspect::All },
            &p.data[..(p.width * p.height) as usize],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(p.width), rows_per_image: None },
            wgpu::Extent3d { width: p.width, height: p.height, depth_or_array_layers: 1 },
        );
    }

    /// Apply queued mesh changes, draw everything requested this frame, and clear the requests.
    pub fn render(&mut self, rq: &mut RenderQueue) {
        if let Some(mask) = rq.ground_mask.take() {
            self.set_mask(mask);
        }
        for p in rq.mask_patches.drain(..) {
            self.patch_mask(&p);
        }
        for op in rq.mesh_ops.drain(..) {
            match op {
                MeshOp::Upload(id, data) => self.upload(id, &data),
                MeshOp::Remove(id) => {
                    self.meshes.remove(&id);
                }
            }
        }

        // Group draws by mesh so each mesh is one instanced draw call.
        self.scratch.clear();
        self.scratch.extend(rq.draws.drain(..).filter(|(id, _)| self.meshes.contains_key(id)));
        self.scratch.sort_unstable_by_key(|(id, _)| *id);
        // See-through draws go after the solid ones in the same instance buffer.
        let solid = self.scratch.len();
        let mut ghosts: Vec<(MeshId, Instance)> = rq.ghosts.drain(..).filter(|(id, _)| self.meshes.contains_key(id)).collect();
        ghosts.sort_unstable_by_key(|(id, _)| *id);
        self.scratch.extend(ghosts);
        if self.scratch.len() > self.instance_capacity {
            self.instance_capacity = self.scratch.len().next_power_of_two();
            self.instances = create_instance_buffer(&self.device, self.instance_capacity);
        }
        // (Tints arrive as sRGB: made linear here, once per instance, rather than in every vertex.)
        let instance_data: Vec<Instance> = self
            .scratch
            .iter()
            .map(|(_, i)| {
                let t = i.tint;
                Instance { tint: [tint_to_linear(t[0]), tint_to_linear(t[1]), tint_to_linear(t[2]), t[3]], ..*i }
            })
            .collect();
        if !instance_data.is_empty() {
            self.queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&instance_data));
        }


        let aspect = self.config.width as f32 / self.config.height as f32;
        let cam = rq.camera;
        let l = rq.lighting;
        let sky = rq.sky_color.map(srgb_to_linear);
        let sun = l.sun_dir.normalize_or(Vec3::NEG_Y);
        let radius = rq.shadow_radius.max(16.0);
        let light_vp = Self::light_view_proj(sun, rq.shadow_focus, radius, self.shadow_map_size);
        let shadows = l.shadows && self.quality.shadow_size > 0;
        rq.no_shadows = !shadows;
        let rgb = |c: [f32; 3]| [c[0], c[1], c[2], 0.0];
        // The point lights nearest the camera's focus (the rest are too far off to matter).
        let mut lights = std::mem::take(&mut rq.lights);
        lights.sort_by(|a, b| a.position.distance_squared(rq.shadow_focus).total_cmp(&b.position.distance_squared(rq.shadow_focus)));
        lights.truncate(self.quality.max_lights);
        let mut light_pos = [[0.0; 4]; MAX_LIGHTS];
        let mut light_color = [[0.0; 4]; MAX_LIGHTS];
        for (i, l) in lights.iter().enumerate() {
            light_pos[i] = [l.position.x, l.position.y, l.position.z, l.radius];
            light_color[i] = rgb(l.color);
        }
        let globals = Globals {
            view_proj: cam.view_proj(aspect).to_cols_array_2d(),
            light_view_proj: light_vp.to_cols_array_2d(),
            camera_pos: [cam.position.x, cam.position.y, cam.position.z, rq.time],
            sun_dir: [sun.x, sun.y, sun.z, if shadows { 1.0 } else { 0.0 }],
            sun_color: rgb(l.sun_color),
            sky_ambient: rgb(l.sky_ambient),
            ground_ambient: rgb(l.ground_ambient),
            fog: [sky[0], sky[1], sky[2], 1.0 / (cam.far * 0.6)],
            shadow_params: [
                1.0 / self.shadow_map_size as f32,
                if self.quality.fine_textures { 1.0 } else { 0.0 },
                2.0 * (cam.fov_y_radians * 0.5).tan() / self.config.height.max(1) as f32,
                0.0,
            ],
            light_info: [lights.len() as f32, 0.0, 0.0, 0.0],
            light_pos,
            light_color,
            cutaway: rq.cutaway.map_or([0.0; 4], |c| [c.x, c.radius, c.z, c.top]),
            ground_mask: self.mask.place,
        };
        self.queue.write_buffer(&self.globals, 0, bytemuck::bytes_of(&globals));

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
            _ => return,
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.view_format),
            ..Default::default()
        });

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        let mut stats = FrameStats { meshes: self.meshes.len() as u32, ..Default::default() };

        if shadows {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shadow pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&self.shadow_pipeline);
            pass.set_bind_group(0, &self.globals_bind, &[]);
            pass.set_vertex_buffer(1, self.instances.slice(..));
            self.draw_batches(&mut pass, 0..solid, None, None);
        }

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("main pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: sky[0] as f64, g: sky[1] as f64, b: sky[2] as f64, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(if rq.cutaway.is_some() {
                &self.xray_pipeline
            } else if self.quality.simple {
                &self.simple_pipeline
            } else {
                &self.pipeline
            });
            pass.set_bind_group(0, &self.globals_bind, &[]);
            pass.set_bind_group(1, &self.shadow_bind, &[]);
            pass.set_bind_group(2, &self.mask.bind, &[]);
            pass.set_vertex_buffer(1, self.instances.slice(..));
            // (Faces turned away from the camera aren't drawn; while the world is cut away the
            // backs of faces show, so then everything is.)
            let eye = rq.cutaway.is_none().then_some(cam.position);
            self.draw_batches(&mut pass, 0..solid, Some(&mut stats), eye);
            if solid < self.scratch.len() {
                pass.set_pipeline(&self.ghost_pipeline);
                self.draw_batches(&mut pass, solid..self.scratch.len(), Some(&mut stats), eye);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.submitted += 1;
        let done = self.gpu_done.clone();
        let (clock, times) = (self.clock, self.gpu_times.clone());
        let sent = clock.map(|c| c());
        self.queue.on_submitted_work_done(move || {
            done.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if let (Some(c), Some(sent), Ok(mut t)) = (clock, sent, times.lock())
                && t.len() < 256
            {
                t.push((c() - sent) as f32);
            }
        });
        self.queue.present(frame);
        self.stats = stats;
    }

    /// One instanced draw per mesh, over the sorted draw list.
    /// With `eye` (the camera, in the world), triangle groups facing away from it from every
    /// instance are skipped.
    fn draw_batches(&self, pass: &mut wgpu::RenderPass<'_>, range: std::ops::Range<usize>, mut stats: Option<&mut FrameStats>, eye: Option<Vec3>) {
        let mut start = range.start;
        let mut eyes: Vec<Vec3> = Vec::new();
        while start < range.end {
            let id = self.scratch[start].0;
            let mut end = start + 1;
            while end < range.end && self.scratch[end].0 == id {
                end += 1;
            }
            let mesh = &self.meshes[&id];
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            // The camera in each instance's own space.
            eyes.clear();
            if let Some(e) = eye {
                eyes.extend(self.scratch[start..end].iter().map(|(_, i)| Mat4::from_cols_array_2d(&i.model).inverse().transform_point3(e)));
            }
            // Visible groups, runs of neighbours drawn together.
            let mut run: Option<(u32, u32)> = None;
            let mut drawn = 0u32;
            let mut flush = |run: &mut Option<(u32, u32)>, pass: &mut wgpu::RenderPass<'_>| {
                if let Some((a, b)) = run.take() {
                    pass.draw_indexed(a..b, 0, start as u32..end as u32);
                    drawn += b - a;
                    if let Some(s) = stats.as_deref_mut() {
                        s.draw_calls += 1;
                    }
                }
            };
            for g in &mesh.groups {
                let seen = eyes.is_empty() || eyes.iter().any(|&e| g.visible_from(e));
                if seen {
                    run = Some(match run {
                        Some((a, b)) if b == g.start => (a, g.start + g.count),
                        Some(r) => {
                            flush(&mut Some(r), pass);
                            (g.start, g.start + g.count)
                        }
                        None => (g.start, g.start + g.count),
                    });
                }
            }
            flush(&mut run, pass);
            if let Some(s) = stats.as_deref_mut() {
                s.instances += (end - start) as u32;
                s.triangles += (drawn as u64 / 3) * (end - start) as u64;
            }
            start = end;
        }
    }

    fn upload(&mut self, id: MeshId, data: &MeshData) {
        if data.is_empty() {
            self.meshes.remove(&id);
            return;
        }
        let vertices = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh vertices"),
            contents: bytemuck::cast_slice(&data.vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let (sorted, groups) = crate::scene::face_groups(data);
        let indices = self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("mesh indices"),
            contents: bytemuck::cast_slice(&sorted),
            usage: wgpu::BufferUsages::INDEX,
        });
        self.meshes.insert(id, GpuMesh { vertices, indices, groups });
    }
}

fn create_instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("instances"),
        size: (capacity * size_of::<Instance>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_depth(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("depth"),
            size: wgpu::Extent3d { width: config.width, height: config.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

fn create_shadow_map(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, size: u32) -> (wgpu::TextureView, wgpu::BindGroup) {
    let view = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow map"),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: SHADOW_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&Default::default());
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("shadow bind"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    });
    (view, bind)
}

/// A ground mask texture of this size (contents to be written) and its bind group.
fn create_mask(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, width: u32, height: u32) -> GpuMask {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("ground mask"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("ground mask bind"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    });
    GpuMask { bind, texture, size: (width, height), place: [0.0; 4] }
}
