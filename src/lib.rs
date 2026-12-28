//! EduEngine for Linux: a port of [EduEngine](https://github.com/ArtemVetik/EduEngine) (MIT, Copyright (c) 2024
//! ArtemVetik) to Rust and Vulkan. The only `unsafe` code of this repository is in the `edu-fsr` crate.
#![forbid(unsafe_code)]
pub mod heaps;
pub mod level;
pub mod physics;
pub mod render;
pub mod shapes;
