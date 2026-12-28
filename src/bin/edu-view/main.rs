//! edu-view: opens an EduEngine level in a window and lets you fly through it. Native Linux, Vulkan through wgpu.
#![forbid(unsafe_code)]
mod level;
mod render;

use glam::{Quat, Vec3};
use level::Result;
use render::{Eye, Gpu, Scene};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

const HELP: &str = "edu-view [LEVEL] [--projects FOLDER]
LEVEL is a number: 1 fairy island, 2 pumpkins, 3 particles, 4 physics, 5 lighting (or part of a name).
In the window: W A S D fly, Space/C up and down, Shift faster, hold a mouse button and move to look,
1 to 5 other level, R back to the start, Esc quits.
Checks: --shot FILE.png [WIDTH HEIGHT] draws one picture without a window; --meshes FILE.fbx... prints what a model holds.";

const LEVELS: [&str; 5] = [
    "SplitScreenDemo",
    "BehaviorTreeDemo",
    "ParticlesDemo",
    "PhysicsDemo",
    "LightingDemo",
];

struct View {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
    depth: wgpu::TextureView,
    scene: Scene,
}

struct App {
    projects: PathBuf,
    level: usize,
    view: Option<View>,
    eye: Eye,
    yaw: f32,
    pitch: f32,
    keys: Vec<KeyCode>,
    looking: bool,
    last: Instant,
    counted: (Instant, u32),
    error: Option<String>,
}

fn open(projects: &Path, number: usize) -> Result<level::Level> {
    let level = level::load(&projects.join(LEVELS[number]))?;
    println!(
        "{}: {} objects, {} models, {} textures, {} lights. Not shown yet: {}",
        LEVELS[number],
        level.objects.len(),
        level.meshes.len(),
        level.textures.len(),
        level.lights.len(),
        level
            .skipped
            .iter()
            .map(|(name, count)| format!("{count} {name}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(level)
}

impl App {
    fn look_from(&mut self, eye: Eye) {
        self.eye = eye;
        let forward = eye.rotation * Vec3::Z;
        self.yaw = forward.x.atan2(forward.z);
        self.pitch = (-forward.y).clamp(-1.0, 1.0).asin();
    }

    fn start(&mut self, events: &ActiveEventLoop) -> Result<()> {
        let window = Arc::new(
            events.create_window(
                Window::default_attributes()
                    .with_title("EduEngine in Rust")
                    .with_inner_size(winit::dpi::LogicalSize::new(1600, 900)),
            )?,
        );
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(events.owned_display_handle()),
        ));
        let surface = instance.create_surface(window.clone())?;
        let (gpu, adapter) = render::gpu(&instance, Some(&surface))?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("this GPU cannot draw in the window")?;
        // The engine applies gamma itself, so the window must not do it again.
        config.format = config.format.remove_srgb_suffix();
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&gpu.device, &config);
        println!("GPU: {}", gpu.name);
        let scene = Scene::new(&gpu, open(&self.projects, self.level)?, config.format)?;
        let depth = render::depth_view(&gpu, config.width, config.height, 1)
            .create_view(&Default::default());
        self.look_from(scene.start());
        self.view = Some(View {
            window,
            surface,
            config,
            gpu,
            depth,
            scene,
        });
        Ok(())
    }

    fn switch(&mut self, number: usize) -> Result<()> {
        let Some(view) = &mut self.view else {
            return Ok(());
        };
        view.scene = Scene::new(&view.gpu, open(&self.projects, number)?, view.config.format)?;
        self.level = number;
        let start = view.scene.start();
        self.look_from(start);
        Ok(())
    }

    fn fly(&mut self) {
        let step = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        let held = |key| self.keys.contains(&key) as i32 as f32;
        let wish = Vec3::new(
            held(KeyCode::KeyD) - held(KeyCode::KeyA),
            held(KeyCode::Space) - held(KeyCode::KeyC),
            held(KeyCode::KeyW) - held(KeyCode::KeyS),
        );
        let speed = if self.keys.contains(&KeyCode::ShiftLeft) {
            40.0
        } else {
            10.0
        };
        self.eye.position += self.eye.rotation * wish.normalize_or_zero() * speed * step;
    }

    fn draw(&mut self) {
        self.fly();
        let Some(view) = &mut self.view else { return };
        use wgpu::CurrentSurfaceTexture as Next;
        match view.surface.get_current_texture() {
            Next::Success(picture) | Next::Suboptimal(picture) => {
                let target = picture.texture.create_view(&Default::default());
                view.scene.draw(
                    &view.gpu,
                    self.eye,
                    &target,
                    &view.depth,
                    view.config.width,
                    view.config.height,
                );
                view.window.pre_present_notify();
                view.gpu.queue.present(picture);
            }
            Next::Timeout | Next::Occluded => {}
            _ => view.surface.configure(&view.gpu.device, &view.config),
        }
        self.counted.1 += 1;
        let passed = self.counted.0.elapsed().as_secs_f32();
        if passed >= 1.0 {
            let rate = self.counted.1 as f32 / passed;
            view.window.set_title(&format!(
                "EduEngine in Rust: {} ({rate:.0} pictures a second)",
                LEVELS[self.level]
            ));
            self.counted = (Instant::now(), 0);
        }
        view.window.request_redraw();
    }

    fn fail(&mut self, events: &ActiveEventLoop, result: Result<()>) {
        if let Err(error) = result {
            self.error = Some(error.to_string());
            events.exit();
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.view.is_none() {
            let result = self.start(events);
            self.fail(events, result);
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: winit::event::DeviceId, event: DeviceEvent) {
        if let (DeviceEvent::MouseMotion { delta: (x, y) }, true) = (event, self.looking) {
            self.yaw += x as f32 * 0.003;
            self.pitch = (self.pitch + y as f32 * 0.003).clamp(-1.55, 1.55);
            self.eye.rotation = Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(self.pitch);
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::Resized(size) if size.width > 0 && size.height > 0 => {
                if let Some(v) = &mut self.view {
                    (v.config.width, v.config.height) = (size.width, size.height);
                    v.surface.configure(&v.gpu.device, &v.config);
                    v.depth = render::depth_view(&v.gpu, size.width, size.height, 1)
                        .create_view(&Default::default());
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left | MouseButton::Right,
                ..
            } => self.looking = state == ElementState::Pressed,
            WindowEvent::Focused(false) => {
                self.keys.clear();
                self.looking = false;
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(key) = event.physical_key else {
                    return;
                };
                self.keys.retain(|k| *k != key);
                if event.state == ElementState::Released {
                    return;
                }
                self.keys.push(key);
                let number = [
                    KeyCode::Digit1,
                    KeyCode::Digit2,
                    KeyCode::Digit3,
                    KeyCode::Digit4,
                    KeyCode::Digit5,
                ]
                .iter()
                .position(|k| *k == key);
                match (key, number) {
                    _ if event.repeat => {}
                    (KeyCode::Escape, _) => events.exit(),
                    (KeyCode::KeyR, _) => {
                        if let Some(start) = self.view.as_ref().map(|v| v.scene.start()) {
                            self.look_from(start);
                        }
                    }
                    (_, Some(number)) => {
                        let result = self.switch(number);
                        self.fail(events, result);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// One picture without a window, for checks.
fn shot(level: level::Level, file: &Path, width: u32, height: u32) -> Result<()> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let (gpu, _) = render::gpu(&instance, None)?;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let scene = Scene::new(&gpu, level, format)?;
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let depth = render::depth_view(&gpu, width, height, 1).create_view(&Default::default());
    let view = target.create_view(&Default::default());
    let begun = Instant::now();
    for _ in 0..200 {
        scene.draw(&gpu, scene.start(), &view, &depth, width, height);
    }
    gpu.device.poll(wgpu::PollType::wait_indefinitely())?;
    println!(
        "{}: {:.2} ms for a picture of {width}x{height}",
        gpu.name,
        begun.elapsed().as_secs_f64() * 1000.0 / 200.0
    );
    let row = (width * 4).next_multiple_of(256);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (row * height) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        size,
    );
    gpu.queue.submit([encoder.finish()]);
    buffer.slice(..).map_async(wgpu::MapMode::Read, |_| ());
    gpu.device.poll(wgpu::PollType::wait_indefinitely())?;
    let data = buffer.slice(..).get_mapped_range()?;
    let pixels: Vec<u8> = data
        .chunks(row as usize)
        .flat_map(|r| &r[..width as usize * 4])
        .copied()
        .collect();
    let mut png = png::Encoder::new(std::fs::File::create(file)?, width, height);
    png.set_color(png::ColorType::Rgba);
    png.write_header()?.write_image_data(&pixels)?;
    Ok(())
}

/// The same numbers as the reference program prints with assimp.
fn print_mesh(path: &str) -> Result<()> {
    let mesh = level::mesh(Path::new(path))?;
    let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    let (mut area, mut n, mut uv) = (0.0f64, 0.0f64, 0.0f64);
    for t in mesh.vertices.chunks_exact(3) {
        let p = |i: usize| Vec3::new(t[i][0], t[i][1], t[i][2]);
        area += ((p(1) - p(0)).cross(p(2) - p(0)).length() / 2.0) as f64;
        for v in t {
            let at = Vec3::new(v[0], v[1], v[2]);
            (low, high) = (low.min(at), high.max(at));
            n += (v[3] + 2.0 * v[4] + 3.0 * v[5]) as f64;
            uv += (v[6] + 2.0 * v[7]) as f64;
        }
    }
    println!(
        "{path} tris {} min {:.3} {:.3} {:.3} max {:.3} {:.3} {:.3} area {area:.2} n {n:.1} uv {uv:.1}",
        mesh.vertices.len() / 3,
        low.x,
        low.y,
        low.z,
        high.x,
        high.y,
        high.z
    );
    Ok(())
}

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1).peekable();
    let mut projects = PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join("Documents/EduEngine-Ass/SampleProjects");
    let (mut number, mut picture) = (0, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "--meshes" => return args.try_for_each(|path| print_mesh(&path)),
            "--projects" => projects = args.next().ok_or("--projects needs a folder")?.into(),
            "--shot" => {
                let file = args.next().ok_or("--shot needs a file")?;
                let mut side = |other| {
                    args.next_if(|a| a.parse::<u32>().is_ok())
                        .and_then(|a| a.parse().ok())
                        .unwrap_or(other)
                };
                let width = side(1600);
                picture = Some((file, width, side(900)));
            }
            name => {
                number = name
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .filter(|n| *n < LEVELS.len())
                    .or_else(|| {
                        LEVELS
                            .iter()
                            .position(|l| l.to_lowercase().contains(&name.to_lowercase()))
                    })
                    .ok_or_else(|| format!("no level {name}\n{HELP}"))?;
            }
        }
    }
    if let Some((file, width, height)) = picture {
        return shot(open(&projects, number)?, Path::new(&file), width, height);
    }
    let mut app = App {
        projects,
        level: number,
        view: None,
        eye: Eye {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
        },
        yaw: 0.0,
        pitch: 0.0,
        keys: vec![],
        looking: false,
        last: Instant::now(),
        counted: (Instant::now(), 0),
        error: None,
    };
    EventLoop::new()?.run_app(&mut app)?;
    app.error.map_or(Ok(()), |e| Err(e.into()))
}

fn main() {
    if let Err(error) = run() {
        eprintln!("edu-view: {error}");
        std::process::exit(1);
    }
}
