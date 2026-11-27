struct Globals {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    sun_dir: vec4<f32>,
    // rgb = fog colour, a = fog density
    fog: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;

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
    @location(2) color: vec4<f32>,
    @location(3) ao: f32,
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
    let model = mat4x4<f32>(v.m0, v.m1, v.m2, v.m3);
    let world = model * vec4<f32>(v.position, 1.0);
    var o: VsOut;
    o.clip = g.view_proj * world;
    o.world_pos = world.xyz;
    // Models are rigid (rotation + uniform scale), so the upper 3x3 is fine for normals.
    o.normal = normalize((model * vec4<f32>(v.normal_ao.xyz, 0.0)).xyz);
    o.color = v.color * v.tint;
    o.ao = v.normal_ao.w;
    return o;
}

@fragment
fn fs_main(i: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(i.normal);
    let sun = max(dot(n, -g.sun_dir.xyz), 0.0);
    let sky = 0.5 + 0.5 * n.y;
    let light = 0.25 + 0.2 * sky + 0.75 * sun;
    var rgb = i.color.rgb * light * mix(0.55, 1.0, i.ao);

    let dist = distance(i.world_pos, g.camera_pos.xyz);
    let fog = 1.0 - exp(-pow(dist * g.fog.a, 2.0));
    rgb = mix(rgb, g.fog.rgb, clamp(fog, 0.0, 1.0));
    return vec4<f32>(rgb, i.color.a);
}
