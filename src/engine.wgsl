// EduEngine's shaders (GBuffer, DeferredLightPass, LightingUtil, Shadows, Skybox, ToneMapping; MIT, (c) 2024 ArtemVetik)
// in WGSL. The formulas are the engine's; they run in one pass over the objects instead of a deferred one. New here: the
// second and third target, motion and depth, which FSR needs.
struct Light { strength: vec3f, start: f32, direction: vec3f, end: f32, position: vec3f, spot: f32, kind: vec4u }
struct Frame {
    view_proj: mat4x4f, sky: mat4x4f, view: mat4x4f, cascades: array<mat4x4f, 4>, splits: vec4f,
    eye: vec4f, background: vec4f, lights: array<Light, 16>, count: vec4u,
    // without the jitter, for motion: this picture's camera and the last one's
    now: mat4x4f, before: mat4x4f,
    // x: how much sharper textures are taken when the picture is enlarged afterwards
    extra: vec4f,
}
struct Object { world: mat4x4f, before: mat4x4f, albedo: vec4f, material: vec4f, tex: vec4f }

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> objects: array<Object>;
@group(0) @binding(2) var linear_wrap: sampler;
@group(0) @binding(3) var sky_map: texture_cube<f32>;
@group(1) @binding(0) var diffuse_map: texture_2d<f32>;
@group(2) @binding(0) var shadow_map: texture_depth_2d_array;
@group(2) @binding(1) var shadow_sampler: sampler_comparison;

struct In { @location(0) pos: vec3f, @location(1) normal: vec3f, @location(2) uv: vec2f }
struct Out {
    @builtin(position) clip: vec4f, @location(0) pos: vec3f, @location(1) normal: vec3f, @location(2) uv: vec2f,
    @location(3) @interpolate(flat) object: u32, @location(4) now: vec4f, @location(5) before: vec4f,
}
struct Picture { @location(0) color: vec4f, @location(1) motion: vec2f, @location(2) depth: f32 }

fn motion(now: vec4f, before: vec4f) -> vec2f { return (before.xy / before.w - now.xy / now.w) * vec2f(0.5, -0.5); }

@vertex fn object_vs(v: In, @builtin(instance_index) i: u32) -> Out {
    let o = objects[i];
    let pos = o.world * vec4f(v.pos, 1);
    // Normals turn with the object's own matrix, also when it is stretched: the engine does so.
    return Out(frame.view_proj * pos, pos.xyz, (o.world * vec4f(v.normal, 0)).xyz, v.uv * o.tex.xy, i,
        frame.now * pos, frame.before * (o.before * vec4f(v.pos, 1)));
}

struct Cascade { @builtin(position) clip: vec4f }
@group(1) @binding(0) var<uniform> light_view_proj: mat4x4f;
@vertex fn shadow_vs(v: In, @builtin(instance_index) i: u32) -> Cascade {
    return Cascade(light_view_proj * objects[i].world * vec4f(v.pos, 1));
}

fn schlick(r0: vec3f, normal: vec3f, light: vec3f) -> vec3f {
    let f0 = 1 - saturate(dot(normal, light));
    return r0 + (1 - r0) * (f0 * f0 * f0 * f0 * f0);
}

fn blinn_phong(strength: vec3f, light: vec3f, normal: vec3f, eye: vec3f, albedo: vec3f, r0: vec3f, shininess: f32) -> vec3f {
    let m = shininess * 256;
    let half = normalize(eye + light);
    let rough = (m + 8) * pow(max(dot(half, normal), 0), m) / 8;
    var spec = schlick(r0, half, light) * rough;
    spec = spec / (spec + 1);
    return (albedo + spec) * strength;
}

fn shadow(pos: vec3f) -> f32 {
    let depth = (frame.view * vec4f(pos, 1)).z;
    if depth >= frame.splits.w { return 1; }
    let at = vec4<bool>(depth >= frame.splits.x, depth >= frame.splits.y, depth >= frame.splits.z, false);
    let cascade = u32(at.x) + u32(at.y) + u32(at.z);
    let p = frame.cascades[cascade] * vec4f(pos, 1);
    let dx = 1 / f32(textureDimensions(shadow_map).x);
    var lit = 0.0;
    for (var y = -1; y <= 1; y++) { for (var x = -1; x <= 1; x++) {
        lit += textureSampleCompareLevel(shadow_map, shadow_sampler, p.xy + vec2f(f32(x), f32(y)) * dx, cascade, p.z);
    } }
    return lit / 9;
}

@fragment fn object_fs(v: Out) -> Picture {
    let o = objects[v.object];
    let albedo = textureSampleBias(diffuse_map, linear_wrap, v.uv, frame.extra.x).rgb * o.albedo.rgb;
    let normal = normalize(v.normal);
    let eye = normalize(frame.eye.xyz - v.pos);
    let r0 = o.material.rgb;
    let rough = o.material.a;
    var result = vec3f(0);
    for (var i = 0u; i < frame.count.x; i++) {
        let l = frame.lights[i];
        if l.kind.x == 0 {
            let strength = l.strength * max(dot(-l.direction, normal), 0);
            result += shadow(v.pos) * blinn_phong(strength, -l.direction, normal, eye, albedo, r0, 1 - rough);
            continue;
        }
        let to = l.position - v.pos;
        let d = length(to);
        if d > l.end { continue; }
        let dir = to / d;
        var strength = l.strength * max(dot(dir, normal), 0) * saturate((l.end - d) / (l.end - l.start));
        if l.kind.x == 2 { strength *= pow(max(dot(-dir, l.direction), 0), l.spot); }
        result += blinn_phong(strength, dir, normal, eye, albedo, r0, 1 - rough);
    }
    let r = reflect(-eye, normal);
    let mirrored = textureSampleLevel(sky_map, linear_wrap, r, 0).rgb;
    let color = vec3f(0.25, 0.25, 0.35) * albedo + result + rough * schlick(r0, normal, r) * mirrored;
    return Picture(vec4f(color, 1), motion(v.now, v.before), v.clip.z);
}

// ToneMapping.hlsl: Reinhard and gamma
@group(0) @binding(0) var finished: texture_2d<f32>;
@vertex fn tone_vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(f32(i & 1) * 4 - 1, f32(i >> 1) * 4 - 1, 0, 1);
}
@fragment fn tone_fs(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let c = max(textureLoad(finished, vec2u(at.xy), 0).rgb, vec3f(0));
    return vec4f(pow(c / (c + 1), vec3f(1 / 2.2)), 1);
}

struct Sky { @builtin(position) clip: vec4f, @location(0) dir: vec3f }
@vertex fn sky_vs(@builtin(vertex_index) i: u32) -> Sky {
    let xy = vec2f(f32(i & 1) * 4 - 1, f32(i >> 1) * 4 - 1);
    let far = frame.sky * vec4f(xy, 1, 1);
    return Sky(vec4f(xy, 1, 1), far.xyz / far.w);
}
@fragment fn sky_fs(v: Sky) -> Picture {
    let moved = motion(frame.now * vec4f(v.dir, 0), frame.before * vec4f(v.dir, 0));
    if frame.count.y == 0 { return Picture(vec4f(frame.background.rgb, 1), moved, 1); }
    return Picture(vec4f(textureSampleLevel(sky_map, linear_wrap, v.dir, 0).rgb, 1), moved, 1);
}
