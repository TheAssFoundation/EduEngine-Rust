//! eduengine: opens an EduEngine level in a window, plays its physics and lets you fly through it.
#![forbid(unsafe_code)]
use eduengine::level::{self, Edit, Level, Project, Result};
use eduengine::physics::Physics;
use eduengine::render::{self, Eye, Fsr, Gpu, Offscreen, Scene};
use glam::{Quat, Vec3};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

const HELP: &str = "eduengine [PROJECT...] [--fsr off|native|quality|balanced|performance]
Opens a project folder (one with Assets/Scenes/MainScene.scene). With several, keys 1 to 9 switch between them.
Without one it opens demos/toybox.

In the window: W A S D fly, Space and C up and down, Shift faster, hold a mouse button and move to look,
P stops and starts the physics, R starts over, F other FSR setting, F11 full screen, Esc quits.
The window follows the file: change and save the level, and it shows the new one.

eduengine new FOLDER            makes a project with a floor, a sun and a few shapes
eduengine shot PROJECT FILE.png [--size 1600x900] [--after SECONDS] [--fsr SETTING] [--pictures N]
                                draws a picture without a window and says how long one takes
eduengine check PROJECT         reads everything a project needs and says what is missing or not supported
eduengine meshes FILE.fbx...    prints what models hold";

struct View {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    gpu: Gpu,
    scene: Scene,
}

struct App {
    projects: Vec<PathBuf>,
    number: usize,
    level: Level,
    physics: Physics,
    changed: Option<SystemTime>,
    view: Option<View>,
    eye: Eye,
    yaw: f32,
    pitch: f32,
    keys: Vec<KeyCode>,
    looking: bool,
    playing: bool,
    fsr: Fsr,
    last: Instant,
    counted: (Instant, u32),
    error: Option<String>,
}

fn open(folder: &Path) -> Result<Level> {
    let level = Project::open(folder)?.level()?;
    print!(
        "{}: {} objects, {} models, {} textures, {} lights, {} bodies",
        folder.display(),
        level.objects.len(),
        level.meshes.len(),
        level.textures.len(),
        level.lights.len(),
        level.bodies.len()
    );
    let skipped: Vec<_> = level.skipped.iter().map(|(name, count)| format!("{count} {name}")).collect();
    println!("{}", if skipped.is_empty() { String::new() } else { format!(". Not supported yet: {}", skipped.join(", ")) });
    level.warnings.iter().for_each(|w| println!("warning: {w}"));
    Ok(level)
}

fn time_of(folder: &Path) -> Option<SystemTime> {
    std::fs::metadata(folder.join("Assets/Scenes/MainScene.scene")).ok()?.modified().ok()
}

impl App {
    fn new(projects: Vec<PathBuf>, fsr: Fsr) -> Result<Self> {
        let changed = time_of(&projects[0]);
        let level = open(&projects[0])?;
        let mut new = Self {
            physics: Physics::new(&level),
            eye: Eye::of(&level),
            projects,
            number: 0,
            level,
            changed,
            view: None,
            yaw: 0.0,
            pitch: 0.0,
            keys: vec![],
            looking: false,
            playing: true,
            fsr,
            last: Instant::now(),
            counted: (Instant::now(), 0),
            error: None,
        };
        new.look_from(new.eye);
        Ok(new)
    }

    fn look_from(&mut self, eye: Eye) {
        self.eye = eye;
        let forward = eye.rotation * Vec3::Z;
        self.yaw = forward.x.atan2(forward.z);
        self.pitch = (-forward.y).clamp(-1.0, 1.0).asin();
    }

    fn start(&mut self, events: &ActiveEventLoop) -> Result<()> {
        let window = Arc::new(events.create_window(
            Window::default_attributes().with_title("EduEngine").with_inner_size(winit::dpi::LogicalSize::new(1600, 900)),
        )?);
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(Box::new(events.owned_display_handle())));
        let surface = instance.create_surface(window.clone())?;
        let (gpu, adapter) = render::gpu(&instance, Some(&surface))?;
        let size = window.inner_size();
        let mut config =
            surface.get_default_config(&adapter, size.width.max(1), size.height.max(1)).ok_or("this GPU cannot draw in the window")?;
        // The engine applies gamma itself, so the window must not do it again.
        config.format = config.format.remove_srgb_suffix();
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&gpu.device, &config);
        println!("GPU: {}", gpu.name);
        let scene = Scene::new(&gpu, &self.level, config.format)?;
        self.view = Some(View { window, surface, config, gpu, scene });
        self.last = Instant::now();
        Ok(())
    }

    /// Shows project `number`. When it cannot be read, the one on the screen stays.
    fn load(&mut self, number: usize, move_camera: bool) -> Result<()> {
        self.changed = time_of(&self.projects[number]);
        let level = open(&self.projects[number])?;
        if let Some(view) = &mut self.view {
            view.scene = Scene::new(&view.gpu, &level, view.config.format)?;
        }
        self.physics = Physics::new(&level);
        if move_camera {
            self.look_from(Eye::of(&level));
        }
        self.level = level;
        self.number = number;
        self.last = Instant::now();
        Ok(())
    }

    fn report(&mut self, result: Result<()>) {
        if let Err(e) = result {
            eprintln!("eduengine: {e}");
        }
    }

    fn fly(&mut self, seconds: f32) {
        let held = |key| self.keys.contains(&key) as i32 as f32;
        let wish = Vec3::new(
            held(KeyCode::KeyD) - held(KeyCode::KeyA),
            held(KeyCode::Space) - held(KeyCode::KeyC),
            held(KeyCode::KeyW) - held(KeyCode::KeyS),
        );
        let speed = if self.keys.contains(&KeyCode::ShiftLeft) { 40.0 } else { 10.0 };
        self.eye.position += self.eye.rotation * wish.normalize_or_zero() * speed * seconds;
    }

    fn draw(&mut self) -> Result<()> {
        // After a pause the world goes on from where it was instead of catching up.
        let seconds = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        self.fly(seconds);
        if self.playing {
            self.physics.advance(&mut self.level, seconds);
        }
        let Some(view) = &mut self.view else { return Ok(()) };
        use wgpu::CurrentSurfaceTexture as Next;
        match view.surface.get_current_texture() {
            Next::Success(picture) | Next::Suboptimal(picture) => {
                let target = picture.texture.create_view(&Default::default());
                let size = (view.config.width, view.config.height);
                view.scene.draw(&view.gpu, &self.level, self.eye, &target, size, self.fsr, seconds * 1000.0)?;
                view.window.pre_present_notify();
                view.gpu.queue.present(picture);
            }
            Next::Timeout | Next::Occluded => {}
            _ => view.surface.configure(&view.gpu.device, &view.config),
        }
        self.counted.1 += 1;
        let passed = self.counted.0.elapsed().as_secs_f32();
        view.window.request_redraw();
        if passed >= 1.0 {
            let rate = self.counted.1 as f32 / passed;
            let name = self.projects[self.number].file_name().unwrap_or_default().to_string_lossy().into_owned();
            let fsr = match (view.scene.fsr(), &view.scene.fsr_problem) {
                (Some(running), _) => format!(", {running}"),
                (None, Some(why)) => format!(", no FSR: {why}"),
                _ => String::new(),
            };
            view.window.set_title(&format!("EduEngine: {name} ({rate:.0} pictures a second{fsr})"));
            self.counted = (Instant::now(), 0);
            if time_of(&self.projects[self.number]) != self.changed {
                let result = self.load(self.number, false);
                self.report(result);
            }
        }
        Ok(())
    }

    fn fail(&mut self, events: &ActiveEventLoop, result: Result<()>) {
        if let Err(error) = result {
            self.error = Some(error.to_string());
            events.exit();
        }
    }

    fn press(&mut self, key: KeyCode, events: &ActiveEventLoop) {
        const NUMBERS: [KeyCode; 9] = [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
            KeyCode::Digit5,
            KeyCode::Digit6,
            KeyCode::Digit7,
            KeyCode::Digit8,
            KeyCode::Digit9,
        ];
        match key {
            KeyCode::Escape => events.exit(),
            KeyCode::KeyP => self.playing = !self.playing,
            KeyCode::KeyR => {
                let result = self.load(self.number, true);
                self.report(result);
            }
            KeyCode::KeyF => {
                let at = Fsr::ALL.iter().position(|f| *f == self.fsr).unwrap_or(0);
                self.fsr = Fsr::ALL[(at + 1) % Fsr::ALL.len()];
            }
            KeyCode::F11 => {
                if let Some(v) = &self.view {
                    let full = v.window.fullscreen().is_none().then_some(winit::window::Fullscreen::Borderless(None));
                    v.window.set_fullscreen(full);
                }
            }
            _ => {
                if let Some(number) = NUMBERS.iter().position(|k| *k == key).filter(|n| *n < self.projects.len()) {
                    let result = self.load(number, true);
                    self.report(result);
                }
            }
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
                }
            }
            WindowEvent::RedrawRequested => {
                let result = self.draw();
                self.fail(events, result);
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left | MouseButton::Right, .. } => {
                self.looking = state == ElementState::Pressed
            }
            WindowEvent::Focused(false) => {
                self.keys.clear();
                self.looking = false;
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(key) = event.physical_key else { return };
                self.keys.retain(|k| *k != key);
                if event.state == ElementState::Pressed {
                    self.keys.push(key);
                    if !event.repeat {
                        self.press(key, events);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The same numbers as the reference program prints with assimp.
fn print_mesh(path: &str) -> Result<()> {
    let mesh = level::mesh(Path::new(path))?;
    let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    let (mut area, mut n, mut uv) = (0.0f64, 0.0f64, 0.0f64);
    for t in mesh.vertices.as_chunks::<3>().0 {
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

/// A floor, a tower of boxes and something to knock it over.
fn make(folder: &Path) -> Result<()> {
    let mut p = Project::new(folder)?;
    let edit = |name: &str, position: [f32; 3], scale: [f32; 3], color: &str, checker| Edit {
        name: Some(name.into()),
        position: Some(position.into()),
        scale: Some(scale.into()),
        color: Some(color.into()),
        checker: Some(checker),
        ..Default::default()
    };
    p.add_shape("cube", Some(true), &edit("Floor", [0.0, -0.5, 0.0], [24.0, 1.0, 24.0], "#6f8f5f", false))?;
    let colors = ["#e4572e", "#f3a712", "#29335c", "#669bbc", "#a8c686"];
    for (row, color) in colors.into_iter().enumerate() {
        for i in 0..5 - row {
            let at = [i as f32 * 1.05 - (4 - row) as f32 * 0.525, 0.5 + row as f32 * 1.001, 3.0];
            p.add_shape("cube", Some(false), &edit(&format!("Box {row}-{i}"), at, [1.0; 3], color, true))?;
        }
    }
    let ramp = Edit { rotation: Some(Quat::from_rotation_x(0.6)), ..edit("Ramp", [0.0, 2.6, -5.0], [4.0, 0.3, 9.0], "#b08968", false) };
    p.add_shape("cube", Some(true), &ramp)?;
    p.add_shape("sphere", Some(false), &edit("Ball", [0.1, 7.6, -8.0], [1.4; 3], "#d62839", true))?;
    p.add_shape("capsule", Some(false), &edit("Pill", [-4.5, 4.0, 0.0], [1.0; 3], "#ffffff", false))?;
    p.add_shape("cylinder", None, &edit("Pillar", [6.0, 1.5, 4.0], [0.6, 1.5, 0.6], "#888888", false))?;
    let eye = Eye::look_at(Vec3::new(-14.0, 7.5, -9.5), Vec3::new(0.0, 1.9, -0.8));
    let camera = p.level()?;
    p.change(
        camera.nodes[camera.camera.node].id,
        &Edit { position: Some(eye.position), rotation: Some(eye.rotation), ..Default::default() },
    )?;
    p.save()?;
    println!("made {}", p.file().display());
    Ok(())
}

fn run() -> Result<()> {
    let mut words: Vec<String> = vec![];
    let (mut fsr, mut size, mut after, mut pictures) = (Fsr::Off, (1600, 900), 0.0f32, 64u32);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "--fsr" => fsr = Fsr::from_name(&value()?)?,
            "--after" => after = value()?.parse().ok().filter(|s| (0.0..=600.0).contains(s)).ok_or("--after takes 0 to 600 seconds")?,
            "--pictures" => pictures = value()?.parse()?,
            "--size" => {
                let v = value()?;
                let (w, h) = v.split_once('x').ok_or("--size is for example 1600x900")?;
                size = (w.parse()?, h.parse()?);
            }
            other if other.starts_with('-') => return Err(format!("{other} is not known\n{HELP}").into()),
            _ => words.push(arg),
        }
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words[..] {
        ["new", folder] => return make(Path::new(folder)),
        ["check", folder] => {
            let level = open(Path::new(folder))?;
            for t in &level.textures {
                if let level::Texture::File(path) = t {
                    level::picture(path)?;
                }
            }
            return if level.warnings.is_empty() { Ok(()) } else { Err("not everything can be drawn".into()) };
        }
        ["meshes", ref files @ ..] => return files.iter().try_for_each(|f| print_mesh(f)),
        ["shot", folder, file] => {
            let mut level = open(Path::new(folder))?;
            Physics::new(&level).advance(&mut level, after);
            let mut screen = Offscreen::new(&level)?;
            let (pixels, took) = screen.picture(&level, |_| Eye::of(&level), size, fsr, pictures)?;
            if let Some(why) = &screen.scene.fsr_problem {
                return Err(format!("FSR does not run: {why}").into());
            }
            std::fs::write(file, render::png(&pixels, size)?)?;
            let how = screen.scene.fsr().map_or(String::new(), |f| format!(", {f}"));
            println!("{}: {took:.2} ms for a picture of {}x{}{how}", screen.gpu.name, size.0, size.1);
            return Ok(());
        }
        ["new" | "check" | "shot", ..] => return Err(HELP.into()),
        _ => {}
    }
    let mut projects: Vec<PathBuf> = words.iter().map(PathBuf::from).collect();
    if projects.is_empty() {
        let demo = Path::new("demos/toybox");
        projects.push(if demo.exists() { demo.into() } else { Path::new(env!("CARGO_MANIFEST_DIR")).join(demo) });
    }
    let mut app = App::new(projects, fsr)?;
    EventLoop::new()?.run_app(&mut app)?;
    app.error.map_or(Ok(()), |e| Err(e.into()))
}

fn main() {
    if let Err(error) = run() {
        eprintln!("eduengine: {error}");
        std::process::exit(1);
    }
}
