//! Draws a level with wgpu, by the rules of EduEngine's renderer: its lighting, four shadow cascades, sky and tone mapping.
use crate::level::{self, Level, Result};
use glam::camera::lh::{proj::directx, view};
use glam::{Mat3, Mat4, Quat, Vec3, Vec4};
use wgpu::util::DeviceExt;

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW_SIZE: u32 = 2048;
const SHADOW_DISTANCE: f32 = 150.0;
const MAX_LIGHTS: usize = 16;

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub name: String,
}

pub fn gpu(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'static>>,
) -> Result<(Gpu, wgpu::Adapter)> {
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: surface,
        ..Default::default()
    }))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::TEXTURE_COMPRESSION_BC,
        ..Default::default()
    }))?;
    let name = adapter.get_info().name;
    Ok((
        Gpu {
            device,
            queue,
            name,
        },
        adapter,
    ))
}

struct Draw {
    mesh: usize,
    texture: usize,
}

pub struct Scene {
    level: Level,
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
    has_sky: bool,
}

/// Where we look from.
#[derive(Clone, Copy)]
pub struct Eye {
    pub position: Vec3,
    pub rotation: Quat,
}

fn entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    ty: wgpu::BindingType,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    }
}

fn buffer_type(ty: wgpu::BufferBindingType) -> wgpu::BindingType {
    wgpu::BindingType::Buffer {
        ty,
        has_dynamic_offset: false,
        min_binding_size: None,
    }
}

fn texture_type(
    sample_type: wgpu::TextureSampleType,
    view_dimension: wgpu::TextureViewDimension,
) -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type,
        view_dimension,
        multisampled: false,
    }
}

fn upload(gpu: &Gpu, p: &level::Picture) -> wgpu::TextureView {
    let texture = gpu.device.create_texture_with_data(
        &gpu.queue,
        &wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: p.width,
                height: p.height,
                depth_or_array_layers: if p.cube { 6 } else { 1 },
            },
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
        dimension: Some(if p.cube {
            wgpu::TextureViewDimension::Cube
        } else {
            wgpu::TextureViewDimension::D2
        }),
        ..Default::default()
    })
}

pub fn depth_view(gpu: &Gpu, width: u32, height: u32, layers: u32) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("depth"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: layers,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

impl Scene {
    pub fn new(gpu: &Gpu, level: Level, format: wgpu::TextureFormat) -> Result<Self> {
        let d = &gpu.device;
        let shader = d.create_shader_module(wgpu::include_wgsl!("engine.wgsl"));
        let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let fragment = wgpu::ShaderStages::FRAGMENT;
        let float = wgpu::TextureSampleType::Float { filterable: true };
        let layout = |entries: &[wgpu::BindGroupLayoutEntry]| {
            d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries,
            })
        };
        let frame_layout = layout(&[
            entry(0, both, buffer_type(wgpu::BufferBindingType::Uniform)),
            entry(
                1,
                both,
                buffer_type(wgpu::BufferBindingType::Storage { read_only: true }),
            ),
            entry(
                2,
                fragment,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            ),
            entry(
                3,
                fragment,
                texture_type(float, wgpu::TextureViewDimension::Cube),
            ),
        ]);
        let texture_layout = layout(&[entry(
            0,
            fragment,
            texture_type(float, wgpu::TextureViewDimension::D2),
        )]);
        let cascade_layout = layout(&[entry(
            0,
            wgpu::ShaderStages::VERTEX,
            buffer_type(wgpu::BufferBindingType::Uniform),
        )]);
        let shadow_layout = layout(&[
            entry(
                0,
                fragment,
                texture_type(
                    wgpu::TextureSampleType::Depth,
                    wgpu::TextureViewDimension::D2Array,
                ),
            ),
            entry(
                1,
                fragment,
                wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
            ),
        ]);

        let mut data: Vec<f32> = vec![];
        for o in &level.objects {
            data.extend(o.world.to_cols_array());
            // The engine turns normals with the object's own matrix, also when it is stretched. Kept.
            data.extend(Mat4::from_mat3(Mat3::from_mat4(o.world)).to_cols_array());
            data.extend(o.albedo.to_array());
            data.extend(o.fresnel.extend(o.roughness).to_array());
            data.extend([o.tex_scale.x, o.tex_scale.y, 0.0, 0.0]);
        }
        if data.is_empty() {
            return Err("the level has nothing to draw".into());
        }
        let buffer = |contents: &[f32], usage| {
            d.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(contents),
                usage,
            })
        };
        let objects = buffer(&data, wgpu::BufferUsages::STORAGE);
        let uniform = |size: u64| {
            d.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let frame = uniform(((48 + 64 + 12 + MAX_LIGHTS * 16 + 4) * 4) as u64);
        let sky_picture = match &level.camera.sky {
            Some(path) => level::picture(path)?,
            None => level::Picture {
                format: wgpu::TextureFormat::Rgba8Unorm,
                width: 1,
                height: 1,
                mips: 1,
                cube: true,
                data: vec![0; 24],
            },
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
            let entries: Vec<_> = resources
                .into_iter()
                .enumerate()
                .map(|(i, resource)| wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource,
                })
                .collect();
            d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout,
                entries: &entries,
            })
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
                .map(|t| s.spawn(move || level::picture(t).map_err(|e| e.to_string())))
                .collect();
            jobs.into_iter()
                .map(|j| {
                    j.join()
                        .map_err(|_| "a texture could not be read".to_owned())?
                })
                .collect::<std::result::Result<Vec<_>, _>>()
        })?;
        let textures = pictures
            .iter()
            .map(|p| {
                group(
                    &texture_layout,
                    vec![wgpu::BindingResource::TextureView(&upload(gpu, p))],
                )
            })
            .collect();
        let maps = depth_view(gpu, SHADOW_SIZE, SHADOW_SIZE, 4);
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
                wgpu::BindingResource::TextureView(&maps.create_view(
                    &wgpu::TextureViewDescriptor {
                        dimension: Some(wgpu::TextureViewDimension::D2Array),
                        ..Default::default()
                    },
                )),
                wgpu::BindingResource::Sampler(&compare),
            ],
        );

        let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2];
        let vertex = [Some(wgpu::VertexBufferLayout {
            array_stride: 32,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &attributes,
        })];
        let pipeline = |vs: &str,
                        fs: Option<&str>,
                        groups: &[Option<&wgpu::BindGroupLayout>],
                        meshes: bool,
                        bias,
                        compare| {
            let targets = [Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })];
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
                depth_stencil: Some(wgpu::DepthStencilState {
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
                    targets: &targets,
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let less = wgpu::CompareFunction::Less;
        let none = wgpu::DepthBiasState::default();
        let bias = wgpu::DepthBiasState {
            constant: 30000,
            slope_scale: 1.0,
            clamp: 0.0,
        };
        Ok(Self {
            objects: pipeline(
                "object_vs",
                Some("object_fs"),
                &[
                    Some(&frame_layout),
                    Some(&texture_layout),
                    Some(&shadow_layout),
                ],
                true,
                none,
                less,
            ),
            shadows: pipeline(
                "shadow_vs",
                None,
                &[Some(&frame_layout), Some(&cascade_layout)],
                true,
                bias,
                less,
            ),
            sky: pipeline(
                "sky_vs",
                Some("sky_fs"),
                &[Some(&frame_layout)],
                false,
                none,
                wgpu::CompareFunction::LessEqual,
            ),
            meshes: level
                .meshes
                .iter()
                .map(|m| {
                    (
                        buffer(m.vertices.as_flattened(), wgpu::BufferUsages::VERTEX),
                        m.vertices.len() as u32,
                    )
                })
                .collect(),
            draws: level
                .objects
                .iter()
                .map(|o| Draw {
                    mesh: o.mesh,
                    texture: o.texture,
                })
                .collect(),
            has_sky: level.camera.sky.is_some(),
            textures,
            frame,
            frame_group,
            cascades,
            shadow_group,
            level,
        })
    }

    pub fn start(&self) -> Eye {
        Eye {
            position: self.level.camera.position,
            rotation: self.level.camera.rotation,
        }
    }

    /// The light's view of one slice of what the camera sees (CSMRendering.cpp).
    fn cascade(
        &self,
        view: Mat4,
        light: &level::Light,
        near: f32,
        far: f32,
        tan: (f32, f32),
    ) -> Mat4 {
        let up = if light.direction.y.abs() > 1.0 - 1e-4 {
            Vec3::X
        } else {
            Vec3::Y
        };
        let light_view = view::look_to_mat4(light.position, light.direction, up);
        let to_light = light_view * view.inverse();
        let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for depth in [near, far] {
            for (x, y) in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
                let corner = to_light.transform_point3(Vec3::new(
                    x * depth * tan.0,
                    y * depth * tan.1,
                    depth,
                ));
                (low, high) = (low.min(corner), high.max(corner));
            }
        }
        directx::orthographic(
            low.x,
            high.x,
            low.y,
            high.y,
            low.z - SHADOW_DISTANCE,
            high.z + SHADOW_DISTANCE,
        ) * light_view
    }

    pub fn draw(
        &self,
        gpu: &Gpu,
        eye: Eye,
        target: &wgpu::TextureView,
        depth: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        let camera = &self.level.camera;
        let camera_view =
            view::look_to_mat4(eye.position, eye.rotation * Vec3::Z, eye.rotation * Vec3::Y);
        let aspect = width as f32 / height as f32;
        let projection = directx::perspective(camera.fov, aspect, camera.near, camera.far);
        let tan = (camera.fov / 2.0).tan();
        let turn_only = Mat4::from_mat3(Mat3::from_mat4(camera_view));

        let mut data: Vec<f32> = vec![];
        for m in [
            projection * camera_view,
            (projection * turn_only).inverse(),
            camera_view,
        ] {
            data.extend(m.to_cols_array());
        }
        let sun = self.level.lights.iter().find(|l| l.kind == 0);
        let to_picture = Mat4::from_translation(Vec3::new(0.5, 0.5, 0.0))
            * Mat4::from_scale(Vec3::new(0.5, -0.5, 1.0));
        for (i, (buffer, ..)) in self.cascades.iter().enumerate() {
            let slice = SHADOW_DISTANCE * 0.25;
            let m = sun.map_or(Mat4::IDENTITY, |sun| {
                self.cascade(
                    camera_view,
                    sun,
                    slice * i as f32,
                    slice * (i + 1) as f32,
                    (tan * aspect, tan),
                )
            });
            gpu.queue
                .write_buffer(buffer, 0, bytemuck::cast_slice(&m.to_cols_array()));
            data.extend((to_picture * m).to_cols_array());
        }
        data.extend((Vec4::new(0.25, 0.5, 0.75, 1.0) * SHADOW_DISTANCE).to_array());
        data.extend(eye.position.extend(1.0).to_array());
        data.extend(camera.background.to_array());
        let count = self.level.lights.len().min(MAX_LIGHTS);
        for l in &self.level.lights[..count] {
            data.extend(l.strength.extend(l.falloff.x).to_array());
            data.extend(l.direction.extend(l.falloff.y).to_array());
            data.extend(l.position.extend(l.spot_power).to_array());
            data.extend([f32::from_bits(l.kind), 0.0, 0.0, 0.0]);
        }
        data.resize(48 + 64 + 12 + MAX_LIGHTS * 16, 0.0);
        data.extend([
            f32::from_bits(count as u32),
            f32::from_bits(self.has_sky as u32),
            0.0,
            0.0,
        ]);
        gpu.queue
            .write_buffer(&self.frame, 0, bytemuck::cast_slice(&data));

        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let clear_depth = |view| {
            Some(wgpu::RenderPassDepthStencilAttachment {
                view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            })
        };
        for (_, matrix, map) in &self.cascades {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                depth_stencil_attachment: clear_depth(map),
                ..Default::default()
            });
            if sun.is_none() {
                continue;
            }
            pass.set_pipeline(&self.shadows);
            pass.set_bind_group(0, &self.frame_group, &[]);
            pass.set_bind_group(1, matrix, &[]);
            self.draw_objects(&mut pass, false);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: clear_depth(depth),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.frame_group, &[]);
            pass.set_pipeline(&self.objects);
            pass.set_bind_group(2, &self.shadow_group, &[]);
            self.draw_objects(&mut pass, true);
            pass.set_pipeline(&self.sky);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
    }

    fn draw_objects(&self, pass: &mut wgpu::RenderPass, textured: bool) {
        for (i, draw) in self.draws.iter().enumerate() {
            let (vertices, count) = &self.meshes[draw.mesh];
            if textured {
                pass.set_bind_group(1, &self.textures[draw.texture], &[]);
            }
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.draw(0..*count, i as u32..i as u32 + 1);
        }
    }
}
