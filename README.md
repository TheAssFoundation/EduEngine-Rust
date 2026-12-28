# EduEngine for Linux

A port of [EduEngine](https://github.com/ArtemVetik/EduEngine) by ArtemVetik to Rust and native Vulkan. The original is a
C++, DirectX 12 and C# engine for Windows. This one opens the same project folders on Linux, without Wine.

![The toybox demo at the start and after five seconds of physics](docs/toybox.png)

## What works

| Part | State |
|---|---|
| Levels (`.scene`), materials (`.edumat`), models (`.fbx`), textures (`.dds`: DXT1, DXT5, RGBA) | read; levels also changed and saved |
| Lighting, four shadow cascades, sky, tone mapping | the engine's formulas, in one forward pass instead of a deferred one |
| Rigid bodies; box, sphere and capsule colliders | with [rapier](https://rapier.rs) instead of PhysX: the same rules, not the same result to the last digit |
| AMD FSR 4.1.2 and 3.1.6 upscaling, FSR 4.0.2 and 3.1.6 frame generation | optional, see below; the original does not have them |
| MCP server, so that AI models can build levels | new, see below |
| `VariableSizeMemoryAllocator`, `RingBuffer` | ported, compared with the C++ on millions of calls (`./compare.sh`) |

**Not there yet:** C# scripts (so the sample games open and can be looked at, but not played), particles, sound, in-game UI,
the editor, split screen (the first camera gets the whole window), collision callbacks. `eduengine check PROJECT` lists what
a project uses that is not supported.

## Build and run

Needs Rust 1.90 or newer (tested with 1.101), a C compiler and a Vulkan driver.

```sh
cargo build --release
target/release/eduengine                      # the toybox demo
target/release/eduengine path/to/project      # any EduEngine project, for example its SampleProjects
target/release/eduengine new my-level         # a project of your own
target/release/eduengine --help
```

W A S D to fly, hold a mouse button to look, P stops the physics, R starts over, F changes FSR, G changes frame generation, Esc quits.

## Let an AI build levels

`eduengine-mcp FOLDER` is an MCP server on standard input and output. It opens no network port and stays inside FOLDER.

```sh
claude mcp add eduengine -- "$PWD/target/release/eduengine-mcp" ~/my-levels
```

![Nine dominoes that were built and knocked over through the MCP server](docs/mcp-dominoes.png)

This level was made through it, by `tools/mcp-demo.py`.

Its tools: `new_project`, `open_project`, `list_projects`, `get_level`, `get_object`, `add_shape`, `change_object`,
`remove_object`, `play`, `rewind`, `screenshot`, `save`. Keep `eduengine` open on the same project and the window shows every save.

## FSR

AMD ships FSR for Vulkan as Windows libraries. [ffx-vk-linux](https://github.com/TheAssFoundation/ffx-vk-linux) loads them
into native Linux programs. Neither is in this repository. To get both, run `bash Native/prepare.sh` in
[fsr4-unreal-linux](https://github.com/TheAssFoundation/fsr4-unreal-linux), and then:

```sh
export EDU_FSR_DIR=path/to/fsr4-unreal-linux/Plugins/FSR/Binaries/ThirdParty/Linux
target/release/eduengine --fsr quality
```

The window title says which FSR runs. When it cannot run, the title says why, and the picture is drawn at full size.

### Frame generation

`--frame-gen fsr3` or `--frame-gen fsr4` (or G in the window) shows a generated picture between every two drawn ones: on a
144 Hz monitor 72 are drawn and 144 shown. The title counts both. It works with and without upscaling.

- It needs a GPU driver with three spare compute queues. AMD cards have them; Mesa's software Vulkan does not.
- **fsr3** (3.1.6) runs on the normal Mesa driver.
- **fsr4** (4.0.2, the neural network) needs a Mesa with
  [this patch](https://github.com/TheAssFoundation/fsr4-unreal-linux/tree/master/DriverPatches/mesa-radv-r64-sampled). Without
  it the driver would crash, so the engine checks first and refuses.
- The engine draws at half the monitor's rate then, because AMD's code drops generated pictures when more arrive than fit.
- As everywhere, a generated picture has to wait for the next drawn one, so controls react a little later.

`eduengine window-test` tries both models, upscaling, a window and full screen for 20 seconds and counts what reaches the screen.

## Tests

`cargo test --release --workspace` (draws real pictures, so it needs a Vulkan device; Mesa's software one will do).
`tools/vm-test.sh` builds and tests everything in a fresh Arch Linux virtual machine. It passed there on
Mesa's software Vulkan, with FSR 3.1.6. FSR 4.1.2 and frame generation in a window were tested on a Radeon RX 9070 XT, on
Wayland and X11. No other GPU has been tried yet.

Vulkan's validation layer reports errors inside AMD's FSR shaders and libraries, the same ones as for ffx-vk-linux's own test
programs. Once, in one of three runs, it also reported two threads using a queue at the same time while switching frame
generation models; the cause is not known yet.

All `unsafe` code is in `crates/edu-fsr`; the engine itself forbids it.

## Licence

MIT, see [LICENSE](LICENSE): Copyright (c) 2024 ArtemVetik for EduEngine, which this is derived from.
The structures in `crates/edu-fsr/src/abi.rs` follow AMD's FidelityFX SDK headers (MIT, Copyright (c) Advanced Micro Devices, Inc.).
