//! Draws for real. Needs a Vulkan device (a software one will do); the FSR test also needs AMD's library.
use eduengine::level::{Edit, Level, Project};
use eduengine::render::{Eye, Fsr, Offscreen};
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

/// Mean squared difference, as decibels: higher is closer.
fn likeness(a: &[u8], b: &[u8]) -> f64 {
    let sum: f64 = a.iter().zip(b).map(|(a, b)| (*a as f64 - *b as f64).powi(2)).sum();
    10.0 * (255.0f64.powi(2) / (sum / a.len() as f64).max(1e-9)).log10()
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
    let speed = std::env::var("SPEED").map_or(0.15, |s| s.parse().unwrap());
    let eye = |i: u32| {
        let x = (i as f32 - 39.0) * speed;
        Eye::look_at(Vec3::new(x, 4.0, -10.0), Vec3::new(x, 1.0, 0.0))
    };
    let (want, _) = screen.picture(&level, |_| eye(39), SIZE, Fsr::Off, 1).unwrap();
    let (moving, _) = screen.picture(&level, eye, SIZE, Fsr::Quality, 40).unwrap();
    assert_eq!(screen.scene.fsr_problem, None);
    let (still, _) = screen.picture(&level, |_| eye(39), SIZE, Fsr::Quality, 40).unwrap();
    let (one_off, _) = screen.picture(&level, |_| eye(38), SIZE, Fsr::Off, 1).unwrap();
    let (moving, still, one_off) = (likeness(&moving, &want), likeness(&still, &want), likeness(&one_off, &want));
    println!("likeness to the full picture: moving {moving:.1} dB, standing still {still:.1} dB; the picture before it {one_off:.1} dB");
    assert!(moving > still - 2.2 && moving > one_off + 3.0, "moving {moving:.1}, still {still:.1}, one picture late {one_off:.1}");
}
