//! eduengine-mcp: lets an AI model build EduEngine levels and look at them. Speaks the Model Context Protocol over standard
//! input and output only (no network), and touches nothing outside the folder it was started for.
#![forbid(unsafe_code)]
use eduengine::level::{Edit, Level, Project, Result};
use eduengine::physics::Physics;
use eduengine::render::{self, Eye, Fsr, Offscreen};
use eduengine::shapes::SHAPES;
use glam::{EulerRot, Quat, Vec3};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};

const HELP: &str = "eduengine-mcp [FOLDER]
An MCP server on standard input and output. FOLDER (default: the current one) holds the projects it may read and write.
For example: claude mcp add eduengine -- eduengine-mcp ~/my-levels";

struct Server {
    root: PathBuf,
    open: Option<Open>,
}

struct Open {
    project: Project,
    level: Level,
    physics: Physics,
    seconds: f32,
    unsaved: bool,
    screen: Option<Offscreen>,
    /// the objects changed since `screen` was made
    stale: bool,
}

enum Answer {
    Data(Value),
    Picture(Vec<u8>, String),
}

fn number(v: &Value) -> Result<f32> {
    v.as_f64().map(|n| n as f32).filter(|n| n.is_finite() && n.abs() <= 1e6).ok_or_else(|| format!("{v} is not a usable number").into())
}

fn triple(args: &Value, key: &str) -> Result<Option<Vec3>> {
    match &args[key] {
        Value::Null => Ok(None),
        Value::Array(a) if a.len() == 3 => Ok(Some(Vec3::new(number(&a[0])?, number(&a[1])?, number(&a[2])?))),
        _ => Err(format!("{key} must be three numbers, [x, y, z]").into()),
    }
}

fn text(args: &Value, key: &str) -> Result<Option<String>> {
    match &args[key] {
        Value::Null => Ok(None),
        Value::String(s) if s.len() <= 200 => Ok(Some(s.clone())),
        _ => Err(format!("{key} must be a text of at most 200 letters").into()),
    }
}

fn id(args: &Value) -> Result<i64> {
    args["id"].as_i64().ok_or_else(|| "id must be the number of an object".into())
}

fn edit(args: &Value) -> Result<Edit> {
    let scale = triple(args, "scale")?;
    if scale.is_some_and(|s| s.min_element() <= 0.0) {
        return Err("scale must be above zero".into());
    }
    let turn = |d: Vec3| Quat::from_euler(EulerRot::YXZ, d.y.to_radians(), d.x.to_radians(), d.z.to_radians());
    Ok(Edit {
        name: text(args, "name")?,
        position: triple(args, "position")?,
        rotation: triple(args, "rotation")?.map(turn),
        scale,
        color: text(args, "color")?,
        checker: match &args["checker"] {
            Value::Null => None,
            Value::Bool(b) => Some(*b),
            _ => return Err("checker must be true or false".into()),
        },
    })
}

fn round(v: Vec3) -> Value {
    json!(v.to_array().map(|n| (n as f64 * 1000.0).round() / 1000.0))
}

impl Open {
    fn new(project: Project, unsaved: bool) -> Result<Self> {
        let level = project.level()?;
        Ok(Self { physics: Physics::new(&level), level, project, seconds: 0.0, unsaved, screen: None, stale: false })
    }

    /// After an edit: the level as the file would have it, with the physics at the start.
    fn rebuild(&mut self) -> Result<()> {
        self.level = self.project.level()?;
        self.physics = Physics::new(&self.level);
        self.seconds = 0.0;
        self.stale = true;
        Ok(())
    }

    fn state(&self) -> Value {
        let world = self.level.world();
        let objects: Vec<Value> = self
            .level
            .nodes
            .iter()
            .enumerate()
            .take(500)
            .map(|(i, n)| {
                let mut is = vec![];
                if self.level.objects.iter().any(|o| o.node == i) {
                    is.push("drawn");
                }
                if let Some(b) = self.level.bodies.iter().find(|b| b.node == i) {
                    is.push(if b.fixed { "solid" } else { "falls" });
                }
                if self.level.lights.iter().any(|l| l.node == i) {
                    is.push("light");
                }
                if self.level.camera.node == i {
                    is.push("camera");
                }
                let mut o =
                    json!({"id": n.id, "name": n.name, "position": round(world[i].w_axis.truncate()), "scale": round(n.scale), "is": is});
                if let Some(p) = n.parent {
                    o["parent"] = self.level.nodes[p].id.into();
                }
                o
            })
            .collect();
        json!({
            "project": self.project.folder.display().to_string(), "saved": !self.unsaved, "seconds_played": self.seconds,
            "object_count": self.level.nodes.len(), "objects": objects, "warnings": self.level.warnings,
            "not_supported_yet": self.level.skipped.iter().map(|(n, c)| format!("{c} {n}")).collect::<Vec<_>>(),
        })
    }
}

impl Server {
    /// A folder below the root; `..`, absolute paths and links that lead out are refused.
    fn folder(&self, args: &Value) -> Result<PathBuf> {
        let name = text(args, "project")?.ok_or("project is missing")?;
        let path = Path::new(&name);
        if name.is_empty() || path.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err("project must be a folder below the server's own, without ..".into());
        }
        let full = self.root.join(path);
        let mut there = full.as_path();
        while !there.exists() {
            there = there.parent().ok_or("no such folder")?;
        }
        if !there.canonicalize()?.starts_with(&self.root) {
            return Err("that folder leads out of the server's own".into());
        }
        Ok(full)
    }

    fn call(&mut self, tool: &str, args: &Value) -> Result<Answer> {
        match tool {
            "list_projects" => {
                let mut found = vec![];
                find(&self.root, &self.root, 0, &mut found);
                return Ok(Answer::Data(json!({"folder": self.root.display().to_string(), "projects": found})));
            }
            "new_project" | "open_project" => {
                if self.open.as_ref().is_some_and(|o| o.unsaved) && args["discard"] != true {
                    return Err("the open level has changes that are not saved: call save first, or pass discard: true".into());
                }
                let folder = self.folder(args)?;
                let new = tool == "new_project";
                let open = Open::new(if new { Project::new(&folder)? } else { Project::open(&folder)? }, new)?;
                let state = open.state();
                self.open = Some(open);
                return Ok(Answer::Data(state));
            }
            _ => {}
        }
        let open = self.open.as_mut().ok_or("no project is open: call open_project or new_project first")?;
        let changed = |open: &mut Open, answer: Value| {
            open.unsaved = true;
            open.rebuild()?;
            Ok(Answer::Data(answer))
        };
        match tool {
            "get_level" => Ok(Answer::Data(open.state())),
            "get_object" => Ok(Answer::Data(open.project.object(id(args)?)?)),
            "add_shape" => {
                let shape = text(args, "shape")?.ok_or("shape is missing")?;
                let body = match args["physics"].as_str().unwrap_or("none") {
                    "none" => None,
                    "solid" => Some(true),
                    "falls" => Some(false),
                    _ => return Err("physics is none, solid or falls".into()),
                };
                let id = open.project.add_shape(&shape, body, &edit(args)?)?;
                changed(open, json!({"id": id}))
            }
            "change_object" => {
                let id = id(args)?;
                open.project.change(id, &edit(args)?)?;
                changed(open, json!({"changed": id}))
            }
            "remove_object" => {
                let id = id(args)?;
                let camera = open.level.nodes.get(open.level.camera.node).map(|n| n.id);
                let mut trial = open.level.nodes.iter().position(|n| Some(n.id) == camera);
                while let Some(n) = trial {
                    if open.level.nodes[n].id == id {
                        return Err("the camera hangs on that object, and a level needs one".into());
                    }
                    trial = open.level.nodes[n].parent;
                }
                let count = open.project.remove(id)?;
                changed(open, json!({"removed": count}))
            }
            "play" => {
                let seconds = number(&args["seconds"])?;
                if !(0.0..=120.0).contains(&seconds) {
                    return Err("seconds must be 0 to 120".into());
                }
                let before = open.level.world();
                open.physics.advance(&mut open.level, seconds);
                open.seconds += seconds;
                let moved: Vec<Value> = open
                    .level
                    .world()
                    .iter()
                    .enumerate()
                    .filter(|(i, w)| (w.w_axis - before[*i].w_axis).length() > 0.01)
                    .map(|(i, w)| json!({"id": open.level.nodes[i].id, "name": open.level.nodes[i].name, "position": round(w.w_axis.truncate())}))
                    .collect();
                Ok(Answer::Data(json!({"seconds_played": open.seconds, "bodies_that_can_move": open.physics.moving(), "moved": moved})))
            }
            "rewind" => {
                open.rebuild()?;
                Ok(Answer::Data(json!({"seconds_played": 0})))
            }
            "screenshot" => {
                let side = |key: &str, other: u32| match &args[key] {
                    Value::Null => Ok(other),
                    v => v.as_u64().filter(|n| (64..=2048).contains(n)).map(|n| n as u32).ok_or(format!("{key} must be 64 to 2048")),
                };
                let size = (side("width", 960)?, side("height", 540)?);
                let fsr = Fsr::from_name(args["fsr"].as_str().unwrap_or("off"))?;
                let own = Eye::of(&open.level);
                let eye = match (triple(args, "from")?, triple(args, "look_at")?) {
                    (None, None) => own,
                    (from, to) => Eye::look_at(from.unwrap_or(own.position), to.unwrap_or_default()),
                };
                match &mut open.screen {
                    None => open.screen = Some(Offscreen::new(&open.level)?),
                    Some(screen) if open.stale => screen.reload(&open.level)?,
                    _ => {}
                }
                open.stale = false;
                let screen = open.screen.as_mut().ok_or("no screen")?;
                let (pixels, took) = screen.picture(&open.level, |_| eye, size, fsr, if fsr == Fsr::Off { 1 } else { 32 })?;
                if let Some(why) = &screen.scene.fsr_problem {
                    return Err(format!("FSR does not run here: {why}. Take the picture with fsr off.").into());
                }
                let how = screen.scene.fsr().map_or(String::new(), |f| format!(", {f}"));
                Ok(Answer::Picture(
                    render::png(&pixels, size)?,
                    format!("{}x{} after {} s of play, {}, {took:.1} ms{how}", size.0, size.1, open.seconds, screen.gpu.name),
                ))
            }
            "save" => {
                open.project.save()?;
                open.unsaved = false;
                Ok(Answer::Data(json!({"saved": open.project.file().display().to_string()})))
            }
            _ => Err(format!("there is no tool {tool}").into()),
        }
    }

    fn answer(&mut self, message: &Value) -> Option<Value> {
        let id = message.get("id")?;
        let result = match message["method"].as_str().unwrap_or_default() {
            "initialize" => {
                const KNOWN: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
                let asked = message["params"]["protocolVersion"].as_str().unwrap_or_default();
                json!({
                    "protocolVersion": KNOWN.iter().find(|v| **v == asked).unwrap_or(&KNOWN[0]),
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "eduengine", "version": env!("CARGO_PKG_VERSION")},
                    "instructions": "Builds EduEngine levels. y is up, z is forward, units are metres. A cube is 1 wide, a sphere has radius 1, \
                a capsule lies along x (2 long, 1 thick), a cylinder is 2 high and 2 thick, a plane is 2 by 2; scale changes that. Look at your work with screenshot, \
                try it with play, go back with rewind, and save at the end. An open eduengine window shows the level anew after each save.",
                })
            }
            "ping" => json!({}),
            "tools/list" => json!({"tools": tools()}),
            "tools/call" => {
                let p = &message["params"];
                match self.call(p["name"].as_str().unwrap_or_default(), &p["arguments"]) {
                    Ok(Answer::Data(v)) => json!({"content": [{"type": "text", "text": v.to_string()}]}),
                    Ok(Answer::Picture(png, about)) => json!({"content": [
                        {"type": "image", "data": base64(&png), "mimeType": "image/png"}, {"type": "text", "text": about}]}),
                    Err(e) => json!({"content": [{"type": "text", "text": e.to_string()}], "isError": true}),
                }
            }
            other => {
                return Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("{other} is not known")}}));
            }
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

fn find(root: &Path, folder: &Path, depth: u32, found: &mut Vec<String>) {
    if folder.join("Assets/Scenes/MainScene.scene").is_file() {
        found.extend(folder.strip_prefix(root).ok().map(|p| p.display().to_string()));
        return;
    }
    if depth < 4 && found.len() < 200 {
        let mut below: Vec<_> =
            std::fs::read_dir(folder).into_iter().flatten().flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).collect();
        below.sort_by_key(|e| e.file_name());
        below.iter().filter(|e| !e.file_name().to_string_lossy().starts_with('.')).for_each(|e| find(root, &e.path(), depth + 1, found));
    }
}

fn tools() -> Value {
    let three = |about: &str| json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": about});
    let id = json!({"type": "integer", "description": "the object's number, from get_level"});
    let looks = json!({
        "name": {"type": "string"},
        "position": three("x, y, z in metres, relative to the parent if it has one; the middle of the shape"),
        "rotation": three("degrees around x, y and z"),
        "scale": three("how many times larger along x, y and z"),
        "color": {"type": "string", "description": "#rrggbb"},
        "checker": {"type": "boolean", "description": "light and dark squares, which show how things turn"},
    });
    let with = |more: Value| {
        let mut all = looks.clone();
        if let (Some(all), Value::Object(more)) = (all.as_object_mut(), more) {
            all.extend(more);
        }
        all
    };
    let project = json!({
        "project": {"type": "string", "description": "a folder below the server's own"},
        "discard": {"type": "boolean", "description": "throw away unsaved changes of the level that is open"},
    });
    let tool = |name: &str, about: &str, properties: Value, required: Value, reads: bool| {
        json!({"name": name, "description": about, "annotations": {"readOnlyHint": reads, "openWorldHint": false},
            "inputSchema": {"type": "object", "properties": properties, "required": required, "additionalProperties": false}})
    };
    json!([
        tool("list_projects", "Lists the EduEngine projects in the server's folder.", json!({}), json!([]), true),
        tool(
            "new_project",
            "Starts a level with a camera, a sun and a sky. It is on the disk after save.",
            project.clone(),
            json!(["project"]),
            false
        ),
        tool("open_project", "Opens a level and lists its objects.", project, json!(["project"]), false),
        tool("get_level", "Lists the objects of the open level and where they are now.", json!({}), json!([]), true),
        tool(
            "get_object",
            "Shows one object with all its components, as the level file has them.",
            json!({"id": id.clone()}),
            json!(["id"]),
            true
        ),
        tool(
            "add_shape",
            "Adds a shape. Afterwards the physics starts from the beginning.",
            with(json!({
                "shape": {"type": "string", "enum": SHAPES},
                "physics": {"type": "string", "enum": ["none", "solid", "falls"], "description": "none: only to look at (default); solid: stands still and holds others; falls: moves"},
            })),
            json!(["shape"]),
            false
        ),
        tool(
            "change_object",
            "Changes what is given about an object (also the camera or the sun) and keeps the rest.",
            with(json!({"id": id.clone()})),
            json!(["id"]),
            false
        ),
        tool("remove_object", "Removes an object and everything that hangs on it.", json!({"id": id}), json!(["id"]), false),
        tool(
            "play",
            "Lets the physics run for some seconds and says what moved. The level file does not change.",
            json!({"seconds": {"type": "number", "minimum": 0, "maximum": 120}}),
            json!(["seconds"]),
            false
        ),
        tool("rewind", "Puts everything back to where the level has it.", json!({}), json!([]), false),
        tool(
            "screenshot",
            "Draws the level as it is now. Without from and look_at it is what the level's camera sees.",
            json!({
                "from": three("where to look from"), "look_at": three("what to look at"),
                "width": {"type": "integer", "minimum": 64, "maximum": 2048}, "height": {"type": "integer", "minimum": 64, "maximum": 2048},
                "fsr": {"type": "string", "enum": Fsr::ALL.map(Fsr::name), "description": "AMD's upscaling; off by default"},
            }),
            json!([]),
            true
        ),
        tool("save", "Writes the level to its file.", json!({}), json!([]), false),
    ])
}

fn base64(data: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for part in data.chunks(3) {
        let n = (part[0] as u32) << 16 | (*part.get(1).unwrap_or(&0) as u32) << 8 | *part.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= part.len() { LETTERS[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

fn run() -> Result<()> {
    let folder = std::env::args_os().nth(1).unwrap_or_else(|| ".".into());
    if folder == "--help" || folder == "-h" {
        println!("{HELP}");
        return Ok(());
    }
    let root = Path::new(&folder).canonicalize().map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut server = Server { root, open: None };
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<Value>(&line) {
            Ok(message) => server.answer(&message),
            Err(e) => Some(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": e.to_string()}})),
        };
        if let Some(answer) = answer {
            writeln!(out, "{answer}")?;
            out.flush()?;
        }
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("eduengine-mcp: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(s: &mut Server, tool: &str, args: Value) -> (bool, Value) {
        let m = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}});
        let r = s.answer(&m).unwrap()["result"].clone();
        let text = r["content"][0]["text"].as_str().unwrap_or_default();
        (r["isError"] != true, serde_json::from_str(text).unwrap_or_else(|_| text.into()))
    }

    #[test]
    fn build_play_save_and_stay_inside() {
        let root = std::env::temp_dir().join(format!("eduengine-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let mut s = Server { root: root.canonicalize().unwrap(), open: None };
        assert!(!ask(&mut s, "get_level", json!({})).0);
        for bad in ["../out", "/etc", "", "a/../../b", "."] {
            assert!(!ask(&mut s, "new_project", json!({"project": bad})).0, "{bad}");
        }
        std::os::unix::fs::symlink("/tmp", root.join("link")).unwrap();
        assert!(!ask(&mut s, "new_project", json!({"project": "link/x"})).0);
        assert!(ask(&mut s, "new_project", json!({"project": "one"})).0);
        assert!(ask(&mut s, "add_shape", json!({"shape": "cube", "physics": "solid", "scale": [10, 1, 10], "position": [0, -0.5, 0]})).0);
        let (ok, ball) =
            ask(&mut s, "add_shape", json!({"shape": "sphere", "physics": "falls", "position": [0, 5, 0], "color": "#00ff00"}));
        assert!(ok);
        for bad in [
            json!({"shape": "sphere", "scale": [0, 1, 1]}),
            json!({"shape": "x"}),
            json!({"shape": "cube", "color": "red"}),
            json!({"shape": "cube", "position": [1, 2]}),
        ] {
            assert!(!ask(&mut s, "add_shape", bad.clone()).0, "{bad}");
        }
        let (_, played) = ask(&mut s, "play", json!({"seconds": 5}));
        assert_eq!(played["moved"][0]["id"], ball["id"]);
        assert!((played["moved"][0]["position"][1].as_f64().unwrap() - 1.0).abs() < 0.02, "{played}");
        assert!(!ask(&mut s, "open_project", json!({"project": "one"})).0, "unsaved work must not be lost");
        let (_, level) = ask(&mut s, "get_level", json!({}));
        let camera = level["objects"].as_array().unwrap().iter().find(|o| o["is"][0] == "camera").unwrap()["id"].clone();
        assert!(!ask(&mut s, "remove_object", json!({"id": camera})).0);
        assert!(ask(&mut s, "save", json!({})).0);
        let (_, again) = ask(&mut s, "open_project", json!({"project": "one"}));
        assert_eq!(again["object_count"], 4);
        // Playing did not go into the file.
        assert_eq!(again["objects"][3]["position"], json!([0.0, 5.0, 0.0]));
        assert_eq!(ask(&mut s, "list_projects", json!({})).1["projects"], json!(["one"]));
        assert!(s.answer(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn base64_as_in_the_standard() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
    }
}
