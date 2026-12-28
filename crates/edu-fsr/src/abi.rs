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
