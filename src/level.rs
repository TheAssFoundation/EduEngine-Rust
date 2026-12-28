//! Reads an EduEngine project: its level (`.scene`), materials (`.edumat`), models (`.fbx`) and textures (`.dds`).
use crate::shapes::{self, SHAPES};
use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// position, normal, texture coordinate
pub type Vertex = [f32; 8];

pub struct Mesh {
    pub vertices: Vec<Vertex>,
}

/// Where a surface's picture comes from.
#[derive(Clone, PartialEq, Eq)]
pub enum Texture {
    File(PathBuf),
    White,
    Checker,
}

/// Something that is drawn at the place of its node.
pub struct Object {
    pub node: usize,
    pub mesh: usize,
    pub texture: usize,
    pub tex_scale: Vec2,
    pub albedo: Vec4,
    pub fresnel: Vec3,
    pub roughness: f32,
}

/// A game object: a name and a place, relative to its parent.
pub struct Node {
    pub id: i64,
    pub name: String,
    pub parent: Option<usize>,
    pub position: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

pub enum Shape {
    Box(Vec3),
    Sphere(f32),
    Capsule { radius: f32, half_height: f32 },
}

pub struct Collider {
    pub node: usize,
    pub shape: Shape,
    pub trigger: bool,
    pub friction: f32,
    pub restitution: f32,
}

pub struct Body {
    pub node: usize,
    pub fixed: bool,
    pub freeze_position: [bool; 3],
    pub freeze_rotation: [bool; 3],
}

pub enum Sky {
    None,
    Builtin,
    File(PathBuf),
}

pub struct Camera {
    pub node: usize,
    pub fov: f32,
    pub near: f32,
    pub far: f32,
    pub sky: Sky,
    pub background: Vec4,
}

pub struct Light {
    pub node: usize,
    /// 0 directional, 1 point, 2 spot
    pub kind: u32,
    pub strength: Vec3,
    pub falloff: Vec2,
    pub spot_power: f32,
}

/// A level ready to be drawn and played.
pub struct Level {
    pub nodes: Vec<Node>,
    pub meshes: Vec<Mesh>,
    pub textures: Vec<Texture>,
    pub objects: Vec<Object>,
    pub camera: Camera,
    pub lights: Vec<Light>,
    pub bodies: Vec<Body>,
    pub colliders: Vec<Collider>,
    /// What the level holds and this engine does not do yet.
    pub skipped: Vec<(String, usize)>,
    /// Objects that could not be loaded, and why.
    pub warnings: Vec<String>,
}

impl Level {
    /// Where every node is in the world.
    pub fn world(&self) -> Vec<Mat4> {
        let mut done: Vec<Option<Mat4>> = vec![None; self.nodes.len()];
        for start in 0..self.nodes.len() {
            // Parents first. Loading made sure that no node is its own ancestor.
            let mut line = vec![];
            let mut next = Some(start);
            while let Some(n) = next.filter(|n| done[*n].is_none()) {
                line.push(n);
                next = self.nodes[n].parent;
            }
            for n in line.into_iter().rev() {
                let node = &self.nodes[n];
                let own = Mat4::from_scale_rotation_translation(node.scale, node.rotation, node.position);
                done[n] = Some(node.parent.and_then(|p| done[p]).map_or(own, |p| p * own));
            }
        }
        done.into_iter().map(Option::unwrap_or_default).collect()
    }
}

fn read_json(path: &Path) -> Result<Value> {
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
            && let Some(id) = read_json(&path)?["GUID"].as_str()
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
    let options = ufbx::LoadOpts { target_axes: axes, generate_missing_normals: true, ..Default::default() };
    let scene =
        ufbx::load_file(path.to_str().ok_or("path is not text")?, options).map_err(|e| format!("{}: {}", path.display(), e.description))?;
    let mut vertices = vec![];
    // Meshes that share a material become one; the engine shows only the first of those.
    let mut first: Option<u32> = None;
    for node in &scene.nodes {
        let Some(mesh) = &node.mesh else { continue };
        let normals = ufbx::matrix_for_normals(&node.geometry_to_world);
        let mut corners = vec![];
        for (number, face) in mesh.faces.iter().enumerate() {
            let slot = mesh.face_material.get(number).copied().unwrap_or(0) as usize;
            let material = node.materials.get(slot).map_or(u32::MAX, |m| m.element.element_id);
            if *first.get_or_insert(material) != material {
                continue;
            }
            ufbx::triangulate_face_vec(&mut corners, mesh, *face);
            for &corner in &corners[..(face.num_indices as usize).saturating_sub(2) * 3] {
                let corner = corner as usize;
                let p = ufbx::transform_position(&node.geometry_to_world, mesh.vertex_position[corner]);
                let n = ufbx::transform_direction(&normals, mesh.vertex_normal[corner]);
                let n = Vec3::new(n.x as f32, n.y as f32, n.z as f32).normalize_or_zero();
                let uv = if mesh.vertex_uv.exists { mesh.vertex_uv[corner] } else { Default::default() };
                vertices.push([p.x as f32, p.y as f32, p.z as f32, n.x, n.y, n.z, uv.x as f32, uv.y as f32]);
            }
        }
    }
    if vertices.is_empty() {
        return Err(format!("{}: no triangles", path.display()).into());
    }
    Ok(Mesh { vertices })
}

/// The place of `item` in `list`, added when it is new.
fn place<T: PartialEq>(list: &mut Vec<T>, item: T) -> usize {
    list.iter().position(|p| *p == item).unwrap_or_else(|| {
        list.push(item);
        list.len() - 1
    })
}

#[derive(PartialEq)]
enum Model {
    File(PathBuf),
    Shape(String),
}

const SCENE: &str = "Assets/Scenes/MainScene.scene";

/// A project folder with its level as the file has it. Editing changes that text and nothing else, so what this engine
/// does not know stays as it was, and the original engine can still open it.
pub struct Project {
    pub folder: PathBuf,
    scene: Value,
    files: HashMap<String, PathBuf>,
}

/// What to add, or what to change about an object: everything left out stays.
#[derive(Default)]
pub struct Edit {
    pub name: Option<String>,
    pub position: Option<Vec3>,
    pub rotation: Option<Quat>,
    pub scale: Option<Vec3>,
    /// `#rrggbb`
    pub color: Option<String>,
    pub checker: Option<bool>,
}

fn write3(v: Vec3) -> Value {
    json!({"X": v.x, "Y": v.y, "Z": v.z})
}

fn write_quat(q: Quat) -> Value {
    json!({"X": q.x, "Y": q.y, "Z": q.z, "W": q.w, "IsIdentity": q == Quat::IDENTITY})
}

impl Project {
    pub fn open(folder: &Path) -> Result<Self> {
        let mut files = HashMap::new();
        assets(&folder.join("Assets"), &mut files).map_err(|e| format!("{} is not an EduEngine project: {e}", folder.display()))?;
        let scene = read_json(&folder.join(SCENE))?;
        if !scene["GameObjects"].is_array() || !scene["Components"].is_array() {
            return Err("the level file has no GameObjects and Components".into());
        }
        Ok(Self { folder: folder.to_owned(), scene, files })
    }

    /// A new project with a camera, a sun and a sky, not yet on the disk.
    pub fn new(folder: &Path) -> Result<Self> {
        if folder.join(SCENE).exists() {
            return Err(format!("{} already holds a level", folder.display()).into());
        }
        let mut new = Self { folder: folder.to_owned(), scene: json!({"GameObjects": [], "Components": []}), files: HashMap::new() };
        let sun = Quat::from_rotation_y(0.7) * Quat::from_rotation_x(0.9);
        new.insert("Sun", Vec3::new(0.0, 10.0, 0.0), sun, Vec3::ONE, vec![(
            "EduEngine.Light",
            json!({"_type": 0, "_color": {"X": 1.0, "Y": 0.96, "Z": 0.9}, "_power": 1.6, "_falloffStart": 0.0, "_falloffEnd": 0.0, "_spotPower": 0.0}),
        )]);
        new.insert("Camera", Vec3::new(0.0, 5.0, -14.0), Quat::from_rotation_x(0.25), Vec3::ONE, vec![(
            "EduEngine.GameCamera",
            json!({"_fov": 55.0, "_near": 0.3, "_far": 1000.0, "_skyTexture": "builtin:sky",
                "_backgroundColor": {"X": 0.5, "Y": 0.7, "Z": 1.0, "W": 1.0}, "_viewport": {"X": 0.0, "Y": 0.0, "Z": 1.0, "W": 1.0}, "_debugDraw": false}),
        )]);
        Ok(new)
    }

    pub fn file(&self) -> PathBuf {
        self.folder.join(SCENE)
    }

    /// Writes the level beside the old one first, so that a full disk or a crash cannot leave half a level.
    pub fn save(&self) -> Result<()> {
        let file = self.file();
        std::fs::create_dir_all(file.parent().ok_or("no folder")?)?;
        let new = file.with_extension("scene.new");
        std::fs::write(&new, serde_json::to_string_pretty(&self.scene)?)?;
        std::fs::rename(&new, &file)?;
        Ok(())
    }

    fn list(&self, key: &str) -> &[Value] {
        self.scene[key].as_array().map_or(&[], Vec::as_slice)
    }

    fn list_mut(&mut self, key: &str) -> &mut Vec<Value> {
        if !self.scene[key].is_array() {
            self.scene[key] = json!([]);
        }
        self.scene[key].as_array_mut().expect("made an array above")
    }

    fn insert(&mut self, name: &str, position: Vec3, rotation: Quat, scale: Vec3, components: Vec<(&str, Value)>) -> i64 {
        let used = ["GameObjects", "Components"].iter().flat_map(|k| self.list(k)).filter_map(|o| o["FileId"].as_i64()).max().unwrap_or(-1);
        let id = used + 1;
        let mut numbers = vec![];
        for (kind, parameters) in components {
            let number = id + 1 + numbers.len() as i64;
            numbers.push(number);
            self.list_mut("Components").push(json!({"Type": kind, "FileId": number, "Parameters": parameters}));
        }
        self.list_mut("GameObjects").push(json!({
            "FileId": id, "LocalPosition": write3(position), "LocalRotation": write_quat(rotation), "LocalScale": write3(scale),
            "Name": name, "Parent": -1, "Components": numbers,
        }));
        id
    }

    /// Adds one of the built-in shapes. `body`: None is only looked at, Some(true) stands still, Some(false) falls.
    pub fn add_shape(&mut self, shape: &str, body: Option<bool>, edit: &Edit) -> Result<i64> {
        if !SHAPES.contains(&shape) {
            return Err(format!("there is no shape {shape}; there are {}", SHAPES.join(", ")).into());
        }
        let material = material_id(edit.color.as_deref().unwrap_or("#cccccc"), edit.checker.unwrap_or(false))?;
        let mut parts = vec![(
            "EduEngine.Renderer",
            json!({"_mesh": format!("builtin:{shape}"), "_material": material, "_texScale": {"X": 1.0, "Y": 1.0}}),
        )];
        if let Some(fixed) = body {
            let mut collider = json!({"_isTrigger": false, "_staticFriction": 0.5, "_dynamicFriction": 0.5, "_restitution": 0.3});
            let (kind, own) = match shape {
                "sphere" => ("EduEngine.SphereCollider", json!({"_radius": 1.0})),
                "capsule" => ("EduEngine.CapsuleCollider", json!({"_radius": 0.5, "_height": 0.5})),
                "plane" => ("EduEngine.BoxCollider", json!({"_width": 2.0, "_height": 0.02, "_depth": 2.0})),
                "cylinder" => return Err("a cylinder has no collider in EduEngine: leave physics out or take a capsule".into()),
                _ => ("EduEngine.BoxCollider", json!({"_width": 1.0, "_height": 1.0, "_depth": 1.0})),
            };
            if let (Some(all), Value::Object(own)) = (collider.as_object_mut(), own) {
                all.extend(own);
            }
            parts.push((kind, collider));
            parts.push((
                "EduEngine.RigidBody",
                json!({"_isStatic": fixed, "_mass": 1.0, "_freezePositionX": false, "_freezePositionY": false, "_freezePositionZ": false,
                    "_freezeRotationX": false, "_freezeRotationY": false, "_freezeRotationZ": false}),
            ));
        }
        Ok(self.insert(
            edit.name.as_deref().unwrap_or(shape),
            edit.position.unwrap_or_default(),
            edit.rotation.unwrap_or_default(),
            edit.scale.unwrap_or(Vec3::ONE),
            parts,
        ))
    }

    fn at(&self, id: i64) -> Result<usize> {
        self.list("GameObjects")
            .iter()
            .position(|o| o["FileId"].as_i64() == Some(id))
            .ok_or_else(|| format!("there is no object {id}").into())
    }

    /// The game object and its components, as the file has them.
    pub fn object(&self, id: i64) -> Result<Value> {
        let object = &self.list("GameObjects")[self.at(id)?];
        let own: Vec<_> = object["Components"].as_array().into_iter().flatten().collect();
        let parts: Vec<_> = self.list("Components").iter().filter(|c| own.contains(&&c["FileId"])).collect();
        Ok(json!({"object": object, "components": parts}))
    }

    pub fn change(&mut self, id: i64, edit: &Edit) -> Result<()> {
        let at = self.at(id)?;
        // Find out whether the colour can be set before anything is changed.
        let own: Vec<Value> = self.list("GameObjects")[at]["Components"].as_array().cloned().unwrap_or_default();
        let shown = self.list("Components").iter().position(|c| c["Type"] == "EduEngine.Renderer" && own.contains(&c["FileId"]));
        let material = match (&edit.color, edit.checker, shown) {
            (None, None, _) => None,
            (_, _, None) => return Err(format!("object {id} is not drawn, so it has no colour").into()),
            (color, checker, Some(part)) => {
                let now = self.list("Components")[part]["Parameters"]["_material"].as_str().unwrap_or_default();
                let now_color = now.rsplit_once('#').filter(|_| now.starts_with("builtin:")).map(|(_, c)| format!("#{c}"));
                let color = color.clone().or(now_color).ok_or("this object has a material of its own; give a colour to replace it")?;
                Some((part, material_id(&color, checker.unwrap_or(now.starts_with("builtin:checker")))?))
            }
        };
        if let Some((part, material)) = material {
            self.list_mut("Components")[part]["Parameters"]["_material"] = material.into();
        }
        let object = &mut self.list_mut("GameObjects")[at];
        if let Some(name) = &edit.name {
            object["Name"] = name.as_str().into();
        }
        for (key, value) in [
            ("LocalPosition", edit.position.map(write3)),
            ("LocalRotation", edit.rotation.map(write_quat)),
            ("LocalScale", edit.scale.map(write3)),
        ] {
            if let Some(value) = value {
                object[key] = value;
            }
        }
        Ok(())
    }

    /// Removes an object with all that hangs on it, and says how many objects that were.
    pub fn remove(&mut self, id: i64) -> Result<usize> {
        self.at(id)?;
        let mut gone = vec![id];
        let mut look = 0;
        while look < gone.len() {
            for o in self.list("GameObjects") {
                if let Some(child) = o["FileId"].as_i64()
                    && o["Parent"].as_i64() == Some(gone[look])
                    && !gone.contains(&child)
                {
                    gone.push(child);
                }
            }
            look += 1;
        }
        let is_gone = |o: &Value| o["FileId"].as_i64().is_some_and(|i| gone.contains(&i));
        let parts: Vec<Value> = self
            .list("GameObjects")
            .iter()
            .filter(|o| is_gone(o))
            .flat_map(|o| o["Components"].as_array().cloned().unwrap_or_default())
            .collect();
        self.list_mut("Components").retain(|c| !parts.contains(&c["FileId"]));
        self.list_mut("GameObjects").retain(|o| !is_gone(o));
        Ok(gone.len())
    }

    fn asset(&self, id: &Value) -> Result<PathBuf> {
        let id = id.as_str().ok_or("an asset is not set")?;
        Ok(self.files.get(id).ok_or_else(|| format!("asset {id} is missing"))?.clone())
    }

    /// Colour, reflection, roughness and picture of a surface.
    fn material(&self, id: &Value) -> Result<(Vec4, Vec3, f32, Texture)> {
        if let Some(own) = id.as_str().and_then(|i| i.strip_prefix("builtin:")) {
            let (kind, color) = own.split_at(own.find('#').ok_or_else(|| format!("no colour in builtin:{own}"))?);
            let texture = match kind {
                "color" => Texture::White,
                "checker" => Texture::Checker,
                _ => return Err(format!("there is no material builtin:{own}").into()),
            };
            return Ok((Vec3::from(shapes::color(color)?).extend(1.0), Vec3::splat(0.03), 0.3, texture));
        }
        let m = read_json(&self.asset(id)?)?;
        Ok((vec4(&m["DiffuseAlbedo"]), vec3(&m["FresnelR0"]), num(&m, "Roughness"), Texture::File(self.asset(&m["TextureGUID"])?)))
    }

    /// Reads the models and puts everything together.
    pub fn level(&self) -> Result<Level> {
        let things = self.list("GameObjects");
        let place_of: HashMap<i64, usize> = things.iter().enumerate().filter_map(|(i, o)| Some((o["FileId"].as_i64()?, i))).collect();
        let mut nodes: Vec<Node> = things
            .iter()
            .map(|o| Node {
                id: o["FileId"].as_i64().unwrap_or(-1),
                name: o["Name"].as_str().unwrap_or_default().to_owned(),
                parent: o["Parent"].as_i64().and_then(|p| place_of.get(&p).copied()),
                position: vec3(&o["LocalPosition"]),
                rotation: Some(Quat::from_vec4(vec4(&o["LocalRotation"])))
                    .filter(|q| q.length() > 1e-6)
                    .map_or(Quat::IDENTITY, Quat::normalize),
                scale: vec3(&o["LocalScale"]),
            })
            .collect();
        for start in 0..nodes.len() {
            let mut next = nodes[start].parent;
            for _ in 0..nodes.len() {
                next = next.and_then(|n| nodes[n].parent);
            }
            if next.is_some() {
                return Err(format!("object {} is its own ancestor", nodes[start].id).into());
            }
        }
        let parts: HashMap<i64, &Value> = self.list("Components").iter().filter_map(|c| Some((c["FileId"].as_i64()?, c))).collect();
        let mut level = Level {
            nodes: vec![],
            meshes: vec![],
            textures: vec![],
            objects: vec![],
            camera: Camera { node: 0, fov: 1.0, near: 0.3, far: 1000.0, sky: Sky::Builtin, background: Vec4::ONE },
            lights: vec![],
            bodies: vec![],
            colliders: vec![],
            skipped: vec![],
            warnings: vec![],
        };
        let mut models: Vec<Model> = vec![];
        let mut has_camera = false;
        for (node, object) in things.iter().enumerate() {
            for id in object["Components"].as_array().into_iter().flatten().filter_map(Value::as_i64) {
                let Some(component) = parts.get(&id) else { continue };
                let p = &component["Parameters"];
                let yes = |key: &str| p[key].as_bool().unwrap_or(false);
                let mut collider = |shape| {
                    level.colliders.push(Collider {
                        node,
                        shape,
                        trigger: yes("_isTrigger"),
                        friction: num(p, "_dynamicFriction"),
                        restitution: num(p, "_restitution"),
                    });
                };
                match component["Type"].as_str().unwrap_or("?") {
                    "EduEngine.Renderer" => {
                        let mut read = || -> Result<Object> {
                            let (albedo, fresnel, roughness, texture) = self.material(&p["_material"])?;
                            let model = match p["_mesh"].as_str().and_then(|m| m.strip_prefix("builtin:")) {
                                Some(shape) => Model::Shape(shape.to_owned()),
                                None => Model::File(self.asset(&p["_mesh"])?),
                            };
                            Ok(Object {
                                node,
                                mesh: place(&mut models, model),
                                texture: place(&mut level.textures, texture),
                                tex_scale: Vec2::new(num(&p["_texScale"], "X"), num(&p["_texScale"], "Y")),
                                albedo,
                                fresnel,
                                roughness,
                            })
                        };
                        match read() {
                            Ok(object) => level.objects.push(object),
                            Err(e) => level.warnings.push(format!("{} (object {}) is not drawn: {e}", nodes[node].name, nodes[node].id)),
                        }
                    }
                    "EduEngine.GameCamera" if !has_camera => {
                        has_camera = true;
                        level.camera = Camera {
                            node,
                            // The engine's own pi.
                            #[allow(clippy::approx_constant)]
                            fov: (num(p, "_fov") * 3.14 / 180.0).clamp(0.02, 3.0),
                            near: num(p, "_near").max(0.001),
                            far: num(p, "_far").max(num(p, "_near").max(0.001) + 0.1),
                            sky: match p["_skyTexture"].as_str() {
                                Some("builtin:sky") => Sky::Builtin,
                                _ => self.asset(&p["_skyTexture"]).map_or(Sky::None, Sky::File),
                            },
                            background: vec4(&p["_backgroundColor"]),
                        };
                    }
                    "EduEngine.Light" => level.lights.push(Light {
                        node,
                        kind: p["_type"].as_u64().unwrap_or(0) as u32,
                        strength: vec3(&p["_color"]) * num(p, "_power"),
                        falloff: Vec2::new(num(p, "_falloffStart"), num(p, "_falloffEnd")),
                        spot_power: num(p, "_spotPower"),
                    }),
                    "EduEngine.BoxCollider" => collider(Shape::Box(Vec3::new(num(p, "_width"), num(p, "_height"), num(p, "_depth")))),
                    "EduEngine.SphereCollider" => collider(Shape::Sphere(num(p, "_radius"))),
                    "EduEngine.CapsuleCollider" => collider(Shape::Capsule { radius: num(p, "_radius"), half_height: num(p, "_height") }),
                    "EduEngine.RigidBody" => level.bodies.push(Body {
                        node,
                        fixed: yes("_isStatic"),
                        freeze_position: ["_freezePositionX", "_freezePositionY", "_freezePositionZ"].map(yes),
                        freeze_rotation: ["_freezeRotationX", "_freezeRotationY", "_freezeRotationZ"].map(yes),
                    }),
                    other => {
                        let name = other.trim_start_matches("EduEngine.").to_owned();
                        match level.skipped.iter_mut().find(|(n, _)| *n == name) {
                            Some((_, count)) => *count += 1,
                            None => level.skipped.push((name, 1)),
                        }
                    }
                }
            }
        }
        if !has_camera {
            return Err("the level has no camera".into());
        }
        level.meshes = std::thread::scope(|s| {
            let read = |m: &Model| match m {
                Model::File(path) => mesh(path),
                Model::Shape(name) => shapes::mesh(name),
            };
            let jobs: Vec<_> = models.iter().map(|m| s.spawn(move || read(m).map_err(|e| e.to_string()))).collect();
            jobs.into_iter()
                .map(|j| j.join().map_err(|_| "a model could not be read".to_owned())?)
                .collect::<std::result::Result<Vec<_>, _>>()
        })?;
        std::mem::swap(&mut level.nodes, &mut nodes);
        Ok(level)
    }
}

fn material_id(color: &str, checker: bool) -> Result<String> {
    shapes::color(color)?;
    Ok(format!("builtin:{}{color}", if checker { "checker" } else { "color" }))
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
    let word = |at: usize| bytes.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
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
    let (block, size) = (format.block_dimensions().0, format.block_copy_size(None).unwrap_or(4) as usize);
    let one: usize = (0..mips).map(|m| ((width >> m).max(1).div_ceil(block) * (height >> m).max(1).div_ceil(block)) as usize * size).sum();
    let wanted = one * if cube { 6 } else { 1 };
    let data = bytes.get(128..128 + wanted).ok_or_else(|| format!("{}: cut short", path.display()))?.to_vec();
    Ok(Picture { format, width, height, mips, cube, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("eduengine-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn make_change_save_open() {
        let folder = fresh("edit");
        let mut p = Project::new(&folder).unwrap();
        let edit = Edit {
            name: Some("Ball".into()),
            position: Some(Vec3::new(1.0, 2.0, 3.0)),
            color: Some("#ff0000".into()),
            ..Default::default()
        };
        let ball = p.add_shape("sphere", Some(false), &edit).unwrap();
        assert!(p.add_shape("banana", None, &Edit::default()).is_err());
        assert!(p.add_shape("cylinder", Some(false), &Edit::default()).is_err());
        p.change(ball, &Edit { checker: Some(true), scale: Some(Vec3::splat(2.0)), ..Default::default() }).unwrap();
        p.save().unwrap();
        assert!(Project::new(&folder).is_err(), "a level on the disk must not be replaced by a new one");
        let mut p = Project::open(&folder).unwrap();
        let level = p.level().unwrap();
        assert_eq!((level.objects.len(), level.bodies.len(), level.colliders.len(), level.lights.len()), (1, 1, 1, 1));
        let node = &level.nodes[level.objects[0].node];
        assert_eq!((node.name.as_str(), node.position, node.scale), ("Ball", Vec3::new(1.0, 2.0, 3.0), Vec3::splat(2.0)));
        assert_eq!(level.objects[0].albedo, Vec4::new(1.0, 0.0, 0.0, 1.0));
        assert!(level.textures[0] == Texture::Checker);
        assert_eq!(p.remove(ball).unwrap(), 1);
        assert!(p.object(ball).is_err());
        assert_eq!(p.level().unwrap().colliders.len(), 0);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn parents_move_children_and_circles_are_refused() {
        let mut p = Project::new(&fresh("parents")).unwrap();
        let a = p.add_shape("cube", None, &Edit { position: Some(Vec3::X), scale: Some(Vec3::splat(2.0)), ..Default::default() }).unwrap();
        let b = p.add_shape("cube", None, &Edit { position: Some(Vec3::Y), ..Default::default() }).unwrap();
        let at = p.at(b).unwrap();
        p.list_mut("GameObjects")[at]["Parent"] = a.into();
        let level = p.level().unwrap();
        let world = level.world()[level.nodes.iter().position(|n| n.id == b).unwrap()];
        assert_eq!(world.transform_point3(Vec3::ZERO), Vec3::new(1.0, 2.0, 0.0));
        let at = p.at(a).unwrap();
        p.list_mut("GameObjects")[at]["Parent"] = b.into();
        assert!(p.level().is_err());
        assert_eq!(p.remove(a).unwrap(), 2);
    }

    #[test]
    fn a_missing_asset_is_a_warning() {
        let mut p = Project::new(&fresh("missing")).unwrap();
        p.add_shape("cube", None, &Edit::default()).unwrap();
        let part = p.list("Components").len() - 1;
        p.list_mut("Components")[part]["Parameters"]["_mesh"] = "0000".into();
        let level = p.level().unwrap();
        assert_eq!((level.objects.len(), level.warnings.len()), (0, 1));
    }
}
