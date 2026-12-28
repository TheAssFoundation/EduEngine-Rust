//! Shapes, colours and a sky that need no files. Their sizes are those of the engine's own Cube.fbx, Sphere.fbx and so on.
use crate::level::{Mesh, Picture, Result, Vertex};
use glam::{Vec2, Vec3};
use std::f32::consts::{PI, TAU};

pub const SHAPES: [&str; 5] = ["cube", "sphere", "capsule", "cylinder", "plane"];

/// A grid bent into a shape: `at` gives position and normal for u and v from 0 to 1.
fn grid(out: &mut Vec<Vertex>, columns: u32, rows: u32, at: impl Fn(f32, f32) -> (Vec3, Vec3)) {
    let corner = |x: u32, y: u32| {
        let uv = Vec2::new(x as f32 / columns as f32, y as f32 / rows as f32);
        let (p, n) = at(uv.x, uv.y);
        (p, n, uv)
    };
    for y in 0..rows {
        for x in 0..columns {
            let square = [corner(x, y), corner(x + 1, y), corner(x + 1, y + 1), corner(x, y + 1)];
            for mut t in [[square[0], square[1], square[2]], [square[0], square[2], square[3]]] {
                let across = (t[1].0 - t[0].0).cross(t[2].0 - t[0].0);
                if across.length_squared() < 1e-12 {
                    continue;
                }
                // Outward faces run counter-clockwise, as in the models.
                if across.dot(t[0].1 + t[1].1 + t[2].1) < 0.0 {
                    t.swap(1, 2);
                }
                out.extend(t.map(|(p, n, uv)| [p.x, p.y, p.z, n.x, n.y, n.z, uv.x, uv.y]));
            }
        }
    }
}

pub fn mesh(name: &str) -> Result<Mesh> {
    let mut v = vec![];
    match name {
        "cube" => {
            for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                for n in [axis, -axis] {
                    let (a, b) = n.any_orthonormal_pair();
                    grid(&mut v, 1, 1, |x, y| (n * 0.5 + a * (x - 0.5) + b * (y - 0.5), n));
                }
            }
        }
        "plane" => grid(&mut v, 1, 1, |x, y| (Vec3::new(x * 2.0 - 1.0, 0.0, y * 2.0 - 1.0), Vec3::Y)),
        "sphere" => grid(&mut v, 48, 24, |x, y| {
            let ((sx, cx), (sy, cy)) = ((x * TAU).sin_cos(), (y * PI).sin_cos());
            let n = Vec3::new(cx * sy, cy, sx * sy);
            (n, n)
        }),
        // Lies along x, like the engine's.
        "capsule" => grid(&mut v, 48, 25, |x, y| {
            let row = (y * 25.0).round();
            let (angle, middle) = if row <= 12.0 { (row / 24.0 * PI, 0.5) } else { ((row - 1.0) / 24.0 * PI, -0.5) };
            let ((sx, cx), (sy, cy)) = ((x * TAU).sin_cos(), angle.sin_cos());
            let n = Vec3::new(cy, cx * sy, sx * sy);
            (n * 0.5 + Vec3::X * middle, n)
        }),
        "cylinder" => {
            let round = |x: f32| Vec3::new((x * TAU).cos(), 0.0, (x * TAU).sin());
            grid(&mut v, 48, 1, |x, y| (round(x) + Vec3::Y * (y * 2.0 - 1.0), round(x)));
            for n in [Vec3::Y, Vec3::NEG_Y] {
                grid(&mut v, 48, 1, |x, y| (round(x) * y + n, n));
            }
        }
        other => return Err(format!("there is no shape {other}; there are {}", SHAPES.join(", ")).into()),
    }
    Ok(Mesh { vertices: v })
}

/// `#rrggbb` as linear light
pub fn color(text: &str) -> Result<[f32; 3]> {
    let bad = || format!("{text} is not a colour like #ff8800");
    let hex = text.strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii()).ok_or_else(bad)?;
    let number = u32::from_str_radix(hex, 16).map_err(|_| bad())?;
    Ok([16, 8, 0].map(|shift| ((number >> shift & 0xff) as f32 / 255.0).powf(2.2)))
}

pub fn white() -> Picture {
    Picture { format: wgpu::TextureFormat::Rgba8Unorm, width: 1, height: 1, mips: 1, cube: false, data: vec![255; 4] }
}

/// Light and dark squares, two by two, with all smaller sizes.
pub fn checker() -> Picture {
    let mut data = vec![];
    let mips = 7;
    for size in (0..mips).map(|m| 64u32 >> m) {
        for y in 0..size {
            for x in 0..size {
                let light = if size == 1 {
                    200
                } else if (x * 2 / size + y * 2 / size) % 2 == 0 {
                    255
                } else {
                    145
                };
                data.extend([light, light, light, 255]);
            }
        }
    }
    Picture { format: wgpu::TextureFormat::Rgba8Unorm, width: 64, height: 64, mips, cube: false, data }
}

/// A plain day: blue above, pale at the horizon, grey-brown below.
pub fn sky() -> Picture {
    const N: u32 = 64;
    let (up, horizon, down) = (Vec3::new(0.03, 0.14, 0.60), Vec3::new(0.42, 0.66, 1.0), Vec3::new(0.10, 0.12, 0.10));
    let mut data = vec![];
    for face in 0..6 {
        for y in 0..N {
            for x in 0..N {
                let (a, b) = ((x as f32 + 0.5) / N as f32 * 2.0 - 1.0, 1.0 - (y as f32 + 0.5) / N as f32 * 2.0);
                let height = match face {
                    2 => Vec3::new(a, 1.0, b),
                    3 => Vec3::new(a, -1.0, b),
                    _ => Vec3::new(a, b, 1.0),
                }
                .normalize()
                .y;
                let c = if height > 0.0 { horizon.lerp(up, height.powf(0.6)) } else { horizon.lerp(down, (-height * 6.0).min(1.0)) };
                data.extend((c * 255.0).to_array().map(|c| c as u8));
                data.push(255);
            }
        }
    }
    Picture { format: wgpu::TextureFormat::Rgba8Unorm, width: N, height: N, mips: 1, cube: true, data }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_have_the_size_of_the_engines_models() {
        // from the engine's Cube.fbx, Sphere.fbx, Capsule.fbx, Cylinder.fbx and Plane.fbx
        let want =
            [("cube", [0.5; 3]), ("sphere", [1.0; 3]), ("capsule", [1.0, 0.5, 0.5]), ("cylinder", [1.0; 3]), ("plane", [1.0, 0.0, 1.0])];
        for (name, half) in want {
            let m = mesh(name).unwrap();
            assert_eq!(m.vertices.len() % 3, 0);
            for axis in 0..3 {
                let reach = m.vertices.iter().map(|v| v[axis].abs()).fold(0.0, f32::max);
                assert!((reach - half[axis]).abs() < 0.01, "{name} {axis} {reach}");
            }
            for t in m.vertices.as_chunks::<3>().0 {
                let p = |i: usize| Vec3::new(t[i][0], t[i][1], t[i][2]);
                let n = Vec3::new(t[0][3], t[0][4], t[0][5]);
                assert!((n.length() - 1.0).abs() < 1e-3);
                assert!((p(1) - p(0)).cross(p(2) - p(0)).dot(n) > 0.0, "{name} has a face inside out");
            }
        }
    }

    #[test]
    fn colours() {
        assert_eq!(color("#ffffff").unwrap(), [1.0; 3]);
        assert_eq!(color("#ff0000").unwrap(), [1.0, 0.0, 0.0]);
        for bad in ["red", "#fff", "#gggggg", "", "#ääää"] {
            assert!(color(bad).is_err(), "{bad}");
        }
        assert_eq!(checker().data.len(), (0..7).map(|m| (64usize >> m).pow(2) * 4).sum::<usize>());
        assert_eq!(sky().data.len(), 64 * 64 * 6 * 4);
    }
}
