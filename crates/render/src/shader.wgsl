struct Globals {
    view_proj: mat4x4<f32>,
    light_view_proj: mat4x4<f32>,
    // w = time in seconds
    camera_pos: vec4<f32>,
    // xyz = direction sunlight travels, w = 1 if shadows are on
    sun_dir: vec4<f32>,
    sun_color: vec4<f32>,
    sky_ambient: vec4<f32>,
    ground_ambient: vec4<f32>,
    // rgb = fog colour (linear), a = fog density
    fog: vec4<f32>,
    // x = 1 / shadow map size
    shadow_params: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(1) @binding(0) var shadow_map: texture_depth_2d;
@group(1) @binding(1) var shadow_sampler: sampler_comparison;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal_ao: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) m0: vec4<f32>,
    @location(4) m1: vec4<f32>,
    @location(5) m2: vec4<f32>,
    @location(6) m3: vec4<f32>,
    @location(7) tint: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) ao: f32,
    @location(4) variation: f32,
    @location(5) water: f32,
};

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return pow(max(c, vec3<f32>(0.0)), vec3<f32>(2.2));
}

fn model_matrix(v: VsIn) -> mat4x4<f32> {
    return mat4x4<f32>(v.m0, v.m1, v.m2, v.m3);
}

@vertex
fn vs_main(v: VsIn) -> VsOut {
    let model = model_matrix(v);
    let world = model * vec4<f32>(v.position, 1.0);
    var o: VsOut;
    o.clip = g.view_proj * world;
    o.world_pos = world.xyz;
    // Models are rigid (rotation + uniform-ish scale), so the upper 3x3 is fine for normals.
    o.normal = normalize((model * vec4<f32>(v.normal_ao.xyz, 0.0)).xyz);
    // Vertex colours are already linear; instance tints are sRGB.
    o.color = v.color.rgb * srgb_to_linear(v.tint.rgb);
    o.ao = v.normal_ao.w;
    o.variation = v.tint.a;
    o.water = select(0.0, 1.0, v.color.a < 0.9);
    return o;
}

@vertex
fn vs_shadow(v: VsIn) -> @builtin(position) vec4<f32> {
    return g.light_view_proj * model_matrix(v) * vec4<f32>(v.position, 1.0);
}

fn hash3(p: vec3<f32>) -> f32 {
    let q = fract(p * vec3<f32>(0.1031, 0.1030, 0.0973));
    let r = q + dot(q, q.yxz + 33.33);
    return fract((r.x + r.y) * r.z);
}

/// 1 = fully lit, 0 = in shadow. 3x3 PCF on a hardware-filtered comparison sampler.
fn sun_visibility(world_pos: vec3<f32>, n: vec3<f32>) -> f32 {
    if (g.sun_dir.w < 0.5) {
        return 1.0;
    }
    let p = g.light_view_proj * vec4<f32>(world_pos + n * 0.06, 1.0);
    let ndc = p.xyz / p.w;
    let uv = ndc.xy * vec2<f32>(0.5, -0.5) + 0.5;
    if (any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z > 1.0) {
        return 1.0;
    }
    let texel = g.shadow_params.x;
    var lit = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let o = vec2<f32>(f32(x), f32(y)) * texel;
            lit += textureSampleCompareLevel(shadow_map, shadow_sampler, uv + o, ndc.z - 0.0015);
        }
    }
    return lit / 9.0;
}

@fragment
fn fs_main(i: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(shade(i, i.variation), 1.0);
}

// See-through draws (blueprints): lit like everything else, no colour variation; the instance
// tint's alpha is the opacity.
@fragment
fn fs_ghost(i: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(shade(i, 0.0), i.variation);
}

fn shade(i: VsOut, variation: f32) -> vec3<f32> {
    let n = normalize(i.normal);
    var albedo = i.color;

    // Subtle per-block colour variation so large flat areas don't look like plastic.
    if (variation > 0.0) {
        let cell = floor(i.world_pos - n * 0.01);
        albedo *= 1.0 + (hash3(cell) - 0.5) * 0.14 * variation;
    }

    let time = g.camera_pos.w;
    if (i.water > 0.5) {
        let w = sin(i.world_pos.x * 1.3 + time * 1.4) * sin(i.world_pos.z * 1.1 - time * 1.1);
        albedo *= 0.92 + 0.08 * w;
    }

    let sun = -g.sun_dir.xyz;
    let ndl = max(dot(n, sun), 0.0);
    let vis = sun_visibility(i.world_pos, n);
    let ambient = mix(g.ground_ambient.rgb, g.sky_ambient.rgb, n.y * 0.5 + 0.5);
    let ao = i.ao;
    var rgb = albedo * (ambient * ao + g.sun_color.rgb * ndl * vis * (0.55 + 0.45 * ao));

    if (i.water > 0.5) {
        let view = normalize(g.camera_pos.xyz - i.world_pos);
        let ripple = vec3<f32>(
            0.08 * sin(i.world_pos.x * 2.1 + time * 2.0),
            1.0,
            0.08 * cos(i.world_pos.z * 1.7 - time * 1.6),
        );
        let wn = normalize(ripple);
        let spec = pow(max(dot(reflect(-sun, wn), view), 0.0), 80.0);
        rgb += g.sun_color.rgb * spec * 0.5 * vis;
    }

    let dist = distance(i.world_pos, g.camera_pos.xyz);
    let fog = 1.0 - exp(-pow(dist * g.fog.a, 2.0));
    return mix(rgb, g.fog.rgb, clamp(fog, 0.0, 1.0));
}
