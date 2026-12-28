//! The parts of AMD's FidelityFX API this crate uses, laid out as in its C headers (FidelityFX SDK 2.4.0, MIT licence).
//! `tests/layout.rs` compares every size and offset with those headers.
use ash::vk;
use std::ffi::{c_char, c_int, c_void};

pub const UPSCALE: u64 = 0x0001_0000;
pub const DISPATCH_UPSCALE: u64 = 0x0001_0001;
pub const QUERY_PHASES: u64 = 0x0001_0004;
pub const QUERY_JITTER: u64 = 0x0001_0005;
pub const UPSCALE_VERSION: u64 = 0x0001_000b;
pub const BACKEND_VK: u64 = 0x0100_0003;
pub const OVERRIDE_VERSION: u64 = 5;
pub const QUERY_PROVIDER: u64 = 6;
/// 4.1.2, the version of the headers above
pub const API_VERSION: u32 = (4 << 22) | (1 << 12) | 2;

pub const HIGH_DYNAMIC_RANGE: u32 = 1;
pub const AUTO_EXPOSURE: u32 = 1 << 5;

pub const STATE_UNORDERED_ACCESS: u32 = 1 << 1;
pub const STATE_COMPUTE_READ: u32 = 1 << 2;
pub const USAGE_RENDER_TARGET: u32 = 1;
pub const USAGE_UAV: u32 = 1 << 1;
pub const TEXTURE_2D: u32 = 2;
pub const FORMAT_RGBA16F: u32 = 4;
pub const FORMAT_RG16F: u32 = 18;
pub const FORMAT_R32F: u32 = 28;

#[repr(C)]
pub struct Header {
    pub kind: u64,
    pub next: *mut Header,
}

#[repr(C)]
pub struct UpscaleVersion {
    pub header: Header,
    pub version: u32,
}

#[repr(C)]
pub struct Override {
    pub header: Header,
    pub version: u64,
}

#[repr(C)]
pub struct Provider {
    pub header: Header,
    pub version: u64,
    pub name: *const c_char,
}

#[repr(C)]
pub struct Backend {
    pub header: Header,
    pub device: vk::Device,
    pub physical: vk::PhysicalDevice,
    pub proc_addr: vk::PFN_vkGetDeviceProcAddr,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Pair {
    pub x: f32,
    pub y: f32,
}

#[repr(C)]
pub struct CreateUpscale {
    pub header: Header,
    pub flags: u32,
    pub max_render: Size,
    pub max_upscale: Size,
    pub message: Option<unsafe extern "C" fn(u32, *const u32)>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Resource {
    pub handle: vk::Image,
    pub kind: u32,
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub mips: u32,
    pub flags: u32,
    pub usage: u32,
    pub state: u32,
}

impl Resource {
    pub const NONE: Self =
        Self { handle: vk::Image::null(), kind: 0, format: 0, width: 0, height: 0, depth: 0, mips: 0, flags: 0, usage: 0, state: 0 };
}

#[repr(C)]
pub struct Dispatch {
    pub header: Header,
    pub commands: vk::CommandBuffer,
    pub color: Resource,
    pub depth: Resource,
    pub motion: Resource,
    pub exposure: Resource,
    pub reactive: Resource,
    pub transparency: Resource,
    pub output: Resource,
    pub jitter: Pair,
    pub motion_scale: Pair,
    pub render: Size,
    pub upscale: Size,
    pub sharpen: bool,
    pub sharpness: f32,
    pub milliseconds: f32,
    pub pre_exposure: f32,
    pub reset: bool,
    pub near: f32,
    pub far: f32,
    pub fov: f32,
    pub meters: f32,
    pub flags: u32,
}

#[repr(C)]
pub struct Phases {
    pub header: Header,
    pub render_width: u32,
    pub display_width: u32,
    pub count: *mut i32,
}

#[repr(C)]
pub struct Jitter {
    pub header: Header,
    pub index: i32,
    pub phases: i32,
    pub x: *mut f32,
    pub y: *mut f32,
}

pub type Context = *mut c_void;
pub type Load = unsafe extern "C" fn(*const c_char) -> c_int;
pub type Error = unsafe extern "C" fn() -> *const c_char;
pub type Create = unsafe extern "C" fn(*mut Context, *mut Header, *const c_void) -> u32;
pub type Destroy = unsafe extern "C" fn(*mut Context, *const c_void) -> u32;
pub type Query = unsafe extern "C" fn(*mut Context, *mut Header) -> u32;
pub type Run = unsafe extern "C" fn(*mut Context, *const Header) -> u32;

// ---- frame generation

pub const QUERY_VERSIONS: u64 = 4;
pub const GENERATION: u64 = 0x0002_0001;
pub const CONFIGURE_GENERATION: u64 = 0x0002_0002;
pub const DISPATCH_GENERATION: u64 = 0x0002_0003;
pub const DISPATCH_PREPARE: u64 = 0x0002_000c;
pub const GENERATION_VERSION: u64 = 0x0002_000e;
pub const SCREEN: u64 = 0x0004_0001;
pub const QUERY_SCREEN_FUNCTIONS: u64 = 0x0004_0005;
pub const WAIT_FOR_PRESENTS: u64 = 0x0004_0007;
pub const SCREEN_VERSION: u64 = 0x0004_000a;
/// 4.0.2 and 4.0.0, the versions of the headers
pub const GENERATION_API_VERSION: u32 = (4 << 22) | 2;
pub const SCREEN_API_VERSION: u32 = 4 << 22;
/// generate without a swapchain
pub const NO_SCREEN: u32 = 1 << 3;
pub const FORMAT_RGBA8: u32 = 10;
pub const FORMAT_BGRA8: u32 = 14;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

/// `VkDeviceContext`, which the version query points to
#[repr(C)]
pub struct DeviceContext {
    pub device: vk::Device,
    pub physical: vk::PhysicalDevice,
    pub proc_addr: vk::PFN_vkGetDeviceProcAddr,
}

#[repr(C)]
pub struct Versions {
    pub header: Header,
    pub creates: u64,
    pub device: *const DeviceContext,
    pub count: *mut u64,
    pub ids: *mut u64,
    pub names: *mut *const c_char,
}

#[repr(C)]
pub struct CreateGeneration {
    pub header: Header,
    pub flags: u32,
    pub display: Size,
    pub max_render: Size,
    pub format: u32,
}

pub type Generate = unsafe extern "C" fn(*mut DispatchGeneration, *mut c_void) -> u32;

#[repr(C)]
pub struct Configure {
    pub header: Header,
    pub swapchain: vk::SwapchainKHR,
    pub present: *const c_void,
    pub present_user: *mut c_void,
    pub generate: Option<Generate>,
    pub generate_user: *mut c_void,
    pub enabled: bool,
    pub allow_async: bool,
    pub without_hud: Resource,
    pub flags: u32,
    pub only_generated: bool,
    pub area: Rect,
    pub frame: u64,
}

#[repr(C)]
pub struct DispatchGeneration {
    pub header: Header,
    pub commands: vk::CommandBuffer,
    pub present: Resource,
    pub outputs: [Resource; 4],
    pub count: u32,
    pub reset: bool,
    pub transfer: u32,
    pub luminance: [f32; 2],
    pub area: Rect,
    pub frame: u64,
}

#[repr(C)]
pub struct Prepare {
    pub header: Header,
    pub frame: u64,
    pub flags: u32,
    pub commands: vk::CommandBuffer,
    pub render: Size,
    pub jitter: Pair,
    pub motion_scale: Pair,
    pub milliseconds: f32,
    pub reset: bool,
    pub near: f32,
    pub far: f32,
    pub fov: f32,
    pub meters: f32,
    pub depth: Resource,
    pub motion: Resource,
    pub position: [f32; 3],
    pub up: [f32; 3],
    pub right: [f32; 3],
    pub forward: [f32; 3],
}

pub type Submit = unsafe extern "C" fn(u32, *const vk::SubmitInfo<'static>, vk::Fence) -> vk::Result;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct QueueInfo {
    pub queue: vk::Queue,
    pub family: u32,
    pub submit: Submit,
}

#[repr(C)]
pub struct CreateScreen {
    pub header: Header,
    pub physical: vk::PhysicalDevice,
    pub device: vk::Device,
    pub swapchain: *mut vk::SwapchainKHR,
    pub allocator: *const c_void,
    pub info: vk::SwapchainCreateInfoKHR<'static>,
    pub game: QueueInfo,
    pub compute: QueueInfo,
    pub present: QueueInfo,
    pub acquire: QueueInfo,
}

#[repr(C)]
pub struct ScreenFunctions {
    pub header: Header,
    pub create: *const c_void,
    pub destroy: Option<unsafe extern "C" fn(vk::Device, vk::SwapchainKHR, *const c_void, *mut c_void)>,
    pub images: Option<vk::PFN_vkGetSwapchainImagesKHR>,
    pub acquire: Option<vk::PFN_vkAcquireNextImageKHR>,
    pub present: Option<vk::PFN_vkQueuePresentKHR>,
    pub hdr: *const c_void,
    pub presents: Option<unsafe extern "C" fn(vk::SwapchainKHR) -> u64>,
}

/// The loader's own counters
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    pub presents: u64,
    pub present_errors: u64,
    pub waits: u64,
    pub wait_timeouts: u64,
    pub longest_wait_ns: u64,
    pub refusals: u64,
}
pub type GetStats = unsafe extern "C" fn(*mut Stats);
