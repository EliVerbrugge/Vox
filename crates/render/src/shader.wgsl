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
    // x = 1 / shadow map size, y = 1 with fine textures, z = blocks a pixel covers per block away
    shadow_params: vec4<f32>,
    // x = point lights in use
    light_info: vec4<f32>,
    // xyz = position, w = radius
    light_pos: array<vec4<f32>, 48>,
    // rgb = colour (linear)
    light_color: array<vec4<f32>, 48>,
    // x, z = centre, y = radius (0: none), w = top: world geometry inside isn't drawn (x-ray)
    cutaway: vec4<f32>,
    // The ground mask: xy = world x, z of its corner, zw = 1 / its world width, depth (0: none)
    ground_mask: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
@group(1) @binding(0) var shadow_map: texture_depth_2d;
@group(1) @binding(1) var shadow_sampler: sampler_comparison;
@group(2) @binding(0) var ground_mask: texture_2d<f32>;
@group(2) @binding(1) var ground_sampler: sampler;

// How much of the world shows at `p` under the ground mask: 1 lit, 0.5 faded, 0 under mist.
fn mask_at(p: vec3<f32>) -> f32 {
    if (g.ground_mask.z <= 0.0) {
        return 1.0;
    }
    let uv = (p.xz - g.ground_mask.xy) * g.ground_mask.zw;
    return textureSampleLevel(ground_mask, ground_sampler, uv, 0.0).r;
}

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
    // Vertex colours are linear, and so are instance tints by now (made so once on the CPU).
    o.color = v.color.rgb * v.tint.rgb;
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
    // X-ray: the world (drawn with colour variation; units aren't) is cut away above the
    // cutaway's top, inside its radius.
    if g.cutaway.y > 0.0 && i.variation > 0.5 && i.world_pos.y > g.cutaway.w + 0.01
        && distance(i.world_pos.xz, g.cutaway.xz) < g.cutaway.y {
        discard;
    }
    return vec4<f32>(shade(i, i.variation), 1.0);
}

// While the world is cut away: the backs of faces show too, as dark rock (the inside of solid
// ground, seen through the cut), and the fronts as usual.
@fragment
fn fs_xray(i: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    if g.cutaway.y > 0.0 && i.variation > 0.5 && i.world_pos.y > g.cutaway.w + 0.01
        && distance(i.world_pos.xz, g.cutaway.xz) < g.cutaway.y {
        discard;
    }
    if !front {
        return vec4<f32>(0.035, 0.03, 0.028, 1.0);
    }
    return vec4<f32>(shade(i, i.variation), 1.0);
}

// See-through draws (blueprints): lit like everything else, no colour variation; the instance
// tint's alpha is the opacity.
@fragment
fn fs_ghost(i: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(shade(i, 0.0), i.variation);
}

// Light from the point lights (lamps, torches) reaching a surface at `p` with normal `n`:
// smooth falloff to zero at each light's radius, brighter on faces turned toward it.
fn point_lights(p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    var sum = vec3<f32>(0.0);
    let count = u32(g.light_info.x);
    for (var k = 0u; k < count; k++) {
        let lp = g.light_pos[k];
        let to = lp.xyz - p;
        let d = length(to);
        if (d >= lp.w) {
            continue;
        }
        let fall = 1.0 - d / lp.w;
        let facing = 0.35 + 0.65 * max(dot(n, to / max(d, 0.001)), 0.0);
        sum += g.light_color[k].rgb * fall * fall * facing;
    }
    return sum;
}

fn hash2(p: vec2<f32>) -> f32 {
    return hash3(vec3<f32>(p, 7.0));
}

// Smooth value noise in 0..1 (bilinear between hashed lattice points, eased).
fn vnoise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash2(i);
    let b = hash2(i + vec2<f32>(1.0, 0.0));
    let c = hash2(i + vec2<f32>(0.0, 1.0));
    let d = hash2(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

// Drifting noise swell: two octaves moving in different directions.
fn water_noise(p: vec2<f32>, t: f32) -> f32 {
    return vnoise(p * 0.23 + vec2<f32>(t * 0.05, t * 0.031)) * 0.65 + vnoise(p * 0.61 - vec2<f32>(t * 0.083, -t * 0.047)) * 0.35;
}

// Water height field at `p` (world xz) and time `t`: x = height scaled to 0..1, yz = slope
// (d/dx, d/dz). Five wave trains whose directions and wavelengths don't line up (so the
// pattern never visibly repeats), over a slowly drifting noise swell.
fn water_waves(p: vec2<f32>, t: f32) -> vec3<f32> {
    var h = 0.0;
    var grad = vec2<f32>(0.0);
    var dirs = array<vec2<f32>, 5>(vec2<f32>(0.80, 0.60), vec2<f32>(-0.47, 0.88), vec2<f32>(0.21, -0.98), vec2<f32>(-0.93, -0.37), vec2<f32>(0.62, -0.79));
    var freq = array<f32, 5>(0.37, 0.71, 1.13, 1.57, 2.39);
    var amp = array<f32, 5>(0.10, 0.07, 0.045, 0.03, 0.018);
    var speed = array<f32, 5>(0.9, 1.4, 1.9, 2.3, 3.1);
    // (The swell varies each train's strength from place to place.)
    let swell = water_noise(p, t);
    for (var k = 0; k < 5; k++) {
        let phase = dot(dirs[k], p) * freq[k] + t * speed[k] + swell * 2.4;
        let a = amp[k] * (0.55 + 0.9 * swell);
        h += a * sin(phase);
        grad += dirs[k] * (a * freq[k] * cos(phase));
    }
    // Slope of the swell itself (finite difference).
    let e = 0.35;
    let sx = water_noise(p + vec2<f32>(e, 0.0), t) - swell;
    let sz = water_noise(p + vec2<f32>(0.0, e), t) - swell;
    grad += vec2<f32>(sx, sz) / e * 0.12;
    // h is within about +-0.37: map to 0..1.
    return vec3<f32>(clamp(h / 0.74 + 0.5, 0.0, 1.0), grad.x, grad.y);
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

// A surface up close (fine textures): its colour `c` with grain in texels of a quarter, an
// eighth and a sixteenth of a block, after its kind: blades, pebbles, cracks, leaves, wood grain. Texels
// smaller than a pixel fade out, so nothing shimmers far off.
fn fine_texture(kind: u32, c: vec3<f32>, p: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let to_eye = g.camera_pos.xyz - p;
    let dist = length(to_eye);
    // How much of a block a pixel covers here, more at a slant.
    let cover = dist * g.shadow_params.z / clamp(abs(dot(n, to_eye)) / max(dist, 0.001), 0.35, 1.0);
    let w4 = 1.0 - smoothstep(0.14, 0.30, cover);
    if (w4 <= 0.0) {
        return c;
    }
    let w8 = 1.0 - smoothstep(0.08, 0.17, cover);
    let w16 = 1.0 - smoothstep(0.045, 0.09, cover);
    let a = abs(n);
    let top = a.y > a.x && a.y > a.z;
    var uv = vec2<f32>(p.x, p.y);
    if (top) {
        uv = p.xz;
    } else if (a.x > a.z) {
        uv = vec2<f32>(p.z, p.y);
    }
    // (Different on each layer and side, so neighbouring faces don't repeat each other.)
    let salt = floor(dot(p, a)) * 13.0;
    let r4 = (hash2(floor(uv * 4.0) + salt + 9.0) - 0.5) * w4;
    let t8 = floor(uv * 8.0);
    let t16 = floor(uv * 16.0);
    let r8 = hash2(t8 + salt) - 0.5;
    let r16 = hash2(t16 + salt + 5.0) - 0.5;
    // Where this texel is, for patterns with a shape of their own.
    let at = (t16 + 0.5) / 16.0;
    var m = 1.0;
    switch kind {
        case 1u, 3u, 4u, 5u: {
            // Dressed stone and brick: pitted.
            m += r4 * 0.05 + r8 * 0.09 * w8 + (r16 * 0.13 - step(0.45, r16) * 0.14) * w16;
        }
        case 2u, 6u: {
            // Wood: grain in long streaks along the board (up the trunk for bark).
            var along = vec2<f32>(floor(uv.x * 3.0 + hash2(vec2<f32>(t16.y, 1.0)) * 3.0), t16.y);
            if (kind == 6u && !top) {
                along = vec2<f32>(t16.x, floor(uv.y * 3.0 + hash2(vec2<f32>(t16.x, 1.0)) * 3.0));
            }
            m += (hash2(along + salt) - 0.5) * 0.24 * w16 + r8 * 0.05 * w8;
        }
        case 7u: {
            let blades = vec2<f32>(t16.x, floor(uv.y * 8.0 + hash2(vec2<f32>(t16.x, 2.0))));
            let blade = hash2(blades) - 0.5;
            if (top) {
                // Grass: short blades over soft clumps.
                m += (vnoise(uv * 0.8) - 0.5) * 0.22 * w4 + r4 * 0.11 + r8 * 0.12 * w8 + (blade * 0.20 + step(0.44, blade) * 0.20) * w16;
            } else {
                // Its earth, with the turf hanging over the edge.
                let hang = 0.10 + 0.14 * hash2(vec2<f32>(t16.x, salt));
                if (fract(uv.y) > 1.0 - hang) {
                    return mix(c, vec3<f32>(0.15, 0.33, 0.062) * (1.0 + blade * 0.3), w8);
                }
                m += r4 * 0.12 + r8 * 0.18 * w8 + r16 * 0.18 * w16;
            }
        }
        case 8u: {
            // Earth: crumbs, and a pebble here and there.
            m += r4 * 0.12 + r8 * 0.18 * w8 + (r16 * 0.18 + step(0.47, r16) * 0.28) * w16;
        }
        case 9u: {
            // Sand, snow: faint ripples and fine grains.
            m += sin((at.x * 0.5 + at.y + vnoise(at * 0.7) * 1.8) * 9.0) * 0.035 * w8 + r4 * 0.03 + r8 * 0.04 * w8 + r16 * 0.10 * w16;
        }
        case 10u, 11u: {
            // Rock: weathered patches, and thin cracks where two of them meet.
            let patches = vnoise(at * 2.1 + salt);
            let crack = 1.0 - smoothstep(0.0, 0.035, abs(vnoise(at * 1.15 + salt * 1.7) - 0.5));
            m += (patches - 0.5) * 0.22 * w4 + r4 * 0.06 + r8 * 0.08 * w8 + r16 * 0.11 * w16 - crack * 0.24 * w8;
            if (kind == 11u) {
                // Nuggets, catching the light.
                m += step(0.30, r8) * (0.28 + r16 * 0.3) * w8;
            }
        }
        case 12u: {
            // Leaves: bright ones over gaps into the shade.
            m += r4 * 0.26 + r8 * 0.30 * w8 + (r16 * 0.20 - step(0.40, r16) * 0.22) * w16;
        }
        case 13u: {
            // Masonry: half-block courses, every other one offset, each stone its own shade.
            let row = floor(uv.y * 2.0);
            let bu = uv.x + 0.5 * (row - 2.0 * floor(row * 0.5));
            let fu = fract(bu);
            let fv = fract(uv.y * 2.0);
            let joint = max(step(fu, 0.0625), step(fv, 0.125));
            let lit = step(0.875, fv) * (1.0 - joint);
            m += (hash2(vec2<f32>(floor(bu), row) + salt) - 0.5) * 0.14 * w4 + r8 * 0.06 * w8 + r16 * 0.09 * w16;
            m += lit * 0.07 * w8 - joint * 0.24 * w8;
        }
        default: {
            m += r4 * 0.04 + r8 * 0.06 * w8 + r16 * 0.09 * w16;
        }
    }
    return c * m;
}

// Water: a deep blue body that turns turquoise on the wave crests and in shallow-looking
// grazing views, a little sky reflected towards the horizon (Fresnel), small glints where the
// waves catch the sun, and pale streaks down falling water.
fn water_color(i: VsOut, n: vec3<f32>, time: f32, sun: vec3<f32>, vis: f32, ambient: vec3<f32>, ao: f32) -> vec3<f32> {
    let view = normalize(g.camera_pos.xyz - i.world_pos);
    let p = i.world_pos.xz;
    let deep = vec3<f32>(0.035, 0.20, 0.34);
    let shallow = vec3<f32>(0.13, 0.50, 0.58);
    if (n.y <= 0.5) {
        // Falling water: streaks running down, lighter than the pool.
        let along = i.world_pos.x + i.world_pos.z;
        let streak = 0.5 + 0.5 * sin(along * 11.0 + sin(i.world_pos.y * 0.9 - time * 1.5) * 2.0 + i.world_pos.y * 2.0 + time * 7.0);
        let base = mix(shallow, vec3<f32>(0.80, 0.92, 0.98), streak * 0.55);
        return base * (ambient * ao * 1.3 + g.sun_color.rgb * 0.25 * vis + point_lights(i.world_pos, n) * 0.5);
    }
    let w = water_waves(p, time);
    let wn = normalize(vec3<f32>(-w.y * 1.3, 1.0, -w.z * 1.3));
    let ndv = max(dot(wn, view), 0.0);
    // Looking straight down you see deep, clear water; at a slant and over crests it's brighter.
    var body = mix(shallow, deep, smoothstep(0.25, 0.95, ndv));
    body = mix(body, shallow, smoothstep(0.6, 1.0, w.x) * 0.3);
    body *= 0.94 + 0.12 * w.x;
    var rgb = body * (ambient * ao * 1.15 + g.sun_color.rgb * max(dot(wn, sun), 0.0) * vis * 0.3 + point_lights(i.world_pos, n) * 0.5);
    // Sky in the water, more of it at a grazing angle (tinted blue, never white).
    let fres = 0.02 + 0.98 * pow(1.0 - ndv, 5.0);
    let sky = g.sky_ambient.rgb * vec3<f32>(0.85, 1.05, 1.4) * 1.5;
    rgb = mix(rgb, sky, clamp(fres, 0.0, 0.75));
    // A soft sun streak, and small sharp glints that twinkle where waves face the sun.
    let r = reflect(-sun, wn);
    let align = max(dot(r, view), 0.0);
    rgb += g.sun_color.rgb * pow(align, 220.0) * 0.16 * vis;
    // (Each glint somewhere random in its cell, and few of them: no visible grid.)
    let cp = p * 5.0;
    let cell = floor(cp);
    let tw = floor(time * 2.0 + hash2(cell) * 10.0);
    let spot = vec2<f32>(hash3(vec3<f32>(cell, tw + 3.0)), hash3(vec3<f32>(cell, tw + 5.0))) * 0.6 + 0.2;
    let dot_mask = 1.0 - smoothstep(0.06, 0.14, length(fract(cp) - spot));
    let spark = step(0.992, hash3(vec3<f32>(cell, tw))) * dot_mask;
    rgb += g.sun_color.rgb * spark * smoothstep(0.82, 0.97, align) * 1.1 * vis;
    return rgb;
}

fn shade(i: VsOut, variation: f32) -> vec3<f32> {
    let n = normalize(i.normal);
    var albedo = i.color;

    // Detailed models of things built in the world (variation 0.75: `MODEL_VARIATION`) are
    // cut away and masked as the world is, but carry their own detail: no per-block variation
    // or fine texture.
    let detailed = variation > 0.6 && variation < 0.9;

    // Subtle per-block colour variation so large flat areas don't look like plastic.
    if (variation > 0.0 && !detailed) {
        let cell = floor(i.world_pos - n * 0.01);
        albedo *= 1.0 + (hash3(cell) - 0.5) * 0.14 * variation;
    }

    if (i.pattern > 0.5) {
        albedo *= surface_pattern(u32(i.pattern), i.world_pos - n * 0.01, n);
    }

    if (g.shadow_params.y > 0.5 && variation > 0.0 && !detailed && i.water < 0.5) {
        albedo = fine_texture(u32(i.pattern), albedo, i.world_pos - n * 0.01, n);
    }

    let time = g.camera_pos.w;
    let sun = -g.sun_dir.xyz;
    let vis = sun_visibility(i.world_pos, n);
    let ambient = mix(g.ground_ambient.rgb, g.sky_ambient.rgb, n.y * 0.5 + 0.5);
    let ao = i.ao;

    var rgb: vec3<f32>;
    if (i.water > 0.5) {
        rgb = water_color(i, n, time, sun, vis, ambient, ao);
    } else {
        let ndl = max(dot(n, sun), 0.0);
        rgb = albedo * (ambient * ao + g.sun_color.rgb * ndl * vis * (0.55 + 0.45 * ao) + point_lights(i.world_pos, n) * (0.6 + 0.4 * ao));
    }

    // Under the ground mask (the world only): faded where it's half, under drifting mist where
    // it's nothing.
    if (variation > 0.0 && g.ground_mask.z > 0.0) {
        let p = i.world_pos.xz;
        // (Its edges waver a little, so they don't follow the blocks.)
        let waver = vec2<f32>(vnoise(p * 0.22 + time * 0.10), vnoise(p.yx * 0.22 - time * 0.08)) - 0.5;
        let m = mask_at(i.world_pos + vec3<f32>(waver.x, 0.0, waver.y) * 3.0);
        if (m < 0.995) {
            let drift = vec2<f32>(time * 0.35, time * 0.16);
            let mist = vnoise(p * 0.045 + drift * 0.10) * 0.65 + vnoise(p * 0.13 - drift * 0.12) * 0.35;
            rgb = under_mask(rgb, m, mist);
        }
    }

    let dist = distance(i.world_pos, g.camera_pos.xyz);
    let fog = 1.0 - exp(-pow(dist * g.fog.a, 2.0));
    return mix(rgb, g.fog.rgb, clamp(fog, 0.0, 1.0));
}

// A lit colour of the world as the ground mask shows it: `m` 1 as it is; 0.5 faded, cool and
// dim; 0 under mist, with a hint of the lie of the land. `mist` (0..1): how thick it is here.
// The mist takes the light of the hour (the sky's).
fn under_mask(rgb: vec3<f32>, m: f32, mist: f32) -> vec3<f32> {
    let grey = dot(rgb, vec3<f32>(0.299, 0.587, 0.114));
    let faded = mix(vec3<f32>(grey), rgb, 0.35) * vec3<f32>(0.44, 0.49, 0.60);
    let seen = mix(faded, rgb, smoothstep(0.52, 1.0, m));
    let sky = dot(g.sky_ambient.rgb, vec3<f32>(0.299, 0.587, 0.114));
    let cloud = vec3<f32>(0.20, 0.26, 0.36) * sky * (0.45 + 0.75 * mist) + grey * 0.06;
    return mix(cloud, seen, smoothstep(0.02, 0.48, m));
}

// Simple shading, for rendering without a GPU (the low setting): the block's colour lit by
// sun, sky and point lights, with its ambient occlusion, the ground mask and fog. None of the
// decoration (colour variation, surface patterns, waves, glints): on a CPU every pixel's
// instructions count, and where neighbouring pixels branch differently both ways are run.
// Lit at the corners: faces are flat and sunlight is linear in the corners' occlusion, so that
// is what lighting each pixel gives (point lights and fog nearly so), and each pixel only
// interpolates a colour.
struct SimpleOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rgb: vec3<f32>,
    // x, z: where (for the ground mask); y: fog amount
    @location(1) place: vec3<f32>,
    // Under the ground mask (the world, not units)
    @location(2) @interpolate(flat) masked: f32,
};

@vertex
fn vs_simple(v: VsIn) -> SimpleOut {
    let model = model_matrix(v);
    let world = model * vec4<f32>(v.position, 1.0);
    var o: SimpleOut;
    o.clip = g.view_proj * world;
    let n = (model * vec4<f32>(v.normal_ao.xyz, 0.0)).xyz;
    let ao = v.normal_ao.w;
    let sun = -g.sun_dir.xyz;
    let ambient = mix(g.ground_ambient.rgb, g.sky_ambient.rgb, n.y * 0.5 + 0.5);
    // Water as one deep blue.
    let albedo = select(v.color.rgb * v.tint.rgb, vec3<f32>(0.07, 0.30, 0.44), v.color.a < 0.9);
    var light = ambient * ao + g.sun_color.rgb * max(dot(n, sun), 0.0) * (0.55 + 0.45 * ao);
    if (g.light_info.x > 0.0) {
        light += point_lights(world.xyz, n) * (0.6 + 0.4 * ao);
    }
    o.rgb = albedo * light;
    // (The same fog as `shade`: exp(-(d·a)²), from the squared distance.)
    let d = world.xyz - g.camera_pos.xyz;
    o.place = vec3<f32>(world.x, clamp(1.0 - exp(-dot(d, d) * g.fog.a * g.fog.a), 0.0, 1.0), world.z);
    o.masked = select(0.0, 1.0, v.tint.a > 0.0 && g.ground_mask.z > 0.0);
    return o;
}

@fragment
fn fs_simple(i: SimpleOut) -> @location(0) vec4<f32> {
    var rgb = i.rgb;
    if (i.masked > 0.5) {
        let m = mask_at(vec3<f32>(i.place.x, 0.0, i.place.z));
        rgb = under_mask(rgb, m, 0.5);
    }
    return vec4<f32>(mix(rgb, g.fog.rgb, i.place.y), 1.0);
}
