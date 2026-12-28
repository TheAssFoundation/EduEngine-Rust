//! eduengine: opens an EduEngine level in a window, plays its physics and lets you fly through it.
#![forbid(unsafe_code)]
use eduengine::level::{self, Edit, Level, Project, Result};
use eduengine::physics::Physics;
use eduengine::render::{self, Eye, Fsr, Gpu, Offscreen, Scene};
use glam::{Quat, Vec3};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

const HELP: &str = "eduengine [PROJECT...] [--fsr off|native|quality|balanced|performance] [--frame-gen off|fsr3|fsr4]
Opens a project folder (one with Assets/Scenes/MainScene.scene). With several, keys 1 to 9 switch between them.
Without one it opens demos/toybox.

In the window: W A S D fly, Space and C up and down, Shift faster, hold a mouse button and move to look,
P stops and starts the physics, R starts over, F other FSR setting, G other frame generation, F11 full screen, Esc quits.
The window follows the file: change and save the level, and it shows the new one.

eduengine new FOLDER            makes a project with a floor, a sun and a few shapes
eduengine shot PROJECT FILE.png [--size 1600x900] [--after SECONDS] [--fsr SETTING] [--pictures N]
                                draws a picture without a window and says how long one takes
eduengine window-test [PROJECT] plays for 20 seconds in a window, switching FSR, frame generation and window size, and
                                counts the pictures that reach the screen
eduengine check PROJECT         reads everything a project needs and says what is missing or not supported
eduengine meshes FILE.fbx...    prints what models hold";

/// Two ways to a window: wgpu's own, or AMD's, which puts generated pictures between the drawn ones.
enum Output {
    Plain(wgpu::Surface<'static>, wgpu::SurfaceConfiguration),
    Generated(Box<edu_fsr::Screen>, wgpu::Texture),
    /// while changing from one to the other: a window takes one at a time
    None,
}

struct View {
    window: Arc<Window>,
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    output: Output,
    format: wgpu::TextureFormat,
    /// why frame generation was asked for and is not running
    problem: Option<String>,
    gpu: Gpu,
    scene: Scene,
}

/// How long a window has to keep its size before frame generation starts anew for it
const SETTLED: Duration = Duration::from_millis(200);

/// What `window-test` goes through: frame generation, FSR, window size (None: full screen)
type Step = (Option<edu_fsr::Model>, Fsr, Option<(u32, u32)>);

struct Test {
    steps: Vec<Step>,
    at: usize,
    since: Instant,
    faults: Vec<String>,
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
    generation: Option<edu_fsr::Model>,
    /// the output no longer fits; since when
    outdated: Option<Instant>,
    last: Instant,
    counted: (Instant, u32, u64),
    /// drawn and shown pictures a second, as last counted
    rates: (f32, f32),
    test: Option<Test>,
    /// when the next picture may be drawn, see pace()
    due: Instant,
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
    fn new(projects: Vec<PathBuf>, fsr: Fsr, generation: Option<edu_fsr::Model>) -> Result<Self> {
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
            counted: (Instant::now(), 0, 0),
            generation,
            outdated: None,
            rates: (0.0, 0.0),
            test: None,
            due: Instant::now(),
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
        drop(surface);
        println!("GPU: {}", gpu.name);
        let format = wgpu::TextureFormat::Bgra8Unorm;
        let scene = Scene::new(&gpu, &self.level, format)?;
        self.view = Some(View { window, instance, adapter, output: Output::None, format, problem: None, gpu, scene });
        self.connect()?;
        self.last = Instant::now();
        Ok(())
    }

    /// Connects the window anew: after a change of its size or of the frame generation.
    fn connect(&mut self) -> Result<()> {
        self.outdated = None;
        let Some(view) = &mut self.view else { return Ok(()) };
        let size = view.window.inner_size();
        let size = (size.width.max(1), size.height.max(1));
        view.problem = None;
        if let (Output::Plain(surface, config), None) = (&mut view.output, self.generation) {
            (config.width, config.height) = size;
            surface.configure(&view.gpu.device, config);
            return Ok(());
        }
        // The old output has to be gone before the window gets a new one.
        view.output = Output::None;
        let mut format = view.format;
        if let Some(model) = self.generation {
            let screen = match &view.gpu.fsr {
                Ok(library) => {
                    let surface = view.instance.create_surface(view.window.clone())?;
                    edu_fsr::Screen::new(library.clone(), &view.gpu.device, view.gpu.spare, surface, model, size).map_err(|e| e.to_string())
                }
                Err(why) => Err(why.clone()),
            };
            match screen {
                Ok(screen) => {
                    format = screen.format();
                    let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
                    let picture = render::target(&view.gpu, format, screen.size(), 1, usage);
                    view.output = Output::Generated(Box::new(screen), picture);
                }
                Err(why) => {
                    eprintln!("eduengine: no frame generation: {why}");
                    view.problem = Some(why);
                }
            }
        }
        if let Output::None = view.output {
            let surface = view.instance.create_surface(view.window.clone())?;
            let mut config = surface.get_default_config(&view.adapter, size.0, size.1).ok_or("this GPU cannot draw in the window")?;
            // The engine applies gamma itself, so the window must not do it again.
            config.format = config.format.remove_srgb_suffix();
            config.present_mode = wgpu::PresentMode::AutoVsync;
            surface.configure(&view.gpu.device, &config);
            format = config.format;
            view.output = Output::Plain(surface, config);
        }
        if format != view.format {
            view.scene = Scene::new(&view.gpu, &self.level, format)?;
            view.format = format;
        }
        view.scene.forget();
        self.counted = (Instant::now(), 0, 0);
        Ok(())
    }

    /// Shows project `number`. When it cannot be read, the one on the screen stays.
    fn load(&mut self, number: usize, move_camera: bool) -> Result<()> {
        self.changed = time_of(&self.projects[number]);
        let level = open(&self.projects[number])?;
        if let Some(view) = &mut self.view {
            view.scene = Scene::new(&view.gpu, &level, view.format)?;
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
        self.pace();
        // After a pause the world goes on from where it was instead of catching up.
        let seconds = self.last.elapsed().as_secs_f32().min(0.1);
        self.last = Instant::now();
        self.fly(seconds);
        if self.playing {
            self.physics.advance(&mut self.level, seconds);
        }
        // While a window is being pulled larger, its size changes with every picture. The old output lasts until it settles.
        if self.outdated.is_some_and(|since| since.elapsed() >= SETTLED) {
            self.connect()?;
        }
        let Some(view) = &mut self.view else { return Ok(()) };
        view.window.request_redraw();
        use wgpu::CurrentSurfaceTexture as Next;
        match &mut view.output {
            Output::Plain(surface, config) => match surface.get_current_texture() {
                Next::Success(picture) | Next::Suboptimal(picture) => {
                    let target = picture.texture.create_view(&Default::default());
                    let size = (config.width, config.height);
                    view.scene.draw(&view.gpu, &self.level, self.eye, &target, size, self.fsr, seconds * 1000.0)?;
                    view.window.pre_present_notify();
                    view.gpu.queue.present(picture);
                    self.counted.1 += 1;
                }
                Next::Timeout | Next::Occluded => {}
                _ => surface.configure(&view.gpu.device, config),
            },
            Output::Generated(screen, picture) => {
                let target = picture.create_view(&Default::default());
                view.scene.draw(&view.gpu, &self.level, self.eye, &target, screen.size(), self.fsr, seconds * 1000.0)?;
                let drawn = view.scene.drawn().ok_or("nothing was drawn")?;
                view.window.pre_present_notify();
                match screen.show(&view.gpu.queue, picture, &drawn) {
                    Ok(edu_fsr::Shown::Yes) => self.counted.1 += 1,
                    Ok(edu_fsr::Shown::Outdated) => self.outdated = Some(Instant::now() - SETTLED),
                    Err(why) => {
                        // Goes on without it, and says so.
                        eprintln!("eduengine: frame generation stopped: {why}");
                        self.generation = None;
                        self.connect()?;
                        if let Some(view) = &mut self.view {
                            view.problem = Some(why.to_string());
                        }
                        return Ok(());
                    }
                }
            }
            Output::None => {}
        }
        let passed = self.counted.0.elapsed().as_secs_f32();
        if passed >= 1.0 {
            let shown = match &view.output {
                Output::Generated(screen, _) => screen.counts().2,
                _ => 0,
            };
            // The first count after a change has no earlier one to compare with.
            let fresh = shown > 0 && self.counted.2 > 0;
            self.rates = (self.counted.1 as f32 / passed, if fresh { (shown - self.counted.2) as f32 / passed } else { 0.0 });
            let name = self.projects[self.number].file_name().unwrap_or_default().to_string_lossy().into_owned();
            let fsr = match (view.scene.fsr(), &view.scene.fsr_problem) {
                (Some(running), _) => format!(", {running}"),
                (None, Some(why)) => format!(", no FSR: {why}"),
                _ => String::new(),
            };
            let rate = match (&view.output, &view.problem) {
                (Output::Generated(screen, _), _) => format!(
                    "{:.0} drawn and {:.0} shown a second, {}",
                    self.rates.0,
                    self.rates.1,
                    screen.model().map_or("no frame generation", edu_fsr::Model::name)
                ),
                (_, Some(why)) => format!("{:.0} pictures a second, no frame generation: {why}", self.rates.0),
                _ => format!("{:.0} pictures a second", self.rates.0),
            };
            view.window.set_title(&format!("EduEngine: {name} ({rate}{fsr})"));
            self.counted = (Instant::now(), 0, shown);
            if time_of(&self.projects[self.number]) != self.changed {
                let result = self.load(self.number, false);
                self.report(result);
            }
        }
        Ok(())
    }

    /// With frame generation, draws at half the monitor's rate. Drawing any faster, there would be more pictures than the
    /// monitor can show, and AMD's code drops generated ones to keep up, which looks uneven.
    fn pace(&mut self) {
        let Some(View { output: Output::Generated(..), window, .. }) = &self.view else { return };
        let Some(rate) = window.current_monitor().and_then(|m| m.refresh_rate_millihertz()).filter(|r| *r > 0) else { return };
        let now = Instant::now();
        self.due = (self.due + Duration::from_secs_f64(2000.0 / rate as f64)).max(now);
        std::thread::sleep(self.due - now);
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
            KeyCode::KeyG => {
                self.generation = match self.generation {
                    None => Some(edu_fsr::Model::Three),
                    Some(edu_fsr::Model::Three) => Some(edu_fsr::Model::Four),
                    Some(edu_fsr::Model::Four) => None,
                };
                self.outdated = Some(Instant::now() - SETTLED);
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

/// How long each step of the test runs, and from when on its pictures are counted
const STEP: Duration = Duration::from_millis(3300);

impl App {
    fn test_step(&mut self, events: &ActiveEventLoop) {
        let (Some(test), Some(view)) = (&mut self.test, &self.view) else { return };
        let started = test.at > 0;
        if started && test.since.elapsed() < STEP {
            return;
        }
        if started {
            let (model, fsr, size) = test.steps[test.at - 1];
            let running = match &view.output {
                Output::Generated(screen, _) => screen.model(),
                _ => None,
            };
            let (drawn, shown) = self.rates;
            let size = size.map_or("full screen".into(), |(w, h)| format!("window {w}x{h}"));
            let wanted = model.map_or("no frame generation", edu_fsr::Model::name);
            let now = view.window.inner_size();
            let line = format!("{wanted}, upscaling {}, {size} (really {}x{})", fsr.name(), now.width, now.height);
            let fault = if let Some(why) = &view.problem {
                Some(format!("does not run: {why}"))
            } else if running != model {
                Some("something else runs".into())
            } else if let Some(why) = &view.scene.fsr_problem {
                Some(format!("no FSR: {why}"))
            } else if drawn < 5.0 {
                Some(format!("only {drawn:.1} pictures a second"))
            } else if model.is_some() && !(1.9..=2.1).contains(&(shown / drawn)) {
                Some(format!("{drawn:.1} drawn and {shown:.1} shown a second: not twice as many"))
            } else {
                None
            };
            match fault {
                Some(why) => {
                    println!("FAIL {line}: {why}");
                    test.faults.push(line);
                }
                None if model.is_some() => println!("PASS {line}: {drawn:.1} drawn, {shown:.1} shown a second"),
                None => println!("PASS {line}: {drawn:.1} a second"),
            }
        }
        let Some(&(model, fsr, size)) = test.steps.get(test.at) else {
            if let Some(stats) = view.gpu.fsr.as_ref().ok().and_then(|l| l.stats()) {
                println!("{stats:?}");
                if stats.present_errors + stats.refusals > 0 {
                    test.faults.push("errors counted by the loader".into());
                }
            }
            if !test.faults.is_empty() {
                self.error = Some(format!("{} of {} steps failed", test.faults.len(), test.steps.len()));
            }
            events.exit();
            return;
        };
        test.at += 1;
        test.since = Instant::now();
        view.window.set_fullscreen(size.is_none().then_some(winit::window::Fullscreen::Borderless(None)));
        if let Some((w, h)) = size {
            let _ = view.window.request_inner_size(winit::dpi::PhysicalSize::new(w, h));
        }
        self.fsr = fsr;
        if self.generation != model {
            self.generation = model;
            self.outdated = Some(Instant::now() - SETTLED);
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
                // wgpu's own output can follow at once.
                let plain = self.view.as_ref().is_some_and(|v| matches!(v.output, Output::Plain(..)));
                self.outdated = Some(if plain { Instant::now() - SETTLED } else { Instant::now() });
            }
            WindowEvent::RedrawRequested => {
                let result = self.draw();
                self.fail(events, result);
                if self.test.is_some() {
                    self.test_step(events);
                }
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
    let mut generation = None;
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
            "--frame-gen" => {
                generation = match value()?.as_str() {
                    "off" => None,
                    "fsr3" => Some(edu_fsr::Model::Three),
                    "fsr4" => Some(edu_fsr::Model::Four),
                    _ => return Err("--frame-gen is off, fsr3 or fsr4".into()),
                }
            }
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
    let test = words.first() == Some(&"window-test");
    let mut projects: Vec<PathBuf> = words[test as usize..].iter().map(PathBuf::from).collect();
    if projects.is_empty() {
        let demo = Path::new("demos/toybox");
        projects.push(if demo.exists() { demo.into() } else { Path::new(env!("CARGO_MANIFEST_DIR")).join(demo) });
    }
    let mut app = App::new(projects, fsr, generation)?;
    if test {
        use edu_fsr::Model::{Four, Three};
        // 3.1.6 alone where the driver cannot do 4.0.2: --frame-gen fsr3
        let four = if generation == Some(Three) { Three } else { Four };
        let steps = vec![
            (None, Fsr::Off, Some((1280, 720))),
            (Some(Three), Fsr::Off, Some((1280, 720))),
            (Some(four), Fsr::Quality, Some((1600, 900))),
            (None, Fsr::Performance, Some((1600, 900))),
            (Some(Three), Fsr::Performance, None),
            (Some(four), Fsr::Balanced, Some((1000, 700))),
        ];
        app.generation = None;
        app.test = Some(Test { steps, at: 0, since: Instant::now(), faults: vec![] });
    }
    EventLoop::new()?.run_app(&mut app)?;
    app.error.map_or(Ok(()), |e| Err(e.into()))
}

fn main() {
    if let Err(error) = run() {
        eprintln!("eduengine: {error}");
        std::process::exit(1);
    }
}
