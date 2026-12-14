// MagLabel 3D preview shader: a small physically based model close to three.js
// MeshStandardMaterial with the Electron app's studio lights, a shadow map for the key light,
// the Z-slice clipping plane and ACES filmic tone mapping.

struct Globals {
    view_proj: mat4x4<f32>,
    light_vp: mat4x4<f32>,
    cam_pos: vec4<f32>,
    // x: slice height (fragments above it are clipped), y: 1 = perspective, z: exposure
    params: vec4<f32>,
};

struct Object {
    // linear rgb + opacity
    color: vec4<f32>,
    // x: roughness, y: metalness, z: mode (0 lit, 1 shadow catcher, 2 unlit, not tone mapped), w: clip (1 = slice applies)
    mat: vec4<f32>,
    // rgb emissive (linear), w: receives shadow
    emissive: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var shadow_tex: texture_depth_2d;
@group(0) @binding(2) var shadow_samp: sampler_comparison;
@group(1) @binding(0) var<uniform> o: Object;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) light_clip: vec4<f32>,
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
    var out: VsOut;
    out.clip = g.view_proj * vec4<f32>(v.pos, 1.0);
    out.world = v.pos;
    out.normal = v.normal;
    out.light_clip = g.light_vp * vec4<f32>(v.pos, 1.0);
    return out;
}

@vertex
fn vs_shadow(v: VsIn) -> @builtin(position) vec4<f32> {
    return g.light_vp * vec4<f32>(v.pos, 1.0);
}

const PI: f32 = 3.141592653589793;

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3<f32>(2.4)), c / 12.92, c <= vec3<f32>(0.04045));
}

fn d_ggx(a: f32, ndh: f32) -> f32 {
    let a2 = a * a;
    let d = ndh * ndh * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d);
}

fn v_smith(a: f32, ndl: f32, ndv: f32) -> f32 {
    let a2 = a * a;
    let gv = ndl * sqrt(a2 + (1.0 - a2) * ndv * ndv);
    let gl = ndv * sqrt(a2 + (1.0 - a2) * ndl * ndl);
    return 0.5 / max(gv + gl, 1e-6);
}

fn direct(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, radiance: vec3<f32>, diffuse: vec3<f32>, f0: vec3<f32>, rough: f32) -> vec3<f32> {
    let ndl = clamp(dot(n, l), 0.0, 1.0);
    let irradiance = ndl * radiance;
    let h = normalize(l + v);
    let ndh = clamp(dot(n, h), 0.0, 1.0);
    let ndv = clamp(dot(n, v), 0.0, 1.0);
    let vdh = clamp(dot(v, h), 0.0, 1.0);
    let a = rough * rough;
    let fresnel = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - vdh, 5.0);
    let spec = fresnel * (v_smith(a, ndl, ndv) * d_ggx(a, ndh));
    return irradiance * (diffuse / PI + spec);
}

fn aces(c_in: vec3<f32>) -> vec3<f32> {
    let input_m = mat3x3<f32>(
        vec3<f32>(0.59719, 0.07600, 0.02840),
        vec3<f32>(0.35458, 0.90834, 0.13383),
        vec3<f32>(0.04823, 0.01566, 0.83777)
    );
    let output_m = mat3x3<f32>(
        vec3<f32>(1.60475, -0.10208, -0.00327),
        vec3<f32>(-0.53108, 1.10813, -0.07276),
        vec3<f32>(-0.07367, -0.00605, 1.07602)
    );
    var c = c_in * g.params.z / 0.6;
    c = input_m * c;
    let a = c * (c + 0.0245786) - 0.000090537;
    let b = c * (0.983729 * c + 0.4329510) + 0.238081;
    c = output_m * (a / b);
    return clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
}

fn shadow_visibility(light_clip: vec4<f32>) -> f32 {
    let p = light_clip.xyz / light_clip.w;
    let uv = vec2<f32>(p.x * 0.5 + 0.5, -p.y * 0.5 + 0.5);
    let depth = p.z - 0.0015;
    let texel = 1.0 / 2048.0;
    var sum = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            sum = sum + textureSampleCompareLevel(shadow_tex, shadow_samp, uv + vec2<f32>(f32(x), f32(y)) * texel * 1.5, depth);
        }
    }
    let inside = uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0 && p.z <= 1.0;
    return select(1.0, sum / 9.0, inside);
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    if (o.mat.w > 0.5 && in.world.z > g.params.x) {
        discard;
    }
    let vis = shadow_visibility(in.light_clip);
    let mode = o.mat.z;

    if (mode > 0.5 && mode < 1.5) {
        // shadow catcher: black, alpha from the key light's shadow
        return vec4<f32>(0.0, 0.0, 0.0, o.color.a * (1.0 - vis));
    }
    if (mode > 1.5) {
        // unlit (the grid): three.js GridHelper is not tone mapped
        return o.color;
    }

    var n = normalize(in.normal);
    if (!front) {
        n = -n;
    }
    var v = normalize(g.cam_pos.xyz - in.world);
    if (g.params.y < 0.5) {
        // orthographic: view direction is the camera's forward axis
        v = normalize(g.cam_pos.xyz);
    }
    let albedo = o.color.rgb;
    let metal = o.mat.y;
    let rough = max(o.mat.x, 0.045);
    let diffuse = albedo * (1.0 - metal);
    let f0 = mix(vec3<f32>(0.04), albedo, metal);

    let key_vis = mix(1.0, vis, o.emissive.w);
    var col = vec3<f32>(0.0);
    // key, fill and rim directional lights (direction towards the light, colour × intensity)
    col = col + key_vis * direct(n, v, normalize(vec3<f32>(45.0, -55.0, 85.0)), vec3<f32>(1.35), diffuse, f0, rough);
    col = col + direct(n, v, normalize(vec3<f32>(-60.0, 45.0, 45.0)), srgb_to_linear(vec3<f32>(0.576, 0.773, 0.992)) * 0.45, diffuse, f0, rough);
    col = col + direct(n, v, normalize(vec3<f32>(0.0, 60.0, -30.0)), srgb_to_linear(vec3<f32>(0.204, 0.827, 0.6)) * 0.25, diffuse, f0, rough);
    // hemisphere light (sky above, ground below)
    let sky = srgb_to_linear(vec3<f32>(0.859, 0.918, 0.996));
    let ground = srgb_to_linear(vec3<f32>(0.118, 0.161, 0.231));
    let hemi = mix(ground, sky, 0.5 * n.z + 0.5) * 0.85;
    col = col + hemi * diffuse / PI;
    col = col + o.emissive.rgb;
    return vec4<f32>(aces(col), o.color.a);
}
