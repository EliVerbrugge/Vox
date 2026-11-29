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
    @location(6) @interpolate(flat) pattern: f32,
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
    // Opaque alpha below 255 selects a surface pattern (see `Pattern`).
    o.pattern = select(round((1.0 - v.color.a) * 255.0), 0.0, v.color.a < 0.9);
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

fn hash2(p: vec2<f32>) -> f32 {
    return hash3(vec3<f32>(p, 7.0));
}

// Brightness multiplier for a surface pattern at a point on a face (block units).
// 1 bricks, 2 planks, 3 tiles, 4 cobbles, 5 framed stone, 6 bark.
fn surface_pattern(kind: u32, p: vec3<f32>, n: vec3<f32>) -> f32 {
    let a = abs(n);
    let top = a.y > a.x && a.y > a.z;
    // Face coordinates: u runs along the face, v up it (or across, on top faces).
    var uv = vec2<f32>(p.x, p.y);
    if (top) {
        uv = vec2<f32>(p.x, p.z);
    } else if (a.x > a.z) {
        uv = vec2<f32>(p.z, p.y);
    }
    let u = uv.x;
    let v = uv.y;
    switch kind {
        case 1u: {
            // Bricks: four courses a block, half-block bricks, every other course offset.
            let row = floor(v * 4.0);
            let bu = u * 2.0 + 0.5 * (row - 2.0 * floor(row * 0.5));
            let fu = fract(bu);
            let fv = fract(v * 4.0);
            if (fu < 0.06 || fv < 0.14) {
                return 0.68;
            }
            return 1.0 + (hash2(vec2<f32>(floor(bu), row)) - 0.5) * 0.2;
        }
        case 2u: {
            // Planks: four boards a block, with staggered butt joints and a little grain.
            let row = floor(v * 4.0);
            let fv = fract(v * 4.0);
            let shift = hash2(vec2<f32>(row, 3.0));
            let fu = fract(u * 0.5 + shift);
            if (fv < 0.09 || fu < 0.025) {
                return 0.66;
            }
            let grain = 0.04 * sin(u * 37.0 + shift * 20.0 + sin(v * 9.0) * 2.0);
            return 1.0 + grain + (hash2(vec2<f32>(row, floor(u * 0.5 + shift))) - 0.5) * 0.22;
        }
        case 3u: {
            // Tiles: a 2×2 grid with grout lines.
            let f = fract(uv * 2.0);
            if (min(f.x, f.y) < 0.06 || max(f.x, f.y) > 0.94) {
                return 0.74;
            }
            return 1.0 + (hash2(floor(uv * 2.0)) - 0.5) * 0.14;
        }
        case 4u: {
            // Cobbles: jittered cells (Voronoi); mortar where two cells meet, stones domed.
            let s = uv * 3.0;
            let cell = floor(s);
            var f1 = 9.0;
            var f2 = 9.0;
            var id = cell;
            for (var j = -1; j <= 1; j++) {
                for (var k = -1; k <= 1; k++) {
                    let c = cell + vec2<f32>(f32(j), f32(k));
                    let pt = c + vec2<f32>(hash2(c), hash2(c + 17.0)) * 0.8 + 0.1;
                    let d = distance(s, pt);
                    if (d < f1) {
                        f2 = f1;
                        f1 = d;
                        id = c;
                    } else if (d < f2) {
                        f2 = d;
                    }
                }
            }
            if (f2 - f1 < 0.09) {
                return 0.62;
            }
            return (1.0 + (hash2(id) - 0.5) * 0.26) * (1.05 - f1 * 0.22);
        }
        case 5u: {
            // Framed: one dressed stone per block, with a groove and a bevelled edge.
            let f = fract(uv);
            let d = min(min(f.x, 1.0 - f.x), min(f.y, 1.0 - f.y));
            if (d < 0.04) {
                return 0.7;
            }
            if (d < 0.11) {
                return 1.1;
            }
            return 1.0;
        }
        case 6u: {
            // Bark: wavy vertical ridges on the sides, growth rings on top.
            if (top) {
                let r = length(fract(uv) - 0.5);
                return 0.9 + 0.1 * sin(r * 45.0);
            }
            return 0.82 + 0.18 * abs(sin(u * 22.0 + sin(v * 5.0) * 1.4));
        }
        default: {
            return 1.0;
        }
    }
}

fn shade(i: VsOut, variation: f32) -> vec3<f32> {
    let n = normalize(i.normal);
    var albedo = i.color;

    // Subtle per-block colour variation so large flat areas don't look like plastic.
    if (variation > 0.0) {
        let cell = floor(i.world_pos - n * 0.01);
        albedo *= 1.0 + (hash3(cell) - 0.5) * 0.14 * variation;
    }

    if (i.pattern > 0.5) {
        albedo *= surface_pattern(u32(i.pattern), i.world_pos - n * 0.01, n);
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
