//! Draws for real. Needs a Vulkan device (a software one will do); the FSR test also needs AMD's library.
use eduengine::level::{Edit, Level, Project};
use eduengine::render::{self, Eye, Fsr, Offscreen};
use glam::Vec3;

const SIZE: (u32, u32) = (640, 360);

fn level() -> Level {
    let mut p = Project::new(std::path::Path::new("/nonexistent")).unwrap();
    let mut add = |shape: &str, at: [f32; 3], scale: [f32; 3], color: &str, checker| {
        let edit = Edit {
            position: Some(at.into()),
            scale: Some(scale.into()),
            color: Some(color.into()),
            checker: Some(checker),
            ..Default::default()
        };
        p.add_shape(shape, None, &edit).unwrap();
    };
    add("cube", [0.0, -0.5, 0.0], [30.0, 1.0, 30.0], "#6f8f5f", false);
    add("cube", [0.0, 1.0, 0.0], [2.0; 3], "#ff0000", false);
    for i in 0..8 {
        add("sphere", [i as f32 * 2.0 - 7.0, 1.0, 5.0], [0.8; 3], "#2244ff", true);
    }
    p.level().unwrap()
}

fn at(pixels: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * SIZE.0 + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2]]
}

/// Mean squared difference of the colours, as decibels: higher is closer. Alpha does not count, a window does not show it
/// (and FSR frame generation 4 leaves it empty).
fn likeness(a: &[u8], b: &[u8]) -> f64 {
    let colours = a.iter().zip(b).enumerate().filter(|(i, _)| i % 4 != 3);
    let sum: f64 = colours.map(|(_, (a, b))| (*a as f64 - *b as f64).powi(2)).sum();
    10.0 * (255.0f64.powi(2) / (sum / (a.len() / 4 * 3) as f64).max(1e-9)).log10()
}

#[test]
fn a_red_cube_is_red_and_has_a_shadow() {
    let level = level();
    let mut screen = Offscreen::new(&level).unwrap();
    let eye = Eye::look_at(Vec3::new(0.0, 4.0, -10.0), Vec3::new(0.0, 1.0, 0.0));
    let (p, _) = screen.picture(&level, |_| eye, SIZE, Fsr::Off, 1).unwrap();
    let [r, g, b] = at(&p, SIZE.0 / 2, SIZE.1 / 2);
    assert!(r > 80 && r > g * 2 && r > b * 2, "{r} {g} {b}");
    let [_, _, top] = at(&p, 5, 5);
    let [red, _, _] = at(&p, 5, 5);
    assert!(top > red, "the sky is not blue");
    // From above: the floor is the green part, and the cube keeps the sun from some of it.
    let above = Eye::look_at(Vec3::new(0.0, 14.0, -1.0), Vec3::ZERO);
    let (top, _) = screen.picture(&level, |_| above, SIZE, Fsr::Off, 1).unwrap();
    let floor: Vec<u32> = (0..SIZE.0 * SIZE.1)
        .map(|i| at(&top, i % SIZE.0, i / SIZE.0))
        .filter(|[r, g, b]| g > r && g > b)
        .map(|c| c.iter().map(|c| *c as u32).sum())
        .collect();
    let (light, dark) = (*floor.iter().max().unwrap(), *floor.iter().min().unwrap());
    assert!(light > dark * 5 / 4, "no shadow on the floor: {light} and {dark}");
    let (again, _) = screen.picture(&level, |_| eye, SIZE, Fsr::Off, 3).unwrap();
    assert!(p == again, "the same view gives another picture");
}

#[test]
fn fsr_keeps_a_moving_picture_sharp() {
    let level = level();
    let mut screen = Offscreen::new(&level).unwrap();
    if let Err(why) = &screen.gpu.fsr {
        eprintln!("NOT CHECKED: {why}");
        return;
    }
    // Sideways, many pixels a picture; the 40th is compared.
    let speed = 0.15;
    let eye = |i: u32| {
        let x = (i as f32 - 39.0) * speed;
        Eye::look_at(Vec3::new(x, 4.0, -10.0), Vec3::new(x, 1.0, 0.0))
    };
    let (want, _) = screen.picture(&level, |_| eye(39), SIZE, Fsr::Off, 1).unwrap();
    let (moving, _) = screen.picture(&level, eye, SIZE, Fsr::Quality, 40).unwrap();
    assert_eq!(screen.scene.fsr_problem, None);
    let (still, _) = screen.picture(&level, |_| eye(39), SIZE, Fsr::Quality, 40).unwrap();
    let (first, _) = Offscreen::new(&level).unwrap().picture(&level, |_| eye(39), SIZE, Fsr::Quality, 1).unwrap();
    assert!(likeness(&first, &want) > 25.0, "the very first picture is wrong: {:.1} dB", likeness(&first, &want));
    let (one_off, _) = screen.picture(&level, |_| eye(38), SIZE, Fsr::Off, 1).unwrap();
    let (moving, still, one_off) = (likeness(&moving, &want), likeness(&still, &want), likeness(&one_off, &want));
    println!("likeness to the full picture: moving {moving:.1} dB, standing still {still:.1} dB; the picture before it {one_off:.1} dB");
    assert!(moving > still - 2.2 && moving > one_off + 3.0, "moving {moving:.1}, still {still:.1}, one picture late {one_off:.1}");
}

/// Pictures 0, 2, 4 ... are drawn and AMD's code makes the odd ones; the last odd one is compared with the real one.
fn made_against_real(model: edu_fsr::Model, fsr: Fsr) -> Result<(f64, f64), String> {
    let level = level();
    let mut screen = Offscreen::new(&level).unwrap();
    let library = screen.gpu.fsr.clone()?;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut generator = edu_fsr::Generator::new(library, &screen.gpu.device, model, SIZE, format).map_err(|e| e.to_string())?;
    assert_eq!(generator.model(), model);
    let eye = |i: u32| {
        let x = (i as f32 - 20.0) * 0.15;
        Eye::look_at(Vec3::new(x, 4.0, -10.0), Vec3::new(x, 1.0, 0.0))
    };
    let texture = |usage| {
        screen.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: SIZE.0, height: SIZE.1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    };
    use wgpu::TextureUsages as U;
    let (drawn, made) = (
        texture(U::RENDER_ATTACHMENT | U::TEXTURE_BINDING | U::COPY_SRC),
        texture(U::STORAGE_BINDING | U::RENDER_ATTACHMENT | U::COPY_SRC),
    );
    edu_fsr::begin(&screen.gpu.device, &screen.gpu.queue, &made);
    let view = drawn.create_view(&Default::default());
    let mut before = vec![];
    for i in (0..=20).step_by(2) {
        before = render::read(&screen.gpu, &drawn).unwrap();
        screen.scene.draw(&screen.gpu, &level, eye(i), &view, SIZE, fsr, 33.3).unwrap();
        assert_eq!(screen.scene.fsr_problem, None);
        generator.prepare(&screen.gpu.queue, &screen.scene.drawn().unwrap()).unwrap();
        generator.between(&screen.gpu.queue, &drawn, &made, i == 0).unwrap();
    }
    let made = render::read(&screen.gpu, &made).unwrap();
    let (real, _) = screen.picture(&level, |_| eye(19), SIZE, Fsr::Off, 1).unwrap();
    if let Some(folder) = std::env::var_os("KEEP_PICTURES") {
        let folder = std::path::PathBuf::from(folder);
        let kind = if model == edu_fsr::Model::Four { "4" } else { "3" };
        for (name, p) in [("made", &made), ("real", &real), ("before", &before)] {
            std::fs::write(folder.join(format!("{kind}-{}-{name}.png", fsr.name())), render::png(p, SIZE).unwrap()).unwrap();
        }
    }
    Ok((likeness(&made, &real), likeness(&before, &real)))
}

#[test]
fn a_generated_picture_is_the_one_in_between() {
    for model in [edu_fsr::Model::Three, edu_fsr::Model::Four] {
        for fsr in [Fsr::Off, Fsr::Quality] {
            match made_against_real(model, fsr) {
                Err(why) => eprintln!("NOT CHECKED, {} with upscaling {}: {why}", model.name(), fsr.name()),
                Ok((made, repeated)) => {
                    println!(
                        "{}, upscaling {}: likeness {made:.1} dB, repeating the last picture instead {repeated:.1} dB",
                        model.name(),
                        fsr.name()
                    );
                    assert!(made > repeated + 5.0, "{made:.1} against {repeated:.1}");
                }
            }
        }
    }
}
