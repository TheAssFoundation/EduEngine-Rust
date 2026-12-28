//! Frame generation: between two drawn pictures AMD's code shows one it made from them.
//!
//! A generated picture has to reach the screen between two others, at the right moment, so AMD's library brings a
//! swapchain of its own with threads of its own. [`Screen`] is that swapchain, on a window that wgpu does not present to
//! at the same time. The way to use it (order of calls, queues, locks) follows the FSR plugin for Unreal in
//! <https://github.com/TheAssFoundation/fsr4-unreal-linux>.
use crate::{Error, Library, abi, error};
use ash::vk;
use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use wgpu::hal::api::Vulkan;

// ---- Queues. Vulkan wants one user at a time per queue, and AMD's threads submit to the program's queue too. So the device
// that open_device makes gets a vkQueueSubmit that takes a lock, and AMD's library is given functions that take it as well.
// These functions get no pointer to anything of ours, hence the statics; `BUSY` sees to it that there is one user.

static LOCKS: [Mutex<()>; 4] = [const { Mutex::new(()) }; 4];
static QUEUES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static BUSY: AtomicBool = AtomicBool::new(false);
static REAL: OnceLock<Real> = OnceLock::new();

struct Real {
    submit: vk::PFN_vkQueueSubmit,
    queue_idle: vk::PFN_vkQueueWaitIdle,
    device_idle: vk::PFN_vkDeviceWaitIdle,
}

fn lock(role: usize) -> MutexGuard<'static, ()> {
    LOCKS[role].lock().unwrap_or_else(|e| e.into_inner())
}

unsafe extern "system" fn submit_locked(queue: vk::Queue, count: u32, infos: *const vk::SubmitInfo<'_>, fence: vk::Fence) -> vk::Result {
    let Some(real) = REAL.get() else { return vk::Result::ERROR_INITIALIZATION_FAILED };
    let _one = lock(0);
    // SAFETY: the caller's arguments, passed on
    unsafe { (real.submit)(queue, count, infos, fence) }
}

unsafe extern "system" fn queue_idle_locked(queue: vk::Queue) -> vk::Result {
    let Some(real) = REAL.get() else { return vk::Result::ERROR_INITIALIZATION_FAILED };
    let _one = lock(0);
    // SAFETY: as above
    unsafe { (real.queue_idle)(queue) }
}

unsafe extern "system" fn device_idle_locked(device: vk::Device) -> vk::Result {
    let Some(real) = REAL.get() else { return vk::Result::ERROR_INITIALIZATION_FAILED };
    let _all = [lock(0), lock(1), lock(2), lock(3)];
    // SAFETY: as above
    unsafe { (real.device_idle)(device) }
}

unsafe extern "C" fn submit_for<const ROLE: usize>(count: u32, infos: *const vk::SubmitInfo<'static>, fence: vk::Fence) -> vk::Result {
    use vk::Handle;
    let Some(real) = REAL.get() else { return vk::Result::ERROR_INITIALIZATION_FAILED };
    let _one = lock(ROLE);
    // SAFETY: AMD's arguments, passed on to the queue it was told this function is for
    unsafe { (real.submit)(vk::Queue::from_raw(QUEUES[ROLE].load(Ordering::Acquire)), count, infos, fence) }
}

/// The same device, with the functions above in place of Vulkan's.
///
/// # Safety
/// `device` belongs to `instance`.
pub(crate) unsafe fn share_queues(entry: &ash::Entry, instance: &ash::Instance, device: vk::Device) -> Option<ash::Device> {
    // SAFETY: the loader returns functions of the type their name says; those from the instance work for every device.
    unsafe {
        let get = |name: &CStr| (entry.static_fn().get_instance_proc_addr)(instance.handle(), name.as_ptr());
        if REAL.get().is_none() {
            let real = Real {
                submit: std::mem::transmute::<unsafe extern "system" fn(), vk::PFN_vkQueueSubmit>(get(c"vkQueueSubmit")?),
                queue_idle: std::mem::transmute::<unsafe extern "system" fn(), vk::PFN_vkQueueWaitIdle>(get(c"vkQueueWaitIdle")?),
                device_idle: std::mem::transmute::<unsafe extern "system" fn(), vk::PFN_vkDeviceWaitIdle>(get(c"vkDeviceWaitIdle")?),
            };
            let _ = REAL.set(real);
        }
        let submit: vk::PFN_vkQueueSubmit = submit_locked;
        let queue_idle: vk::PFN_vkQueueWaitIdle = queue_idle_locked;
        let device_idle: vk::PFN_vkDeviceWaitIdle = device_idle_locked;
        Some(ash::Device::load_with(
            |name| match name.to_bytes() {
                b"vkQueueSubmit" => submit as *const c_void,
                b"vkQueueWaitIdle" => queue_idle as *const c_void,
                b"vkDeviceWaitIdle" => device_idle as *const c_void,
                _ => (instance.fp_v1_0().get_device_proc_addr)(device, name.as_ptr()).map_or(std::ptr::null(), |f| f as *const c_void),
            },
            device,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// 4.0.2, AMD's neural network
    Four,
    /// 3.1.6, without a network
    Three,
}

impl Model {
    pub fn name(self) -> &'static str {
        match self {
            Self::Four => "FSR frame generation 4.0.2",
            Self::Three => "FSR frame generation 3.1.6",
        }
    }

    fn number(self) -> &'static str {
        match self {
            Self::Four => "4.0.2",
            Self::Three => "3.1.6",
        }
    }
}

/// What the frame generation needs to know about a drawn picture. Depth and motion are as for [`crate::Frame`].
#[derive(Clone, Copy)]
pub struct Drawn<'a> {
    pub depth: &'a wgpu::Texture,
    pub motion: &'a wgpu::Texture,
    pub jitter: [f32; 2],
    pub milliseconds: f32,
    pub reset: bool,
    pub near: f32,
    pub far: f32,
    pub fov: f32,
    pub position: [f32; 3],
    pub up: [f32; 3],
    pub right: [f32; 3],
    pub forward: [f32; 3],
}

/// What AMD's threads use. It stays at one address for as long as they may.
struct Shared {
    context: abi::Context,
    run: abi::Run,
    made: AtomicU64,
}

unsafe extern "C" fn generate(what: *mut abi::DispatchGeneration, shared: *mut c_void) -> u32 {
    // SAFETY: `shared` is the `Shared` of the generator that registered this function, which waits for AMD's threads before
    // it goes away. They read the context's address only; the library itself allows this call beside the others.
    unsafe {
        let shared: *mut Shared = shared.cast();
        (*shared).made.fetch_add(1, Ordering::Relaxed);
        ((*shared).run)(&raw mut (*shared).context, what.cast_const().cast())
    }
}

/// Makes pictures between pictures, without showing them.
pub struct Generator {
    library: Arc<Library>,
    device: wgpu::Device,
    /// from Box::into_raw
    shared: *mut Shared,
    display: (u32, u32),
    format: u32,
    model: Model,
    frame: u64,
}

// SAFETY: used through `&mut self` only, and not tied to a thread.
unsafe impl Send for Generator {}

fn code_of(format: wgpu::TextureFormat) -> Result<u32, Error> {
    match format {
        wgpu::TextureFormat::Rgba8Unorm => Ok(abi::FORMAT_RGBA8),
        wgpu::TextureFormat::Bgra8Unorm => Ok(abi::FORMAT_BGRA8),
        other => error(format!("frame generation is not set up for {other:?}")),
    }
}

fn move_to(texture: &wgpu::Texture, state: wgpu::TextureUses) -> wgpu::wgt::TextureTransition<&wgpu::Texture> {
    wgpu::wgt::TextureTransition { texture, selector: None, state }
}

/// # Safety
/// The texture must outlive what is done with the result.
unsafe fn resource(t: &wgpu::Texture, format: u32, output: bool) -> Result<abi::Resource, Error> {
    // SAFETY: only the handle is read
    let Some(hal) = (unsafe { t.as_hal::<Vulkan>() }) else { return error("a texture is not a Vulkan one") };
    Ok(abi::Resource {
        // SAFETY: as above
        handle: unsafe { hal.raw_handle() },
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
}

impl Generator {
    /// `device` must come from [`crate::open_device`]. `format` is that of the finished pictures.
    pub fn new(
        library: Arc<Library>,
        device: &wgpu::Device,
        model: Model,
        display: (u32, u32),
        format: wgpu::TextureFormat,
    ) -> Result<Self, Error> {
        if display.0 < 64 || display.1 < 64 || display.0 > 16384 || display.1 > 16384 {
            return error(format!("no frame generation for a picture of {display:?}"));
        }
        let format = code_of(format)?;
        if let Some(file) = library.lacks {
            return error(format!("{file} is not beside AMD's other libraries"));
        }
        let mut context: abi::Context = std::ptr::null_mut();
        // SAFETY: every structure lives until the call returns, and the device until this object is dropped.
        unsafe {
            let Some(hal) = device.as_hal::<Vulkan>() else { return error("this is not a Vulkan device") };
            let instance = hal.shared_instance().raw_instance();
            if model == Model::Four {
                // Mesa crashes on one of the network's shaders unless it can sample 64-bit textures, and then it says so.
                let p = instance.get_physical_device_format_properties(hal.raw_physical_device(), vk::Format::R64_UINT);
                if !p.optimal_tiling_features.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE) {
                    return error(
                        "FSR frame generation 4.0.2 needs a graphics driver that can read 64-bit textures, or it would crash. \
See DriverPatches in fsr4-unreal-linux; 3.1.6 does without",
                    );
                }
            }
            let about = abi::DeviceContext {
                device: hal.raw_device().handle(),
                physical: hal.raw_physical_device(),
                proc_addr: instance.fp_v1_0().get_device_proc_addr,
            };
            let (mut ids, mut names, mut count) = ([0u64; 16], [std::ptr::null(); 16], 16u64);
            let mut versions = abi::Versions {
                header: abi::Header { kind: abi::QUERY_VERSIONS, next: std::ptr::null_mut() },
                creates: abi::GENERATION,
                device: &about,
                count: &mut count,
                ids: ids.as_mut_ptr(),
                names: names.as_mut_ptr(),
            };
            if (library.query)(std::ptr::null_mut(), &raw mut versions.header) != 0 {
                return error("AMD's library does not list its frame generation versions");
            }
            let id = (0..(count as usize).min(16))
                .find(|i| !names[*i].is_null() && CStr::from_ptr(names[*i]).to_bytes() == model.number().as_bytes())
                .map(|i| ids[i]);
            let Some(id) = id else { return error(format!("AMD's library has no {} for this GPU", model.name())) };

            let mut api = abi::UpscaleVersion {
                header: abi::Header { kind: abi::GENERATION_VERSION, next: std::ptr::null_mut() },
                version: abi::GENERATION_API_VERSION,
            };
            let mut which = abi::Override { header: abi::Header { kind: abi::OVERRIDE_VERSION, next: &raw mut api.header }, version: id };
            let mut backend = abi::Backend {
                header: abi::Header { kind: abi::BACKEND_VK, next: &raw mut which.header },
                device: about.device,
                physical: about.physical,
                proc_addr: about.proc_addr,
            };
            let size = abi::Size { width: display.0, height: display.1 };
            let mut create = abi::CreateGeneration {
                header: abi::Header { kind: abi::GENERATION, next: &raw mut backend.header },
                flags: 0,
                display: size,
                max_render: size,
                format,
            };
            let code = (library.create)(&mut context, &raw mut create.header, std::ptr::null());
            if code != 0 || context.is_null() {
                return error(format!("{} did not start (code {code})", model.name()));
            }
            let shared = Box::into_raw(Box::new(Shared { context, run: library.run, made: AtomicU64::new(0) }));
            let new = Self { library, device: device.clone(), shared, display, format, model, frame: 0 };
            // As with the upscaler: another version than the one asked for must not pass for it.
            let mut p = abi::Provider {
                header: abi::Header { kind: abi::QUERY_PROVIDER, next: std::ptr::null_mut() },
                version: 0,
                name: std::ptr::null(),
            };
            if (new.library.query)(&raw mut (*new.shared).context, &raw mut p.header) != 0 || p.version != id {
                return error(format!("asked for {} and got another version ({:#x})", model.name(), p.version));
            }
            Ok(new)
        }
    }

    pub fn model(&self) -> Model {
        self.model
    }

    /// How many pictures AMD's swapchain has asked for
    fn made(&self) -> u64 {
        // SAFETY: valid until drop
        unsafe { (*self.shared).made.load(Ordering::Relaxed) }
    }

    fn configure(&mut self, swapchain: vk::SwapchainKHR, enabled: bool) -> Result<(), Error> {
        self.frame += 1;
        let shown = swapchain != vk::SwapchainKHR::null();
        let config = abi::Configure {
            header: abi::Header { kind: abi::CONFIGURE_GENERATION, next: std::ptr::null_mut() },
            swapchain,
            present: std::ptr::null(),
            present_user: std::ptr::null_mut(),
            generate: (shown && enabled).then_some(generate as abi::Generate),
            generate_user: self.shared.cast(),
            enabled,
            allow_async: shown,
            without_hud: abi::Resource::NONE,
            flags: if shown { 0 } else { abi::NO_SCREEN },
            only_generated: false,
            area: self.area(),
            frame: self.frame,
        };
        let Some(configure) = self.library.configure else { return error("the loader is too old for frame generation") };
        // SAFETY: the context is alive and the callback's data too, see `Shared`.
        match unsafe { configure(&raw mut (*self.shared).context, &raw const config.header) } {
            0 => Ok(()),
            code => error(format!("{} was not configured (code {code})", self.model.name())),
        }
    }

    fn area(&self) -> abi::Rect {
        abi::Rect { left: 0, top: 0, width: self.display.0 as i32, height: self.display.1 as i32 }
    }

    /// Tells AMD's code about the picture that was just drawn. Comes before showing it or [`Self::between`].
    pub fn prepare(&mut self, queue: &wgpu::Queue, drawn: &Drawn) -> Result<(), Error> {
        self.prepare_for(queue, drawn, vk::SwapchainKHR::null())
    }

    fn prepare_for(&mut self, queue: &wgpu::Queue, drawn: &Drawn, swapchain: vk::SwapchainKHR) -> Result<(), Error> {
        use wgpu::{TextureFormat as F, TextureUsages as U, TextureUses as S};
        let (w, h) = (drawn.depth.width(), drawn.depth.height());
        for (name, t, format) in [("depth", drawn.depth, F::R32Float), ("motion", drawn.motion, F::Rg16Float)] {
            let whole = t.mip_level_count() == 1 && t.sample_count() == 1 && t.depth_or_array_layers() == 1;
            if t.format() != format || !t.usage().contains(U::TEXTURE_BINDING) || (t.width(), t.height()) != (w, h) || !whole {
                return error(format!("the {name} texture must be a {format:?} of {w}x{h} that can be read"));
            }
        }
        if w < 32 || h < 32 || w > self.display.0 || h > self.display.1 {
            return error(format!("{w}x{h} does not fit frame generation for {:?}", self.display));
        }
        let numbers = [drawn.jitter[0], drawn.jitter[1], drawn.milliseconds, drawn.near, drawn.far, drawn.fov];
        let vectors = [drawn.position, drawn.up, drawn.right, drawn.forward];
        if numbers.iter().chain(vectors.iter().flatten()).any(|n| !n.is_finite()) || drawn.near <= 0.0 || drawn.far <= drawn.near {
            return error("a number for frame generation makes no sense");
        }
        self.configure(swapchain, true)?;
        self.record(queue, &[move_to(drawn.depth, S::RESOURCE), move_to(drawn.motion, S::RESOURCE)], |commands, frame| {
            // SAFETY: `record` keeps the textures alive
            let (depth, motion) =
                unsafe { (resource(drawn.depth, abi::FORMAT_R32F, false)?, resource(drawn.motion, abi::FORMAT_RG16F, false)?) };
            Ok(abi::Prepare {
                header: abi::Header { kind: abi::DISPATCH_PREPARE, next: std::ptr::null_mut() },
                frame,
                flags: if swapchain == vk::SwapchainKHR::null() { abi::NO_SCREEN } else { 0 },
                commands,
                render: abi::Size { width: w, height: h },
                jitter: abi::Pair { x: drawn.jitter[0], y: drawn.jitter[1] },
                motion_scale: abi::Pair { x: w as f32, y: h as f32 },
                milliseconds: drawn.milliseconds.clamp(0.1, 200.0),
                reset: drawn.reset,
                near: drawn.near,
                far: drawn.far,
                fov: drawn.fov,
                meters: 1.0,
                depth,
                motion,
                position: drawn.position,
                up: drawn.up,
                right: drawn.right,
                forward: drawn.forward,
            })
        })
    }

    /// Makes the picture between the last one given here and `picture`, into `output`. Both have the display size and the
    /// format of [`Self::new`]. For tests and for looking at single pictures; [`Screen`] does it by itself.
    pub fn between(&mut self, queue: &wgpu::Queue, picture: &wgpu::Texture, output: &wgpu::Texture, reset: bool) -> Result<(), Error> {
        use wgpu::{TextureUsages as U, TextureUses as S};
        for (t, usage) in [(picture, U::TEXTURE_BINDING), (output, U::STORAGE_BINDING)] {
            let whole = t.mip_level_count() == 1 && t.sample_count() == 1 && t.depth_or_array_layers() == 1;
            if code_of(t.format())? != self.format || (t.width(), t.height()) != self.display || !t.usage().contains(usage) || !whole {
                return error("a texture does not fit this frame generation");
            }
        }
        let (area, format) = (self.area(), self.format);
        self.record(queue, &[move_to(picture, S::RESOURCE), move_to(output, S::STORAGE_READ_WRITE)], |commands, frame| {
            // SAFETY: `record` keeps the textures alive
            let (present, made) = unsafe { (resource(picture, format, false)?, resource(output, format, true)?) };
            Ok(abi::DispatchGeneration {
                header: abi::Header { kind: abi::DISPATCH_GENERATION, next: std::ptr::null_mut() },
                commands,
                present,
                outputs: [made, abi::Resource::NONE, abi::Resource::NONE, abi::Resource::NONE],
                count: 1,
                reset,
                transfer: 0,
                luminance: [0.0; 2],
                area,
                frame,
            })
        })
    }

    /// Lets AMD's code record what `fill` describes. `T` is one of its dispatch structures, which begin with a header.
    fn record<T>(
        &mut self,
        queue: &wgpu::Queue,
        states: &[wgpu::wgt::TextureTransition<&wgpu::Texture>],
        fill: impl FnOnce(vk::CommandBuffer, u64) -> Result<T, Error>,
    ) -> Result<(), Error> {
        let mut ready = self.device.create_command_encoder(&Default::default());
        let states = states.iter().map(|s| wgpu::wgt::TextureTransition { texture: s.texture, selector: None, state: s.state });
        ready.transition_resources(std::iter::empty(), states);
        // wgpu panics here on a texture of another device; afterwards `ready` keeps the textures alive.
        let ready = ready.finish();
        let mut encoder = self.device.create_command_encoder(&Default::default());
        // SAFETY: the encoder is open; AMD's code only adds commands to it.
        unsafe {
            let Some(commands) = encoder.as_hal_mut::<Vulkan, _, _>(|e| e.map(|e| e.raw_handle())) else {
                return error("the encoder is not a Vulkan one");
            };
            let what = fill(commands, self.frame)?;
            match (self.library.run)(&raw mut (*self.shared).context, (&raw const what).cast()) {
                0 => {}
                code => return error(format!("{} failed (code {code})", self.model.name())),
            }
        }
        queue.submit([ready, encoder.finish()]);
        Ok(())
    }
}

impl Drop for Generator {
    fn drop(&mut self) {
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        // SAFETY: the GPU is done, and `Screen` has stopped AMD's threads before it drops its generator.
        unsafe {
            (self.library.destroy)(&raw mut (*self.shared).context, std::ptr::null());
            drop(Box::from_raw(self.shared));
        }
    }
}

const SLOTS: usize = 2;

/// One picture on its way
struct Slot {
    commands: vk::CommandBuffer,
    acquired: vk::Semaphore,
    drawn: vk::Semaphore,
    done: vk::Fence,
    /// keeps what the GPU copies from alive
    picture: Option<wgpu::Texture>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    Yes,
    /// The window changed: make a new [`Screen`].
    Outdated,
}

/// A window that shows a generated picture between every two drawn ones.
pub struct Screen {
    library: Arc<Library>,
    device: wgpu::Device,
    generator: Option<Generator>,
    context: abi::Context,
    swapchain: vk::SwapchainKHR,
    functions: abi::ScreenFunctions,
    images: Vec<vk::Image>,
    pool: vk::CommandPool,
    slots: Vec<Slot>,
    next: usize,
    queue: vk::Queue,
    size: (u32, u32),
    format: wgpu::TextureFormat,
    drawn: u64,
    /// Never configured with wgpu; here so that the window's Vulkan surface lives as long as the swapchain on it.
    _surface: wgpu::Surface<'static>,
}

// SAFETY: used through `&mut self` only; AMD's own threads synchronise themselves with it.
unsafe impl Send for Screen {}

fn vulkan<T>(what: &str, result: Result<T, vk::Result>) -> Result<T, Error> {
    result.or_else(|e| error(format!("{what}: {e}")))
}

impl Screen {
    /// `surface` must be new: wgpu never configured it. `spare` is what [`crate::open_device`] gave with the device.
    pub fn new(
        library: Arc<Library>,
        device: &wgpu::Device,
        spare: Option<u32>,
        surface: wgpu::Surface<'static>,
        model: Model,
        size: (u32, u32),
    ) -> Result<Self, Error> {
        use vk::Handle;
        let Some(family) = spare else {
            return error("frame generation needs three compute queues of its own, and this GPU's driver has none");
        };
        if BUSY.swap(true, Ordering::AcqRel) {
            return error("frame generation runs in one window at a time");
        }
        struct Free;
        impl Drop for Free {
            fn drop(&mut self) {
                BUSY.store(false, Ordering::Release);
            }
        }
        // Given back on every early return; after that, by Screen's own Drop.
        let free = Free;
        // SAFETY: handles come from the device and surface given, both kept alive by the new object. Every structure lives until
        // the call it is for returns. What was created before an error is destroyed by Screen's Drop, which skips what is not there.
        unsafe {
            let Some(hal) = device.as_hal::<Vulkan>() else { return error("this is not a Vulkan device") };
            let raw = hal.raw_device();
            let physical = hal.raw_physical_device();
            let shared = hal.shared_instance();
            let window = {
                let Some(s) = surface.as_hal::<Vulkan>() else { return error("the window is not a Vulkan one") };
                if s.raw_native_swapchain().is_some() {
                    return error("wgpu already shows pictures in this window");
                }
                let Some(raw) = s.raw_native_handle() else { return error("the window has no Vulkan surface") };
                raw
            };
            let ask = ash::khr::surface::Instance::new(shared.entry(), shared.raw_instance());
            for f in [family, hal.queue_family_index()] {
                if !vulkan("present support", ask.get_physical_device_surface_support(physical, f, window))? {
                    return error("the queues for frame generation cannot show pictures in this window");
                }
            }
            let caps = vulkan("window", ask.get_physical_device_surface_capabilities(physical, window))?;
            let formats = vulkan("window formats", ask.get_physical_device_surface_formats(physical, window))?;
            let choice = [
                (vk::Format::B8G8R8A8_UNORM, wgpu::TextureFormat::Bgra8Unorm),
                (vk::Format::R8G8B8A8_UNORM, wgpu::TextureFormat::Rgba8Unorm),
            ]
            .into_iter()
            .find(|(v, _)| formats.iter().any(|f| f.format == *v && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR));
            let Some((vk_format, format)) = choice else { return error("the window takes no 8-bit pictures") };
            let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_DST;
            if !caps.supported_usage_flags.contains(usage) {
                return error("pictures cannot be copied into this window");
            }
            // u32::MAX: the window takes the size of its pictures (Wayland)
            let size = if caps.current_extent.width == u32::MAX { size } else { (caps.current_extent.width, caps.current_extent.height) };
            let fits = |v: u32, low: u32, high: u32| v >= low.max(64) && v <= high;
            if !fits(size.0, caps.min_image_extent.width, caps.max_image_extent.width)
                || !fits(size.1, caps.min_image_extent.height, caps.max_image_extent.height)
            {
                return error(format!("no frame generation for a window of {}x{}", size.0, size.1));
            }
            // The network leaves the alpha of its pictures empty: in any other window they would be see-through.
            let alpha = vk::CompositeAlphaFlagsKHR::OPAQUE;
            if !caps.supported_composite_alpha.contains(alpha) {
                return error("this window cannot be opaque");
            }
            let mut images = caps.min_image_count.max(3);
            if caps.max_image_count > 0 {
                images = images.min(caps.max_image_count);
            }

            let generator = Generator::new(library.clone(), device, model, size, format)?;
            let queue = raw.get_device_queue(hal.queue_family_index(), hal.queue_index());
            let mut new = Self {
                library,
                device: device.clone(),
                generator: Some(generator),
                context: std::ptr::null_mut(),
                swapchain: vk::SwapchainKHR::null(),
                functions: abi::ScreenFunctions {
                    header: abi::Header { kind: abi::QUERY_SCREEN_FUNCTIONS, next: std::ptr::null_mut() },
                    create: std::ptr::null(),
                    destroy: None,
                    images: None,
                    acquire: None,
                    present: None,
                    hdr: std::ptr::null(),
                    presents: None,
                },
                images: vec![],
                pool: vk::CommandPool::null(),
                slots: vec![],
                next: 0,
                queue,
                size,
                format,
                drawn: 0,
                _surface: surface,
            };
            // From here on `new` gives the window back.
            std::mem::forget(free);
            let queues = [queue, raw.get_device_queue(family, 0), raw.get_device_queue(family, 1), raw.get_device_queue(family, 2)];
            for (kept, q) in QUEUES.iter().zip(queues) {
                kept.store(q.as_raw(), Ordering::Release);
            }
            let mut version = abi::UpscaleVersion {
                header: abi::Header { kind: abi::SCREEN_VERSION, next: std::ptr::null_mut() },
                version: abi::SCREEN_API_VERSION,
            };
            let info = vk::SwapchainCreateInfoKHR::default()
                .surface(window)
                .min_image_count(images)
                .image_format(vk_format)
                .image_color_space(vk::ColorSpaceKHR::SRGB_NONLINEAR)
                .image_extent(vk::Extent2D { width: size.0, height: size.1 })
                .image_array_layers(1)
                .image_usage(usage)
                .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
                .pre_transform(caps.current_transform)
                .composite_alpha(alpha)
                .present_mode(vk::PresentModeKHR::FIFO)
                .clipped(true);
            let about = |role: usize, family, submit| abi::QueueInfo { queue: queues[role], family, submit };
            let mut create = abi::CreateScreen {
                header: abi::Header { kind: abi::SCREEN, next: &raw mut version.header },
                physical,
                device: raw.handle(),
                swapchain: &mut new.swapchain,
                allocator: std::ptr::null(),
                info,
                game: about(0, hal.queue_family_index(), submit_for::<0>),
                compute: about(1, family, submit_for::<1>),
                present: about(2, family, submit_for::<2>),
                acquire: about(3, family, submit_for::<3>),
            };
            let code = (new.library.create)(&mut new.context, &raw mut create.header, std::ptr::null());
            if code != 0 || new.context.is_null() {
                return error(format!("AMD's frame generation swapchain did not start (code {code})"));
            }
            if (new.library.query)(&mut new.context, &raw mut new.functions.header) != 0 {
                return error("AMD's frame generation swapchain does not give its functions");
            }
            let Some(list) = new.functions.images else { return error("AMD's swapchain has no images") };
            let mut count = 0;
            vulkan("swapchain images", list(raw.handle(), new.swapchain, &mut count, std::ptr::null_mut()).result())?;
            new.images = vec![vk::Image::null(); count as usize];
            vulkan("swapchain images", list(raw.handle(), new.swapchain, &mut count, new.images.as_mut_ptr()).result())?;
            new.images.truncate(count as usize);

            let info = vk::CommandPoolCreateInfo::default()
                .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                .queue_family_index(hal.queue_family_index());
            new.pool = vulkan("command pool", raw.create_command_pool(&info, None))?;
            let info = vk::CommandBufferAllocateInfo::default().command_pool(new.pool).command_buffer_count(SLOTS as u32);
            for commands in vulkan("command buffers", raw.allocate_command_buffers(&info))? {
                let mut slot = Slot {
                    commands,
                    acquired: vk::Semaphore::null(),
                    drawn: vk::Semaphore::null(),
                    done: vk::Fence::null(),
                    picture: None,
                };
                let made = (|| {
                    slot.acquired = raw.create_semaphore(&Default::default(), None)?;
                    slot.drawn = raw.create_semaphore(&Default::default(), None)?;
                    slot.done = raw.create_fence(&vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED), None)?;
                    Ok(())
                })();
                new.slots.push(slot);
                vulkan("semaphores", made)?;
            }
            drop(hal);
            Ok(new)
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// The format [`Self::show`] wants its pictures in
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    pub fn model(&self) -> Option<Model> {
        self.generator.as_ref().map(Generator::model)
    }

    /// Pictures given to [`Self::show`], pictures AMD's code made, and pictures that reached the window
    pub fn counts(&self) -> (u64, u64, u64) {
        // SAFETY: the swapchain is alive
        let shown = self.functions.presents.map_or(0, |f| unsafe { f(self.swapchain) });
        (self.drawn, self.generator.as_ref().map_or(0, Generator::made), shown)
    }

    /// Shows `picture` (of [`Self::size`] and [`Self::format`], with COPY_SRC), and before it one between it and the last.
    pub fn show(&mut self, queue: &wgpu::Queue, picture: &wgpu::Texture, drawn: &Drawn) -> Result<Shown, Error> {
        if (picture.width(), picture.height()) != self.size
            || picture.format() != self.format
            || !picture.usage().contains(wgpu::TextureUsages::COPY_SRC)
            || (picture.mip_level_count(), picture.sample_count(), picture.depth_or_array_layers()) != (1, 1, 1)
        {
            return error("the picture does not fit the window");
        }
        let (Some(acquire), Some(present), Some(generator)) = (self.functions.acquire, self.functions.present, &mut self.generator) else {
            return error("AMD's swapchain lacks a function");
        };
        // SAFETY: handles are this object's own and alive. The slot's fence says that the GPU is done with what is reused.
        unsafe {
            let Some(hal) = self.device.as_hal::<Vulkan>() else { return error("this is not a Vulkan device") };
            let raw = hal.raw_device().clone();
            drop(hal);
            let slot = &mut self.slots[self.next];
            vulkan("waiting for the GPU", raw.wait_for_fences(&[slot.done], true, 5_000_000_000))?;
            slot.picture = None;
            let mut index = 0;
            match acquire(raw.handle(), self.swapchain, 5_000_000_000, slot.acquired, vk::Fence::null(), &mut index) {
                vk::Result::SUCCESS | vk::Result::SUBOPTIMAL_KHR => {}
                vk::Result::ERROR_OUT_OF_DATE_KHR => return Ok(Shown::Outdated),
                e => return error(format!("next picture: {e}")),
            }
            let Some(&image) = self.images.get(index as usize) else { return error("AMD's swapchain gave an unknown image") };
            // AMD's order: configure, prepare, present
            generator.prepare_for(queue, drawn, self.swapchain)?;
            let mut ready = self.device.create_command_encoder(&Default::default());
            ready.transition_resources(std::iter::empty(), std::iter::once(move_to(picture, wgpu::TextureUses::COPY_SRC)));
            queue.submit([ready.finish()]);
            let Some(source) = picture.as_hal::<Vulkan>().map(|t| t.raw_handle()) else { return error("not a Vulkan picture") };

            let whole = vk::ImageSubresourceRange {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                level_count: 1,
                layer_count: 1,
                ..Default::default()
            };
            let turn = |from, to, before, after| {
                vk::ImageMemoryBarrier::default()
                    .image(image)
                    .old_layout(from)
                    .new_layout(to)
                    .src_access_mask(before)
                    .dst_access_mask(after)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .subresource_range(whole)
            };
            let (write, none) = (vk::AccessFlags::TRANSFER_WRITE, vk::AccessFlags::empty());
            let (copy, all) = (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::ALL_COMMANDS);
            let into = vk::ImageLayout::TRANSFER_DST_OPTIMAL;
            let layer = vk::ImageSubresourceLayers { aspect_mask: vk::ImageAspectFlags::COLOR, layer_count: 1, ..Default::default() };
            let region = vk::ImageCopy {
                src_subresource: layer,
                dst_subresource: layer,
                extent: vk::Extent3D { width: self.size.0, height: self.size.1, depth: 1 },
                ..Default::default()
            };
            let c = slot.commands;
            let begin = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            vulkan("commands", raw.begin_command_buffer(c, &begin))?;
            raw.cmd_pipeline_barrier(
                c,
                copy,
                copy,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[turn(vk::ImageLayout::UNDEFINED, into, none, write)],
            );
            raw.cmd_copy_image(c, source, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, image, into, &[region]);
            let shown = turn(into, vk::ImageLayout::PRESENT_SRC_KHR, write, vk::AccessFlags::MEMORY_READ);
            raw.cmd_pipeline_barrier(c, copy, all, vk::DependencyFlags::empty(), &[], &[], &[shown]);
            vulkan("commands", raw.end_command_buffer(c))?;

            vulkan("fence", raw.reset_fences(&[slot.done]))?;
            slot.picture = Some(picture.clone());
            let (wait, stage, commands, signal) = ([slot.acquired], [copy], [c], [slot.drawn]);
            let info = vk::SubmitInfo::default()
                .wait_semaphores(&wait)
                .wait_dst_stage_mask(&stage)
                .command_buffers(&commands)
                .signal_semaphores(&signal);
            // through the locked vkQueueSubmit, as this device came from open_device
            vulkan("copying the picture", raw.queue_submit(self.queue, &[info], slot.done))?;
            let (chains, indices) = ([self.swapchain], [index]);
            let info = vk::PresentInfoKHR::default().wait_semaphores(&signal).swapchains(&chains).image_indices(&indices);
            self.next = (self.next + 1) % SLOTS;
            match present(self.queue, &info) {
                vk::Result::SUCCESS | vk::Result::SUBOPTIMAL_KHR => {}
                vk::Result::ERROR_OUT_OF_DATE_KHR => return Ok(Shown::Outdated),
                e => return error(format!("showing the picture: {e}")),
            }
        }
        self.drawn += 1;
        Ok(Shown::Yes)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        // The order of AMD's sample and the Unreal plugin: generation off, or the swapchain waits for a next picture; the
        // queued pictures; then generator, swapchain context, swapchain.
        if let (Some(g), false) = (&mut self.generator, self.context.is_null()) {
            let _ = g.configure(self.swapchain, false);
        }
        // SAFETY: everything destroyed here is this object's own, and the GPU and AMD's threads are done with it.
        unsafe {
            if !self.context.is_null() {
                let wait = abi::Header { kind: abi::WAIT_FOR_PRESENTS, next: std::ptr::null_mut() };
                (self.library.run)(&mut self.context, &wait);
            }
            let raw = self.device.as_hal::<Vulkan>().map(|hal| hal.raw_device().clone());
            if let Some(raw) = &raw {
                let _ = raw.device_wait_idle();
            }
            self.generator = None;
            if !self.context.is_null() {
                (self.library.destroy)(&mut self.context, std::ptr::null());
                if let (Some(raw), Some(destroy)) = (&raw, self.functions.destroy) {
                    destroy(raw.handle(), self.swapchain, std::ptr::null(), std::ptr::null_mut());
                }
            }
            if let Some(raw) = &raw {
                for slot in &self.slots {
                    raw.destroy_semaphore(slot.acquired, None);
                    raw.destroy_semaphore(slot.drawn, None);
                    raw.destroy_fence(slot.done, None);
                }
                raw.destroy_command_pool(self.pool, None);
            }
        }
        BUSY.store(false, Ordering::Release);
    }
}
