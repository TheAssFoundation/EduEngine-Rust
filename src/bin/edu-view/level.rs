//! Reads an EduEngine project: its level (`.scene`), materials (`.edumat`), models (`.fbx`) and textures (`.dds`).
use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// position, normal, texture coordinate
pub type Vertex = [f32; 8];

pub struct Mesh {
    pub vertices: Vec<Vertex>,
}

pub struct Object {
    pub mesh: usize,
    pub texture: usize,
    pub world: Mat4,
    pub tex_scale: Vec2,
    pub albedo: Vec4,
    pub fresnel: Vec3,
    pub roughness: f32,
}

pub struct Camera {
    pub position: Vec3,
    pub rotation: Quat,
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    pub sky: Option<PathBuf>,
    pub background: Vec4,
}

pub struct Light {
    /// 0 directional, 1 point, 2 spot
    pub kind: u32,
    pub position: Vec3,
    pub direction: Vec3,
    pub strength: Vec3,
    pub falloff: Vec2,
    pub spot_power: f32,
}

pub struct Level {
    pub meshes: Vec<Mesh>,
    pub textures: Vec<PathBuf>,
    pub objects: Vec<Object>,
    pub camera: Camera,
    pub lights: Vec<Light>,
    /// What the level holds and this viewer does not show yet.
    pub skipped: Vec<(String, usize)>,
}

fn json(path: &Path) -> Result<Value> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(serde_json::from_str(text.trim_start_matches('\u{feff}'))?)
}

fn num(v: &Value, key: &str) -> f32 {
    v[key].as_f64().unwrap_or(0.0) as f32
}

fn vec3(v: &Value) -> Vec3 {
    Vec3::new(num(v, "X"), num(v, "Y"), num(v, "Z"))
}

fn vec4(v: &Value) -> Vec4 {
    vec3(v).extend(num(v, "W"))
}

/// Every asset has a `.meta` file beside it with the id that levels and materials use.
fn assets(dir: &Path, found: &mut HashMap<String, PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            assets(&path, found)?;
        } else if path.extension().is_some_and(|e| e == "meta")
            && let Some(id) = json(&path)?["GUID"].as_str()
        {
            found.insert(id.to_owned(), path.with_extension(""));
        }
    }
    Ok(())
}

/// The first mesh with all node transforms applied, as the engine asks of its importer (assimp).
pub fn mesh(path: &Path) -> Result<Mesh> {
    let axes = ufbx::CoordinateAxes {
        right: ufbx::CoordinateAxis::PositiveX,
        up: ufbx::CoordinateAxis::PositiveY,
        front: ufbx::CoordinateAxis::PositiveZ,
    };
    let options = ufbx::LoadOpts {
        target_axes: axes,
        generate_missing_normals: true,
        ..Default::default()
    };
    let scene = ufbx::load_file(path.to_str().ok_or("path is not text")?, options)
        .map_err(|e| format!("{}: {}", path.display(), e.description))?;
    let mut vertices = vec![];
    // Meshes that share a material become one; the engine shows only the first of those.
    let mut first: Option<u32> = None;
    for node in &scene.nodes {
        let Some(mesh) = &node.mesh else { continue };
        let normals = ufbx::matrix_for_normals(&node.geometry_to_world);
        let mut corners = vec![];
        for (number, face) in mesh.faces.iter().enumerate() {
            let slot = mesh.face_material.get(number).copied().unwrap_or(0) as usize;
            let material = node
                .materials
                .get(slot)
                .map_or(u32::MAX, |m| m.element.element_id);
            if *first.get_or_insert(material) != material {
                continue;
            }
            ufbx::triangulate_face_vec(&mut corners, mesh, *face);
            for &corner in &corners[..(face.num_indices as usize).saturating_sub(2) * 3] {
                let corner = corner as usize;
                let p =
                    ufbx::transform_position(&node.geometry_to_world, mesh.vertex_position[corner]);
                let n = ufbx::transform_direction(&normals, mesh.vertex_normal[corner]);
                let n = Vec3::new(n.x as f32, n.y as f32, n.z as f32).normalize_or_zero();
                let uv = if mesh.vertex_uv.exists {
                    mesh.vertex_uv[corner]
                } else {
                    Default::default()
                };
                vertices.push([
                    p.x as f32,
                    p.y as f32,
                    p.z as f32,
                    n.x,
                    n.y,
                    n.z,
                    uv.x as f32,
                    uv.y as f32,
                ]);
            }
        }
    }
    if vertices.is_empty() {
        return Err(format!("{}: no triangles", path.display()).into());
    }
    Ok(Mesh { vertices })
}

/// The place of `path` in `list`, added when it is new.
fn place(list: &mut Vec<PathBuf>, path: &Path) -> usize {
    list.iter().position(|p| p == path).unwrap_or_else(|| {
        list.push(path.to_owned());
        list.len() - 1
    })
}

pub fn load(project: &Path) -> Result<Level> {
    let mut files = HashMap::new();
    assets(&project.join("Assets"), &mut files)?;
    let file = |id: &Value| -> Result<&PathBuf> {
        let id = id.as_str().ok_or("an asset is not set")?;
        files
            .get(id)
            .ok_or_else(|| format!("asset {id} is missing").into())
    };
    let scene = json(&project.join("Assets/Scenes/MainScene.scene"))?;
    let things = scene["GameObjects"]
        .as_array()
        .ok_or("the level has no objects")?;
    let by_id: HashMap<i64, &Value> = things
        .iter()
        .filter_map(|o| Some((o["FileId"].as_i64()?, o)))
        .collect();
    let components: HashMap<i64, &Value> = scene["Components"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| Some((c["FileId"].as_i64()?, c)))
        .collect();
    let world_of = |object: &Value| {
        let mut world = Mat4::IDENTITY;
        let mut next = Some(object);
        // A level whose parents run in a circle must not hang us.
        for _ in 0..=things.len() {
            let Some(o) = next else { break };
            let rotation = Quat::from_vec4(vec4(&o["LocalRotation"])).normalize();
            world = Mat4::from_scale_rotation_translation(
                vec3(&o["LocalScale"]),
                rotation,
                vec3(&o["LocalPosition"]),
            ) * world;
            next = o["Parent"].as_i64().and_then(|p| by_id.get(&p).copied());
        }
        world
    };

    let (mut models, mut textures, mut objects, mut lights, mut camera) =
        (vec![], vec![], vec![], vec![], None);
    let mut skipped: Vec<(String, usize)> = vec![];
    for object in things {
        let world = world_of(object);
        let (_, rotation, position) = world.to_scale_rotation_translation();
        for id in object["Components"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_i64)
        {
            let Some(component) = components.get(&id) else {
                continue;
            };
            let p = &component["Parameters"];
            match component["Type"].as_str().unwrap_or("?") {
                "EduEngine.Renderer" => {
                    let material = json(file(&p["_material"])?)?;
                    objects.push(Object {
                        mesh: place(&mut models, file(&p["_mesh"])?),
                        texture: place(&mut textures, file(&material["TextureGUID"])?),
                        world,
                        tex_scale: Vec2::new(num(&p["_texScale"], "X"), num(&p["_texScale"], "Y")),
                        albedo: vec4(&material["DiffuseAlbedo"]),
                        fresnel: vec3(&material["FresnelR0"]),
                        roughness: num(&material, "Roughness"),
                    });
                }
                "EduEngine.GameCamera" if camera.is_none() => {
                    camera = Some(Camera {
                        position,
                        rotation,
                        // The engine's own pi.
                        fov: num(p, "_fov") * 3.14 / 180.0,
                        near: num(p, "_near"),
                        far: num(p, "_far"),
                        sky: file(&p["_skyTexture"]).ok().cloned(),
                        background: vec4(&p["_backgroundColor"]),
                    });
                }
                "EduEngine.Light" => lights.push(Light {
                    kind: p["_type"].as_u64().unwrap_or(0) as u32,
                    position,
                    direction: rotation * Vec3::Z,
                    strength: vec3(&p["_color"]) * num(p, "_power"),
                    falloff: Vec2::new(num(p, "_falloffStart"), num(p, "_falloffEnd")),
                    spot_power: num(p, "_spotPower"),
                }),
                other => {
                    let name = other.trim_start_matches("EduEngine.").to_owned();
                    match skipped.iter_mut().find(|(n, _)| *n == name) {
                        Some((_, count)) => *count += 1,
                        None => skipped.push((name, 1)),
                    }
                }
            }
        }
    }
    let meshes = std::thread::scope(|s| {
        let jobs: Vec<_> = models
            .iter()
            .map(|m| s.spawn(move || mesh(m).map_err(|e| e.to_string())))
            .collect();
        jobs.into_iter()
            .map(|j| {
                j.join()
                    .map_err(|_| "a model could not be read".to_owned())?
            })
            .collect::<std::result::Result<Vec<_>, _>>()
    })?;
    Ok(Level {
        meshes,
        textures,
        objects,
        camera: camera.ok_or("the level has no camera")?,
        lights,
        skipped,
    })
}

pub struct Picture {
    pub format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
    pub mips: u32,
    pub cube: bool,
    pub data: Vec<u8>,
}

/// The kinds of `.dds` the engine's projects use: DXT1, DXT5 and plain RGBA.
pub fn picture(path: &Path) -> Result<Picture> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let word = |at: usize| {
        bytes
            .get(at..at + 4)
            .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    if bytes.len() < 128 || !bytes.starts_with(b"DDS ") {
        return Err(format!("{}: not a DDS picture", path.display()).into());
    }
    let format = match &bytes[84..88] {
        b"DXT1" => wgpu::TextureFormat::Bc1RgbaUnorm,
        b"DXT5" => wgpu::TextureFormat::Bc3RgbaUnorm,
        [0, 0, 0, 0] if word(88) == 32 && word(92) == 0xff => wgpu::TextureFormat::Rgba8Unorm,
        other => return Err(format!("{}: kind {other:?} is not supported", path.display()).into()),
    };
    let (width, height, mips) = (word(16), word(12), word(28).max(1));
    let cube = word(112) & 0x200 != 0;
    let (block, size) = (
        format.block_dimensions().0,
        format.block_copy_size(None).unwrap_or(4) as usize,
    );
    let one: usize = (0..mips)
        .map(|m| {
            ((width >> m).max(1).div_ceil(block) * (height >> m).max(1).div_ceil(block)) as usize
                * size
        })
        .sum();
    let wanted = one * if cube { 6 } else { 1 };
    let data = bytes
        .get(128..128 + wanted)
        .ok_or_else(|| format!("{}: cut short", path.display()))?
        .to_vec();
    Ok(Picture {
        format,
        width,
        height,
        mips,
        cube,
        data,
    })
}
