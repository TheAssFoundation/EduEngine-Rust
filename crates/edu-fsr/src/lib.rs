//! AMD's FSR for wgpu programs on Linux: upscaling (4.1.2 and 3.1.6) and frame generation (4.0.2 and 3.1.6).
//!
//! AMD ships FSR for Vulkan as Windows libraries. [ffx-vk-linux](https://github.com/TheAssFoundation/ffx-vk-linux) loads
//! those into a native Linux program without Wine; this crate drives it. Neither is part of this repository:
//! [`Library::find`] says where they are looked for.
//!
//! The public functions are safe: whatever AMD's code would trust blindly (sizes, formats, usages, which device a texture
//! belongs to) is checked here first.
use ash::vk;
use std::ffi::{CStr, CString, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wgpu::hal::api::Vulkan;

#[doc(hidden)]
pub mod abi;
mod generation;
pub use generation::{Drawn, Generator, Model, Screen, Shown};

#[derive(Debug)]
pub struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn error<T>(text: impl Into<String>) -> Result<T, Error> {
    Err(Error(text.into()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    /// FSR 4.1.2, AMD's neural network
    Four,
    /// FSR 3.1.6, without a network
    Three,
}

impl Version {
    fn id(self) -> u64 {
        match self {
            Self::Four => 0xf5a5_ca1e_0100_1002,
            Self::Three => 0xf5a5_ca1e_00c0_1006,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Four => "FSR 4.1.2",
            Self::Three => "FSR 3.1.6",
        }
    }
}

/// The loader and AMD's library behind it.
pub struct Library {
    create: abi::Create,
    destroy: abi::Destroy,
    query: abi::Query,
    run: abi::Run,
    /// the same type as `run`; missing in loaders without frame generation
    configure: Option<abi::Run>,
    stats: Option<abi::GetStats>,
    /// The file frame generation lacks, if any
    lacks: Option<&'static str>,
    /// Never unloaded: AMD's code may have threads running in it.
    _loader: std::mem::ManuallyDrop<libloading::Library>,
}

impl Library {
    /// Looks in `EDU_FSR_DIR`, `~/.local/share/eduengine/fsr` and where Mesmerize OS keeps them. A folder counts when it
    /// holds `libffx_vk_linux.so`, and AMD's `amd_fidelityfx_upscaler_vk.dll` beside it or in `fsr/` below it.
    pub fn find() -> Result<Arc<Self>, Error> {
        let mut places: Vec<PathBuf> = vec![];
        if let Some(own) = std::env::var_os("EDU_FSR_DIR") {
            places.push(own.into());
        } else {
            places.extend(std::env::var_os("HOME").map(|h| Path::new(&h).join(".local/share/eduengine/fsr")));
            places.push("/usr/lib/cosmic-hdr".into());
        }
        for place in &places {
            let loader = place.join("libffx_vk_linux.so");
            for amd in [place.clone(), place.join("fsr")] {
                if loader.is_file() && amd.join("amd_fidelityfx_upscaler_vk.dll").is_file() {
                    return Self::load(&loader, &amd);
                }
            }
        }
        let places: Vec<_> = places.iter().map(|p| p.display().to_string()).collect();
        error(format!("libffx_vk_linux.so and amd_fidelityfx_upscaler_vk.dll are not in {}", places.join(" or ")))
    }

    fn load(loader: &Path, amd: &Path) -> Result<Arc<Self>, Error> {
        let folder = CString::new(amd.as_os_str().as_encoded_bytes()).map_err(|_| Error("a path with a zero byte".into()))?;
        // SAFETY: the file is the loader the owner of this machine installed; the types are those of its header.
        unsafe {
            let library = libloading::Library::new(loader).map_err(|e| Error(e.to_string()))?;
            fn get<T: Copy>(library: &libloading::Library, name: &str) -> Result<T, Error> {
                // SAFETY: as above
                unsafe { library.get::<T>(name.as_bytes()).map(|f| *f).map_err(|e| Error(e.to_string())) }
            }
            let start: abi::Load = get(&library, "ffxvkLoad")?;
            let why: abi::Error = get(&library, "ffxvkError")?;
            if start(folder.as_ptr()) != 0 {
                let why = why();
                let why = if why.is_null() { "no reason given".into() } else { CStr::from_ptr(why).to_string_lossy() };
                return error(format!("AMD's library did not load: {why}"));
            }
            Ok(Arc::new(Self {
                create: get(&library, "ffxCreateContext")?,
                destroy: get(&library, "ffxDestroyContext")?,
                query: get(&library, "ffxQuery")?,
                run: get(&library, "ffxDispatch")?,
                configure: get(&library, "ffxConfigure").ok(),
                stats: get(&library, "ffxvkGetStats").ok(),
                // The upscaler works without the second one, frame generation does not.
                lacks: ["amd_fidelityfx_framegeneration_vk.dll", "amd_fidelityfx_loader_vk.dll"]
                    .into_iter()
                    .find(|f| !amd.join(f).is_file()),
                _loader: std::mem::ManuallyDrop::new(library),
            }))
        }
    }
}

impl Library {
    /// What the loader counted since the program began, for finding faults: pictures shown, errors showing them, waits that
    /// took too long, and Windows functions AMD's code asked for that the loader does not have.
    pub fn stats(&self) -> Option<abi::Stats> {
        let mut stats = abi::Stats::default();
        // SAFETY: fills in the structure
        self.stats.map(|get| unsafe { get(&mut stats) }).map(|()| stats)
    }
}

/// A Vulkan feature structure this version of ash does not know: `flags` are its booleans.
#[repr(C)]
struct Feature {
    kind: vk::StructureType,
    next: *mut c_void,
    flags: [vk::Bool32; 8],
}

/// A device for everything in this crate
pub struct Opened {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// The queue family with three queues for [`Screen`], if there is one
    pub spare: Option<u32>,
}

/// Opens the device with everything the driver offers switched on, as AMD's shaders need more than wgpu asks for.
pub fn open_device(adapter: &wgpu::Adapter, desc: &wgpu::DeviceDescriptor) -> Result<Opened, Error> {
    // SAFETY: handles are only used while `hal` keeps them alive. The device gets every extension wgpu needs and at least
    // the features it would switch on, because it gets all the driver has.
    unsafe {
        let Some(hal) = adapter.as_hal::<Vulkan>() else { return error("this is not a Vulkan device") };
        let instance = hal.shared_instance().raw_instance();
        let physical = hal.raw_physical_device();
        let offered = instance.enumerate_device_extension_properties(physical).map_err(|e| Error(e.to_string()))?;
        let has = |name: &CStr| offered.iter().any(|e| e.extension_name_as_c_str() == Ok(name));
        let mut extensions = hal.required_device_extensions(desc.required_features);
        // name, structure type
        let wanted = [
            (c"VK_KHR_cooperative_matrix", 1_000_506_000),
            (c"VK_EXT_cooperative_matrix_maintenance1", 1_000_659_000),
            (c"VK_EXT_shader_float8", 1_000_567_000),
            (c"VK_KHR_compute_shader_derivatives", 1_000_201_000),
            (c"VK_EXT_shader_image_atomic_int64", 1_000_234_000),
            (c"VK_AMD_device_coherent_memory", 1_000_229_000),
        ];
        let mut more: Vec<Feature> = vec![];
        for (name, kind) in wanted {
            if has(name) {
                more.push(Feature { kind: vk::StructureType::from_raw(kind), next: std::ptr::null_mut(), flags: [0; 8] });
                if !extensions.contains(&name) {
                    extensions.push(name);
                }
            }
        }
        if has(c"VK_KHR_push_descriptor") && !extensions.contains(&c"VK_KHR_push_descriptor") {
            extensions.push(c"VK_KHR_push_descriptor");
        }
        let mut next: *mut c_void = std::ptr::null_mut();
        for feature in &mut more {
            feature.next = next;
            next = (&raw mut *feature).cast();
        }
        let mut v13 = vk::PhysicalDeviceVulkan13Features { p_next: next, ..Default::default() };
        let mut v12 = vk::PhysicalDeviceVulkan12Features { p_next: (&raw mut v13).cast(), ..Default::default() };
        let mut v11 = vk::PhysicalDeviceVulkan11Features { p_next: (&raw mut v12).cast(), ..Default::default() };
        let mut all = vk::PhysicalDeviceFeatures2 { p_next: (&raw mut v11).cast(), ..Default::default() };
        instance.get_physical_device_features2(physical, &mut all);

        let family = 0;
        let names: Vec<_> = extensions.iter().map(|e| e.as_ptr()).collect();
        let mut queues = vec![vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&[1.0])];
        let spare = instance.get_physical_device_queue_family_properties(physical).iter().enumerate().find_map(|(i, f)| {
            let compute = f.queue_flags.contains(vk::QueueFlags::COMPUTE) && !f.queue_flags.contains(vk::QueueFlags::GRAPHICS);
            (i as u32 != family && compute && f.queue_count >= 3).then_some(i as u32)
        });
        if let Some(spare) = spare {
            queues.push(vk::DeviceQueueCreateInfo::default().queue_family_index(spare).queue_priorities(&[1.0; 3]));
        }
        let mut info = vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_extension_names(&names);
        info.p_next = (&raw const all).cast();
        let device = instance.create_device(physical, &info, None).map_err(|e| Error(format!("vkCreateDevice: {e}")))?;
        let device = match generation::share_queues(hal.shared_instance().entry(), instance, device.handle()) {
            Some(shared) => shared,
            None => return error("vkQueueSubmit is missing"),
        };
        let open = hal
            .device_from_raw(device, None, &extensions, desc.required_features, &desc.required_limits, &desc.memory_hints, family, 0)
            .map_err(|e| Error(e.to_string()))?;
        let (device, queue) = adapter.create_device_from_hal::<Vulkan>(open, desc).map_err(|e| Error(e.to_string()))?;
        Ok(Opened { device, queue, spare })
    }
}

/// To be called once for every texture AMD's code writes to (with RENDER_ATTACHMENT). wgpu does not see those writes: it
/// takes the texture for unused and blackens it before its first use, unless something of its own was drawn into it.
pub fn begin(device: &wgpu::Device, queue: &wgpu::Queue, output: &wgpu::Texture) {
    let view = output.create_view(&Default::default());
    let ops = wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store };
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, depth_slice: None, resolve_target: None, ops })],
        ..Default::default()
    });
    queue.submit([encoder.finish()]);
}

/// One picture's worth of input. Depth runs from 0 (near) to 1 (far).
pub struct Frame<'a> {
    /// Rgba16Float at the render size: linear light, not yet tone mapped
    pub color: &'a wgpu::Texture,
    /// R32Float at the render size
    pub depth: &'a wgpu::Texture,
    /// Rg16Float at the render size: where a pixel was in the last picture minus where it is now, as part of the picture
    pub motion: &'a wgpu::Texture,
    /// Rgba16Float at the display size
    pub output: &'a wgpu::Texture,
    /// What [`Upscaler::jitter`] gave for this picture
    pub jitter: [f32; 2],
    pub milliseconds: f32,
    /// 0 to 1
    pub sharpness: f32,
    /// The camera jumped or the level changed: forget the last pictures.
    pub reset: bool,
    pub near: f32,
    pub far: f32,
    /// vertical, in radians
    pub fov: f32,
}

pub struct Upscaler {
    library: Arc<Library>,
    context: abi::Context,
    device: wgpu::Device,
    render: (u32, u32),
    display: (u32, u32),
    version: Version,
}

// SAFETY: AMD's context is only used through `&mut self`; it is not tied to a thread.
unsafe impl Send for Upscaler {}

impl Upscaler {
    /// `device` must come from [`open_device`].
    pub fn new(
        library: Arc<Library>,
        device: &wgpu::Device,
        version: Version,
        render: (u32, u32),
        display: (u32, u32),
    ) -> Result<Self, Error> {
        let fits = |r: u32, d: u32| r >= 32 && d >= r && d <= r.saturating_mul(4) && d <= 16384;
        if !fits(render.0, display.0) || !fits(render.1, display.1) {
            return error(format!("FSR cannot make {display:?} out of {render:?}"));
        }
        let mut context: abi::Context = std::ptr::null_mut();
        // SAFETY: every structure lives until the call returns, and the device until this object is dropped.
        unsafe {
            let Some(hal) = device.as_hal::<Vulkan>() else { return error("this is not a Vulkan device") };
            let mut api = abi::UpscaleVersion {
                header: abi::Header { kind: abi::UPSCALE_VERSION, next: std::ptr::null_mut() },
                version: abi::API_VERSION,
            };
            let mut which =
                abi::Override { header: abi::Header { kind: abi::OVERRIDE_VERSION, next: &raw mut api.header }, version: version.id() };
            let mut backend = abi::Backend {
                header: abi::Header { kind: abi::BACKEND_VK, next: &raw mut which.header },
                device: hal.raw_device().handle(),
                physical: hal.raw_physical_device(),
                proc_addr: hal.shared_instance().raw_instance().fp_v1_0().get_device_proc_addr,
            };
            let mut create = abi::CreateUpscale {
                header: abi::Header { kind: abi::UPSCALE, next: &raw mut backend.header },
                flags: abi::HIGH_DYNAMIC_RANGE | abi::AUTO_EXPOSURE,
                max_render: abi::Size { width: render.0, height: render.1 },
                max_upscale: abi::Size { width: display.0, height: display.1 },
                message: None,
            };
            let code = (library.create)(&mut context, &raw mut create.header, std::ptr::null());
            if code != 0 || context.is_null() {
                return error(format!("AMD's library has no {} for this GPU (code {code})", version.name()));
            }
        }
        let mut new = Self { library, context, device: device.clone(), render, display, version };
        // AMD's library may answer with another version than the one asked for; that must not pass for the real thing.
        let got = new.provider()?;
        if got != version.id() {
            return error(format!("asked for {} and got another version ({got:#x})", version.name()));
        }
        Ok(new)
    }

    fn provider(&mut self) -> Result<u64, Error> {
        let mut p = abi::Provider {
            header: abi::Header { kind: abi::QUERY_PROVIDER, next: std::ptr::null_mut() },
            version: 0,
            name: std::ptr::null(),
        };
        // SAFETY: the context is alive and `p` is what this query fills in.
        match unsafe { (self.library.query)(&mut self.context, &raw mut p.header) } {
            0 => Ok(p.version),
            code => error(format!("AMD's library does not say its version (code {code})")),
        }
    }

    pub fn version(&self) -> Version {
        self.version
    }

    /// How far to shift picture number `index`, in pixels of the render size.
    pub fn jitter(&mut self, index: u32) -> [f32; 2] {
        let mut phases = 0i32;
        let (mut x, mut y) = (0.0f32, 0.0f32);
        // SAFETY: the context is alive and the pointers are to the variables above.
        unsafe {
            let mut count = abi::Phases {
                header: abi::Header { kind: abi::QUERY_PHASES, next: std::ptr::null_mut() },
                render_width: self.render.0,
                display_width: self.display.0,
                count: &mut phases,
            };
            if (self.library.query)(&mut self.context, &raw mut count.header) != 0 || phases < 1 {
                return [0.0; 2];
            }
            let mut offset = abi::Jitter {
                header: abi::Header { kind: abi::QUERY_JITTER, next: std::ptr::null_mut() },
                index: (index % phases as u32) as i32,
                phases,
                x: &mut x,
                y: &mut y,
            };
            if (self.library.query)(&mut self.context, &raw mut offset.header) != 0 {
                return [0.0; 2];
            }
        }
        [x, y]
    }

    /// Upscales on the GPU after everything submitted to `queue` so far. AMD's commands get command buffers of their own,
    /// because wgpu does not know what state they leave behind.
    pub fn run(&mut self, queue: &wgpu::Queue, frame: &Frame) -> Result<(), Error> {
        use wgpu::{TextureFormat as F, TextureUsages as U, TextureUses as S};
        let check = |name: &str, t: &wgpu::Texture, format: F, usage: U, size: (u32, u32)| {
            let whole = t.mip_level_count() == 1 && t.sample_count() == 1 && t.depth_or_array_layers() == 1;
            if t.format() != format || !t.usage().contains(usage) || (t.width(), t.height()) != size || !whole {
                return error(format!("the {name} texture must be {format:?} of {size:?} for {usage:?}"));
            }
            Ok(())
        };
        check("color", frame.color, F::Rgba16Float, U::TEXTURE_BINDING, self.render)?;
        check("depth", frame.depth, F::R32Float, U::TEXTURE_BINDING, self.render)?;
        check("motion", frame.motion, F::Rg16Float, U::TEXTURE_BINDING, self.render)?;
        check("output", frame.output, F::Rgba16Float, U::STORAGE_BINDING, self.display)?;
        let numbers = [frame.jitter[0], frame.jitter[1], frame.milliseconds, frame.sharpness, frame.near, frame.far, frame.fov];
        if numbers.iter().any(|n| !n.is_finite()) || frame.near <= 0.0 || frame.far <= frame.near {
            return error("a number for FSR makes no sense");
        }
        // wgpu puts the textures into the states AMD's library is told they are in, and it leaves them so.
        let move_to = |texture, state| wgpu::wgt::TextureTransition { texture, selector: None, state };
        let mut ready = self.device.create_command_encoder(&Default::default());
        ready.transition_resources(
            std::iter::empty(),
            [
                move_to(frame.color, S::RESOURCE),
                move_to(frame.depth, S::RESOURCE),
                move_to(frame.motion, S::RESOURCE),
                move_to(frame.output, S::STORAGE_READ_WRITE),
            ]
            .into_iter(),
        );
        // wgpu panics here on a texture of another device.
        let ready = ready.finish();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        // SAFETY: the textures belong to this device; sizes and formats are checked. They stay alive because `ready` holds
        // them and goes to the GPU in the same submission.
        unsafe {
            let resource = |t: &wgpu::Texture, format, output: bool| {
                t.as_hal::<Vulkan>().map(|hal| abi::Resource {
                    handle: hal.raw_handle(),
                    kind: abi::TEXTURE_2D,
                    format,
                    width: t.width(),
                    height: t.height(),
                    depth: 1,
                    mips: 1,
                    flags: 0,
                    usage: if output { abi::USAGE_UAV } else { abi::USAGE_RENDER_TARGET },
                    state: if output { abi::STATE_UNORDERED_ACCESS } else { abi::STATE_COMPUTE_READ },
                })
            };
            let (Some(color), Some(depth), Some(motion), Some(output)) = (
                resource(frame.color, abi::FORMAT_RGBA16F, false),
                resource(frame.depth, abi::FORMAT_R32F, false),
                resource(frame.motion, abi::FORMAT_RG16F, false),
                resource(frame.output, abi::FORMAT_RGBA16F, true),
            ) else {
                return error("a texture is not a Vulkan one");
            };
            let Some(commands) = encoder.as_hal_mut::<Vulkan, _, _>(|e| e.map(|e| e.raw_handle())) else {
                return error("the encoder is not a Vulkan one");
            };
            let (w, h) = self.render;
            let dispatch = abi::Dispatch {
                header: abi::Header { kind: abi::DISPATCH_UPSCALE, next: std::ptr::null_mut() },
                commands,
                color,
                depth,
                motion,
                exposure: abi::Resource::NONE,
                reactive: abi::Resource::NONE,
                transparency: abi::Resource::NONE,
                output,
                jitter: abi::Pair { x: frame.jitter[0], y: frame.jitter[1] },
                motion_scale: abi::Pair { x: w as f32, y: h as f32 },
                render: abi::Size { width: w, height: h },
                upscale: abi::Size { width: self.display.0, height: self.display.1 },
                sharpen: frame.sharpness > 0.0,
                sharpness: frame.sharpness.clamp(0.0, 1.0),
                milliseconds: frame.milliseconds.clamp(0.1, 200.0),
                pre_exposure: 1.0,
                reset: frame.reset,
                near: frame.near,
                far: frame.far,
                fov: frame.fov,
                meters: 1.0,
                flags: 0,
            };
            match (self.library.run)(&mut self.context, &raw const dispatch.header) {
                0 => {}
                code => return error(format!("{} failed (code {code})", self.version.name())),
            }
        }
        queue.submit([ready, encoder.finish()]);
        Ok(())
    }
}

impl Drop for Upscaler {
    fn drop(&mut self) {
        // The GPU may still be working with what the context owns.
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        // SAFETY: the context is alive and nothing uses it any more.
        unsafe { (self.library.destroy)(&mut self.context, std::ptr::null()) };
    }
}
