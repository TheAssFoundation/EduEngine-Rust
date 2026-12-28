//! Draws a level with wgpu, by the rules of EduEngine's renderer: its lighting, four shadow cascades, sky and tone mapping.
//! With FSR on, it draws a smaller picture and lets AMD's network make the full one.
use crate::level::{self, Level, Result, Sky, Texture};
use crate::shapes;
use edu_fsr::{Library, Upscaler, Version};
use glam::camera::lh::{proj::directx, view};
use glam::{Mat3, Mat4, Quat, Vec3, Vec4};
use std::sync::Arc;
use wgpu::util::DeviceExt;

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW_SIZE: u32 = 2048;
const SHADOW_DISTANCE: f32 = 150.0;
const MAX_LIGHTS: usize = 16;
const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const MOTION: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
const DISTANCE: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
const FLOATS_PER_OBJECT: usize = 44;

/// How large the drawn picture is compared with the finished one: AMD's steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fsr {
    Off,
    /// full size: only the smoother edges
    Native,
    Quality,
    Balanced,
    Performance,
}

impl Fsr {
    pub const ALL: [Self; 5] = [Self::Off, Self::Native, Self::Quality, Self::Balanced, Self::Performance];

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Native => "native",
            Self::Quality => "quality",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    pub fn from_name(name: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|f| f.name() == name)
            .ok_or_else(|| format!("FSR is one of {}", Self::ALL.map(Self::name).join(", ")).into())
    }

    fn render_size(self, width: u32, height: u32) -> (u32, u32) {
        let ratio = match self {
            Self::Off | Self::Native => 1.0,
            Self::Quality => 1.5,
            Self::Balanced => 1.7,
            Self::Performance => 2.0,
        };
        ((width as f32 / ratio).round().max(1.0) as u32, (height as f32 / ratio).round().max(1.0) as u32)
    }
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub name: String,
    /// AMD's library, or why there is none
    pub fsr: std::result::Result<Arc<Library>, String>,
    /// for frame generation, see edu_fsr::open_device
    pub spare: Option<u32>,
}

pub fn gpu(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'static>>) -> Result<(Gpu, wgpu::Adapter)> {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: surface,
        ..Default::default()
    }))?;
    let desc = wgpu::DeviceDescriptor { required_features: wgpu::Features::TEXTURE_COMPRESSION_BC, ..Default::default() };
    // Without AMD's library there is no need for a device with more than wgpu's own choice of features.
    let mut fsr = Library::find().map_err(|e| e.to_string());
    let opened = match &fsr {
        Ok(_) => match edu_fsr::open_device(&adapter, &desc) {
            Ok(opened) => Some(opened),
            Err(e) => {
                fsr = Err(e.to_string());
                None
            }
        },
        Err(_) => None,
    };
    let (device, queue, spare) = match opened {
        Some(o) => (o.device, o.queue, o.spare),
        None => {
            let (device, queue) = pollster::block_on(adapter.request_device(&desc))?;
            (device, queue, None)
        }
    };
    let info = adapter.get_info();
    Ok((Gpu { device, queue, name: format!("{} ({})", info.name, info.driver_info), fsr, spare }, adapter))
}

struct Draw {
    mesh: usize,
    texture: usize,
}

/// The textures a picture goes through, for one size.
struct Targets {
    size: (u32, u32),
    fsr: Fsr,
    render: (u32, u32),
    color: wgpu::Texture,
    motion: wgpu::Texture,
    distance: wgpu::Texture,
    depth: wgpu::TextureView,
    large: Option<(Upscaler, wgpu::Texture)>,
    finished: wgpu::BindGroup,
}

/// What of the last picture the next one needs.
struct Last {
    camera: Mat4,
    world: Vec<Mat4>,
    number: u32,
    about: About,
}

/// What frame generation wants to know about the picture
#[derive(Clone, Copy)]
struct About {
    eye: Eye,
    jitter: [f32; 2],
    milliseconds: f32,
    reset: bool,
    near: f32,
    far: f32,
    fov: f32,
}

pub struct Scene {
    has_sky: bool,
    targets: Option<Targets>,
    last: Option<Last>,
    /// why FSR was asked for and is not running
    pub fsr_problem: Option<String>,
    object_buffer: wgpu::Buffer,
    tone_layout: wgpu::BindGroupLayout,
    tone: wgpu::RenderPipeline,
    meshes: Vec<(wgpu::Buffer, u32)>,
    textures: Vec<wgpu::BindGroup>,
    draws: Vec<Draw>,
    frame: wgpu::Buffer,
    frame_group: wgpu::BindGroup,
    cascades: Vec<(wgpu::Buffer, wgpu::BindGroup, wgpu::TextureView)>,
    shadow_group: wgpu::BindGroup,
    objects: wgpu::RenderPipeline,
    shadows: wgpu::RenderPipeline,
    sky: wgpu::RenderPipeline,
}

/// Where we look from.
#[derive(Clone, Copy)]
pub struct Eye {
    pub position: Vec3,
    pub rotation: Quat,
}

impl Eye {
    pub fn of(level: &Level) -> Self {
        let (_, rotation, position) = level.world()[level.camera.node].to_scale_rotation_translation();
        Self { position, rotation: rotation.normalize() }
    }

    pub fn look_at(position: Vec3, target: Vec3) -> Self {
        let d = (target - position).normalize_or(Vec3::Z);
        Self { position, rotation: Quat::from_rotation_y(d.x.atan2(d.z)) * Quat::from_rotation_x((-d.y).clamp(-1.0, 1.0).asin()) }
    }
}

fn entry(binding: u32, visibility: wgpu::ShaderStages, ty: wgpu::BindingType) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None }
}

fn buffer_type(ty: wgpu::BufferBindingType) -> wgpu::BindingType {
    wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None }
}

fn texture_type(sample_type: wgpu::TextureSampleType, view_dimension: wgpu::TextureViewDimension) -> wgpu::BindingType {
    wgpu::BindingType::Texture { sample_type, view_dimension, multisampled: false }
}

fn upload(gpu: &Gpu, p: &level::Picture) -> wgpu::TextureView {
    let texture = gpu.device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: p.width, height: p.height, depth_or_array_layers: if p.cube { 6 } else { 1 } },
            mip_level_count: p.mips,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: p.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        },
        wgpu::util::TextureDataOrder::LayerMajor,
        &p.data,
    );
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(if p.cube { wgpu::TextureViewDimension::Cube } else { wgpu::TextureViewDimension::D2 }),
        ..Default::default()
    })
}

pub fn target(
    gpu: &Gpu,
    format: wgpu::TextureFormat,
    (width, height): (u32, u32),
    layers: u32,
    more: wgpu::TextureUsages,
) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width, height, depth_or_array_layers: layers },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | more,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

impl Scene {
    pub fn new(gpu: &Gpu, level: &Level, format: wgpu::TextureFormat) -> Result<Self> {
        let d = &gpu.device;
        let shader = d.create_shader_module(wgpu::include_wgsl!("engine.wgsl"));
        let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let layout =
            |entries: &[wgpu::BindGroupLayoutEntry]| d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries });
        let frame_layout = layout(&[
            entry(0, both, buffer_type(wgpu::BufferBindingType::Uniform)),
            entry(1, both, buffer_type(wgpu::BufferBindingType::Storage { read_only: true })),
            entry(2, fragment, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            entry(3, fragment, texture_type(float, wgpu::TextureViewDimension::Cube)),
        ]);
        let texture_layout = layout(&[entry(0, fragment, texture_type(float, wgpu::TextureViewDimension::D2))]);
        let cascade_layout = layout(&[entry(0, wgpu::ShaderStages::VERTEX, buffer_type(wgpu::BufferBindingType::Uniform))]);
        let shadow_layout = layout(&[
            entry(0, fragment, texture_type(wgpu::TextureSampleType::Depth, wgpu::TextureViewDimension::D2Array)),
            entry(1, fragment, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison)),
        ]);

        let buffer = |contents: &[f32], usage| {
            d.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: None, contents: bytemuck::cast_slice(contents), usage })
        };
        let objects = d.create_buffer(&wgpu::BufferDescriptor {
            label: Some("objects"),
            size: (level.objects.len().max(1) * FLOATS_PER_OBJECT * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let uniform = |size: u64| {
            d.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let frame = uniform(((48 + 64 + 12 + MAX_LIGHTS * 16 + 4 + 36) * 4) as u64);
        let sky_picture = match &level.camera.sky {
            Sky::File(path) => level::picture(path)?,
            Sky::Builtin => shapes::sky(),
            Sky::None => {
                level::Picture { format: wgpu::TextureFormat::Rgba8Unorm, width: 1, height: 1, mips: 1, cube: true, data: vec![0; 24] }
            }
        };
        if !sky_picture.cube {
            return Err("the sky is not a cube map".into());
        }
        let repeat = wgpu::AddressMode::Repeat;
        let linear = d.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: repeat,
            address_mode_v: repeat,
            address_mode_w: repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let compare = d.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let group = |layout: &wgpu::BindGroupLayout, resources: Vec<wgpu::BindingResource>| {
            let entries: Vec<_> =
                resources.into_iter().enumerate().map(|(i, resource)| wgpu::BindGroupEntry { binding: i as u32, resource }).collect();
            d.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout, entries: &entries })
        };
        let sky_view = upload(gpu, &sky_picture);
        let frame_group = group(
            &frame_layout,
            vec![
                frame.as_entire_binding(),
                objects.as_entire_binding(),
                wgpu::BindingResource::Sampler(&linear),
                wgpu::BindingResource::TextureView(&sky_view),
            ],
        );
        let pictures = std::thread::scope(|s| {
            let jobs: Vec<_> = level
                .textures
                .iter()
                .map(|t| {
                    s.spawn(move || match t {
                        Texture::File(path) => level::picture(path).map_err(|e| e.to_string()),
                        Texture::White => Ok(shapes::white()),
                        Texture::Checker => Ok(shapes::checker()),
                    })
                })
                .collect();
            jobs.into_iter()
                .map(|j| j.join().map_err(|_| "a texture could not be read".to_owned())?)
                .collect::<std::result::Result<Vec<_>, _>>()
        })?;
        let textures = pictures.iter().map(|p| group(&texture_layout, vec![wgpu::BindingResource::TextureView(&upload(gpu, p))])).collect();
        let maps = target(gpu, DEPTH, (SHADOW_SIZE, SHADOW_SIZE), 4, wgpu::TextureUsages::RENDER_ATTACHMENT);
        let cascades = (0..4)
            .map(|i| {
                let matrix = uniform(64);
                let bound = group(&cascade_layout, vec![matrix.as_entire_binding()]);
                let view = maps.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2),
                    base_array_layer: i,
                    array_layer_count: Some(1),
                    ..Default::default()
                });
                (matrix, bound, view)
            })
            .collect();
        let shadow_group = group(
            &shadow_layout,
            vec![
                wgpu::BindingResource::TextureView(&maps.create_view(&wgpu::TextureViewDescriptor {
                    dimension: Some(wgpu::TextureViewDimension::D2Array),
                    ..Default::default()
                })),
                wgpu::BindingResource::Sampler(&compare),
            ],
        );

        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2];
        let vertex =
            [Some(wgpu::VertexBufferLayout { array_stride: 32, step_mode: wgpu::VertexStepMode::Vertex, attributes: &attributes })];
        let plain = |format| Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL });
        let pipeline = |vs: &str, fs: Option<&str>, groups: &[Option<&wgpu::BindGroupLayout>], meshes: bool, bias, compare| {
            let targets = [COLOR, MOTION, DISTANCE].map(plain);
            let finished = [plain(format)];
            d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(vs),
                layout: Some(&d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: None,
                    bind_group_layouts: groups,
                    immediate_size: 0,
                })),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers: if meshes { &vertex } else { &[] },
                },
                primitive: wgpu::PrimitiveState {
                    front_face: wgpu::FrontFace::Cw,
                    cull_mode: meshes.then_some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: (vs != "tone_vs").then(|| wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(meshes),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias,
                }),
                multisample: Default::default(),
                fragment: fs.map(|fs| wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: if vs == "tone_vs" { &finished } else { &targets },
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let tone_layout = layout(&[entry(
            0,
            fragment,
            texture_type(wgpu::TextureSampleType::Float { filterable: false }, wgpu::TextureViewDimension::D2),
        )]);
        let less = wgpu::CompareFunction::Less;
        let none = wgpu::DepthBiasState::default();
        let bias = wgpu::DepthBiasState { constant: 30000, slope_scale: 1.0, clamp: 0.0 };
        Ok(Self {
            objects: pipeline(
                "object_vs",
                Some("object_fs"),
                &[Some(&frame_layout), Some(&texture_layout), Some(&shadow_layout)],
                true,
                none,
                less,
            ),
            shadows: pipeline("shadow_vs", None, &[Some(&frame_layout), Some(&cascade_layout)], true, bias, less),
            sky: pipeline("sky_vs", Some("sky_fs"), &[Some(&frame_layout)], false, none, wgpu::CompareFunction::LessEqual),
            meshes: level
                .meshes
                .iter()
                .map(|m| (buffer(m.vertices.as_flattened(), wgpu::BufferUsages::VERTEX), m.vertices.len() as u32))
                .collect(),
            draws: level.objects.iter().map(|o| Draw { mesh: o.mesh, texture: o.texture }).collect(),
            tone: pipeline("tone_vs", Some("tone_fs"), &[Some(&tone_layout)], false, none, less),
            tone_layout,
            has_sky: !matches!(level.camera.sky, Sky::None),
            object_buffer: objects,
            targets: None,
            last: None,
            fsr_problem: None,
            textures,
            frame,
            frame_group,
            cascades,
            shadow_group,
        })
    }

    /// Forgets the last picture, for when the camera or the objects jumped.
    pub fn forget(&mut self) {
        self.last = None;
    }

    fn prepare(&mut self, gpu: &Gpu, size: (u32, u32), fsr: Fsr) {
        if self.targets.as_ref().is_some_and(|t| t.size == size && t.fsr == fsr) {
            return;
        }
        self.last = None;
        self.fsr_problem = None;
        self.targets = None;
        let mut render = fsr.render_size(size.0, size.1);
        let mut large = None;
        if fsr != Fsr::Off {
            let made = match &gpu.fsr {
                // FSR 3 does without the network and runs on more GPUs. Which one runs is shown, never hidden.
                Ok(library) => Upscaler::new(library.clone(), &gpu.device, Version::Four, render, size).or_else(|four| {
                    Upscaler::new(library.clone(), &gpu.device, Version::Three, render, size).map_err(|three| format!("{four}; {three}"))
                }),
                Err(why) => Err(why.clone()),
            };
            match made {
                Ok(upscaler) => {
                    large = Some((
                        upscaler,
                        target(gpu, COLOR, size, 1, wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT),
                    ))
                }
                Err(why) => {
                    self.fsr_problem = Some(why);
                    render = size;
                }
            }
        }
        let own = wgpu::TextureUsages::RENDER_ATTACHMENT;
        if let Some((_, output)) = &large {
            edu_fsr::begin(&gpu.device, &gpu.queue, output);
        }
        let color = target(gpu, COLOR, render, 1, own);
        let finished = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.tone_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&large.as_ref().map_or(&color, |(_, t)| t).create_view(&Default::default())),
            }],
        });
        self.targets = Some(Targets {
            size,
            fsr,
            render,
            motion: target(gpu, MOTION, render, 1, own),
            distance: target(gpu, DISTANCE, render, 1, own),
            depth: target(gpu, DEPTH, render, 1, own).create_view(&Default::default()),
            color,
            large,
            finished,
        });
    }

    /// What is running: for example `FSR 4.1.2 from 1280x720`, or None without FSR.
    pub fn fsr(&self) -> Option<String> {
        let t = self.targets.as_ref()?;
        let (upscaler, _) = t.large.as_ref()?;
        Some(format!("{} from {}x{}", upscaler.version().name(), t.render.0, t.render.1))
    }

    /// The last picture as frame generation needs it
    pub fn drawn(&self) -> Option<edu_fsr::Drawn<'_>> {
        let (t, a) = (self.targets.as_ref()?, self.last.as_ref()?.about);
        Some(edu_fsr::Drawn {
            depth: &t.distance,
            motion: &t.motion,
            jitter: a.jitter,
            milliseconds: a.milliseconds,
            reset: a.reset,
            near: a.near,
            far: a.far,
            fov: a.fov,
            position: a.eye.position.to_array(),
            up: (a.eye.rotation * Vec3::Y).to_array(),
            right: (a.eye.rotation * Vec3::X).to_array(),
            forward: (a.eye.rotation * Vec3::Z).to_array(),
        })
    }

    /// The light's view of one slice of what the camera sees (CSMRendering.cpp).
    fn cascade(view: Mat4, (position, direction): (Vec3, Vec3), near: f32, far: f32, tan: (f32, f32)) -> Mat4 {
        let up = if direction.y.abs() > 1.0 - 1e-4 { Vec3::X } else { Vec3::Y };
        let light_view = view::look_to_mat4(position, direction, up);
        let to_light = light_view * view.inverse();
        let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for depth in [near, far] {
            for (x, y) in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
                let corner = to_light.transform_point3(Vec3::new(x * depth * tan.0, y * depth * tan.1, depth));
                (low, high) = (low.min(corner), high.max(corner));
            }
        }
        directx::orthographic(low.x, high.x, low.y, high.y, low.z - SHADOW_DISTANCE, high.z + SHADOW_DISTANCE) * light_view
    }

    /// Draws `level` as seen from `eye` into `picture`, a view of `size`. `milliseconds` have passed since the last one.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        gpu: &Gpu,
        level: &Level,
        eye: Eye,
        picture: &wgpu::TextureView,
        size: (u32, u32),
        fsr: Fsr,
        milliseconds: f32,
    ) -> Result<()> {
        self.prepare(gpu, size, fsr);
        let Some(targets) = &mut self.targets else { return Err("no textures to draw into".into()) };
        let camera = &level.camera;
        let (width, height) = (targets.render.0 as f32, targets.render.1 as f32);
        let aspect = size.0 as f32 / size.1 as f32;
        let tan = (camera.fov / 2.0).tan();
        let camera_view = view::look_to_mat4(eye.position, eye.rotation * Vec3::Z, eye.rotation * Vec3::Y);
        let projection = directx::perspective(camera.fov, aspect, camera.near, camera.far);
        let number = self.last.as_ref().map_or(0, |l| l.number.wrapping_add(1));
        let jitter = targets.large.as_mut().map_or([0.0; 2], |(upscaler, _)| upscaler.jitter(number));
        let shifted = Mat4::from_translation(Vec3::new(2.0 * jitter[0] / width, -2.0 * jitter[1] / height, 0.0)) * projection;
        let turn_only = Mat4::from_mat3(Mat3::from_mat4(camera_view));
        let now = projection * camera_view;
        let world = level.world();
        let reset = self.last.is_none();
        let about = About { eye, jitter, milliseconds, reset, near: camera.near, far: camera.far, fov: camera.fov };
        let last = self.last.take().filter(|l| l.world.len() == world.len()).unwrap_or_else(|| Last {
            camera: now,
            world: world.clone(),
            number,
            about,
        });

        let mut data: Vec<f32> = vec![];
        for o in &level.objects {
            data.extend(world[o.node].to_cols_array());
            data.extend(last.world[o.node].to_cols_array());
            data.extend(o.albedo.to_array());
            data.extend(o.fresnel.extend(o.roughness).to_array());
            data.extend([o.tex_scale.x, o.tex_scale.y, 0.0, 0.0]);
        }
        gpu.queue.write_buffer(&self.object_buffer, 0, bytemuck::cast_slice(&data));

        data.clear();
        for m in [shifted * camera_view, (shifted * turn_only).inverse(), camera_view] {
            data.extend(m.to_cols_array());
        }
        let place = |l: &level::Light| {
            let (_, rotation, position) = world[l.node].to_scale_rotation_translation();
            (position, (rotation * Vec3::Z).normalize_or(Vec3::NEG_Y))
        };
        let sun = level.lights.iter().find(|l| l.kind == 0).map(place);
        let to_picture = Mat4::from_translation(Vec3::new(0.5, 0.5, 0.0)) * Mat4::from_scale(Vec3::new(0.5, -0.5, 1.0));
        for (i, (buffer, ..)) in self.cascades.iter().enumerate() {
            let slice = SHADOW_DISTANCE * 0.25;
            let m = sun.map_or(Mat4::IDENTITY, |sun| {
                Self::cascade(camera_view, sun, slice * i as f32, slice * (i + 1) as f32, (tan * aspect, tan))
            });
            gpu.queue.write_buffer(buffer, 0, bytemuck::cast_slice(&m.to_cols_array()));
            data.extend((to_picture * m).to_cols_array());
        }
        data.extend((Vec4::new(0.25, 0.5, 0.75, 1.0) * SHADOW_DISTANCE).to_array());
        data.extend(eye.position.extend(1.0).to_array());
        data.extend(camera.background.to_array());
        let count = level.lights.len().min(MAX_LIGHTS);
        for l in &level.lights[..count] {
            let (position, direction) = place(l);
            data.extend(l.strength.extend(l.falloff.x).to_array());
            data.extend(direction.extend(l.falloff.y).to_array());
            data.extend(position.extend(l.spot_power).to_array());
            data.extend([f32::from_bits(l.kind), 0.0, 0.0, 0.0]);
        }
        data.resize(48 + 64 + 12 + MAX_LIGHTS * 16, 0.0);
        data.extend([f32::from_bits(count as u32), f32::from_bits(self.has_sky as u32), 0.0, 0.0]);
        data.extend(now.to_cols_array());
        data.extend(last.camera.to_cols_array());
        // AMD's advice: textures as sharp as the finished picture needs them, and one step more
        let sharper = if targets.large.is_some() { (width / size.0 as f32).log2() - 1.0 } else { 0.0 };
        data.extend([sharper, 0.0, 0.0, 0.0]);
        gpu.queue.write_buffer(&self.frame, 0, bytemuck::cast_slice(&data));

        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let clear_depth = |view| {
            Some(wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Store }),
                stencil_ops: None,
            })
        };
        fn clear(view: &wgpu::TextureView) -> Option<wgpu::RenderPassColorAttachment<'_>> {
            let ops = wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store };
            Some(wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops })
        }
        for (_, matrix, map) in &self.cascades {
            let mut pass =
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor { depth_stencil_attachment: clear_depth(map), ..Default::default() });
            if sun.is_none() {
                continue;
            }
            pass.set_pipeline(&self.shadows);
            pass.set_bind_group(0, &self.frame_group, &[]);
            pass.set_bind_group(1, matrix, &[]);
            Self::draw_objects(&self.draws, &self.meshes, None, &mut pass);
        }
        {
            let views = [&targets.color, &targets.motion, &targets.distance].map(|t| t.create_view(&Default::default()));
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[clear(&views[0]), clear(&views[1]), clear(&views[2])],
                depth_stencil_attachment: clear_depth(&targets.depth),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.frame_group, &[]);
            pass.set_pipeline(&self.objects);
            pass.set_bind_group(2, &self.shadow_group, &[]);
            Self::draw_objects(&self.draws, &self.meshes, Some(&self.textures), &mut pass);
            pass.set_pipeline(&self.sky);
            pass.draw(0..3, 0..1);
        }
        if let Some((upscaler, output)) = &mut targets.large {
            let rest = gpu.device.create_command_encoder(&Default::default());
            gpu.queue.submit([std::mem::replace(&mut encoder, rest).finish()]);
            upscaler.run(
                &gpu.queue,
                &edu_fsr::Frame {
                    color: &targets.color,
                    depth: &targets.distance,
                    motion: &targets.motion,
                    output,
                    jitter,
                    milliseconds,
                    sharpness: 0.2,
                    reset,
                    near: camera.near,
                    far: camera.far,
                    fov: camera.fov,
                },
            )?;
        }
        {
            let mut pass =
                encoder.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &[clear(picture)], ..Default::default() });
            pass.set_pipeline(&self.tone);
            pass.set_bind_group(0, &targets.finished, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
        self.last = Some(Last { camera: now, world, number, about });
        Ok(())
    }

    fn draw_objects(draws: &[Draw], meshes: &[(wgpu::Buffer, u32)], textures: Option<&[wgpu::BindGroup]>, pass: &mut wgpu::RenderPass) {
        for (i, draw) in draws.iter().enumerate() {
            let (vertices, count) = &meshes[draw.mesh];
            if let Some(textures) = textures {
                pass.set_bind_group(1, &textures[draw.texture], &[]);
            }
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.draw(0..*count, i as u32..i as u32 + 1);
        }
    }
}

/// Draws pictures without a window.
pub struct Offscreen {
    pub gpu: Gpu,
    pub scene: Scene,
}

const OFFSCREEN: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

impl Offscreen {
    pub fn new(level: &Level) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let (gpu, _) = gpu(&instance, None)?;
        let scene = Scene::new(&gpu, level, OFFSCREEN)?;
        Ok(Self { gpu, scene })
    }

    /// After the level got other objects.
    pub fn reload(&mut self, level: &Level) -> Result<()> {
        self.scene = Scene::new(&self.gpu, level, OFFSCREEN)?;
        Ok(())
    }

    /// Draws `count` pictures after another, each from where `eye` says, and returns the last one as RGBA, and the
    /// milliseconds per picture.
    pub fn picture(&mut self, level: &Level, eye: impl Fn(u32) -> Eye, size: (u32, u32), fsr: Fsr, count: u32) -> Result<(Vec<u8>, f64)> {
        let (width, height) = size;
        if !(32..=8192).contains(&width) || !(32..=8192).contains(&height) {
            return Err("a picture is 32 to 8192 wide and high".into());
        }
        let device = &self.gpu.device;
        let target = target(&self.gpu, OFFSCREEN, size, 1, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
        let view = target.create_view(&Default::default());
        self.scene.forget();
        let begun = std::time::Instant::now();
        for i in 0..count.max(1) {
            self.scene.draw(&self.gpu, level, eye(i), &view, size, fsr, 16.7)?;
        }
        device.poll(wgpu::PollType::wait_indefinitely())?;
        let took = begun.elapsed().as_secs_f64() * 1000.0 / count.max(1) as f64;
        Ok((read(&self.gpu, &target)?, took))
    }
}

/// The pixels of a texture with four bytes each
pub fn read(gpu: &Gpu, texture: &wgpu::Texture) -> Result<Vec<u8>> {
    if texture.format().block_copy_size(None) != Some(4) {
        return Err("only pictures with four bytes a pixel can be read".into());
    }
    let (device, width, height) = (&gpu.device, texture.width(), texture.height());
    let row = (width * 4).next_multiple_of(256);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: row as u64 * height as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None },
        },
        texture.size(),
    );
    gpu.queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| ());
    device.poll(wgpu::PollType::wait_indefinitely())?;
    let data = buffer.slice(..).get_mapped_range()?;
    Ok(data.chunks(row as usize).flat_map(|r| &r[..width as usize * 4]).copied().collect())
}

pub fn png(pixels: &[u8], (width, height): (u32, u32)) -> Result<Vec<u8>> {
    let mut out = vec![];
    let mut png = png::Encoder::new(&mut out, width, height);
    png.set_color(png::ColorType::Rgba);
    png.write_header()?.write_image_data(pixels)?;
    Ok(out)
}
