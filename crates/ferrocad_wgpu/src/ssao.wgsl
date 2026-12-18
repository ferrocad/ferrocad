// The half-resolution SSAO pass.
//
// The depth prepass rendered the main view's lit solids into `depth_tex`. This
// full-screen pass reconstructs world positions from that depth, derives a world normal
// from the screen-space neighbours, and integrates an 8-tap hemisphere kernel. The
// scene shader samples the result with a linear sampler.

struct SceneStyle {
    canvas_void: vec4<f32>,
    canvas_far: vec4<f32>,
    key: vec4<f32>,
    fill: vec4<f32>,
    rim: vec4<f32>,
    params: vec4<f32>,
    eye: vec4<f32>,
    view_to_eye: vec4<f32>,
    shadow_view_proj: mat4x4<f32>,
    shadow_params: vec4<f32>,
    ao_inv_view_proj: mat4x4<f32>,
    // `[enabled, radius_world, bias, strength]`
    ao_params: vec4<f32>,
    // `[roughness, metallic, env_scale, fresnel_rim]` (unused here; keeps the block layout shared).
    surface: vec4<f32>,
    ambient_sky: vec4<f32>,
    ambient_ground: vec4<f32>,
};

@group(0) @binding(0) var<uniform> style: SceneStyle;
@group(1) @binding(0) var depth_tex: texture_depth_2d;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    var corners = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let point = corners[index];
    var out: VertexOut;
    out.position = vec4<f32>(point, 0.0, 1.0);
    out.uv = vec2<f32>(point.x * 0.5 + 0.5, 0.5 - point.y * 0.5);
    return out;
}

fn load_depth(coord: vec2<i32>, dims: vec2<i32>) -> f32 {
    let clamped = clamp(coord, vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
    return textureLoad(depth_tex, clamped, 0);
}

fn unproject(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let clip = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    let world = style.ao_inv_view_proj * clip;
    return world.xyz / world.w;
}

const SAMPLE_COUNT: i32 = 8;

@fragment
fn fs_main(input: VertexOut) -> @location(0) vec4<f32> {
    if (style.ao_params.x < 0.5) {
        return vec4<f32>(1.0);
    }
    let raw_dims = textureDimensions(depth_tex);
    let dims = vec2<i32>(i32(raw_dims.x), i32(raw_dims.y));
    let pixel = clamp(
        vec2<i32>(input.position.xy),
        vec2<i32>(0, 0),
        dims - vec2<i32>(1, 1),
    );
    let depth = textureLoad(depth_tex, pixel, 0);
    if (depth >= 0.999999) {
        return vec4<f32>(1.0);
    }
    let uv = (vec2<f32>(pixel) + vec2<f32>(0.5)) / vec2<f32>(dims);
    let point = unproject(uv, depth);

    // Reconstruct a world normal from the two half-res neighbours; a silent edge
    // (no geometry) is left unoccluded rather than smeared across a silhouette.
    let right_pixel = pixel + vec2<i32>(1, 0);
    let down_pixel = pixel + vec2<i32>(0, 1);
    let right_depth = load_depth(right_pixel, dims);
    let down_depth = load_depth(down_pixel, dims);
    if (right_depth >= 0.999999 || down_depth >= 0.999999) {
        return vec4<f32>(1.0);
    }
    let right_uv = (vec2<f32>(right_pixel) + vec2<f32>(0.5)) / vec2<f32>(dims);
    let down_uv = (vec2<f32>(down_pixel) + vec2<f32>(0.5)) / vec2<f32>(dims);
    let right = unproject(right_uv, right_depth);
    let down = unproject(down_uv, down_depth);
    let raw_normal = cross(right - point, down - point);
    let normal_length = length(raw_normal);
    if (normal_length <= 1e-12) {
        return vec4<f32>(1.0);
    }
    var normal = raw_normal / normal_length;
    let ortho = style.eye.w > 0.5;
    let to_eye = select(style.eye.xyz - point, style.view_to_eye.xyz, ortho);
    if (dot(normal, to_eye) < 0.0) {
        normal = -normal;
    }

    let radius = style.ao_params.y;
    let world_step = max(0.5 * (length(right - point) + length(down - point)), 1e-5);
    let radius_px = clamp(radius / world_step, 1.0, 32.0);
    let angle = fract(
        sin(dot(vec2<f32>(pixel), vec2<f32>(12.9898, 78.233))) * 43758.5453,
    ) * 6.2831853;
    var occlusion = 0.0;
    for (var i = 0; i < SAMPLE_COUNT; i = i + 1) {
        let fi = f32(i);
        let theta = angle + fi * 2.399963;
        let r = sqrt((fi + 0.5) / f32(SAMPLE_COUNT)) * radius_px;
        let offset = vec2<i32>(round(vec2<f32>(cos(theta), sin(theta)) * r));
        if (offset.x == 0 && offset.y == 0) {
            continue;
        }
        let q = pixel + offset;
        let q_depth = load_depth(q, dims);
        if (q_depth >= 0.999999) {
            continue;
        }
        let clamped_q = clamp(q, vec2<i32>(0, 0), dims - vec2<i32>(1, 1));
        let q_uv = (vec2<f32>(clamped_q) + vec2<f32>(0.5)) / vec2<f32>(dims);
        let q_point = unproject(q_uv, q_depth);
        let delta = q_point - point;
        let distance = length(delta);
        if (distance <= 1e-5 || distance > radius * 1.5) {
            continue;
        }
        let ndotv = dot(normal, delta / distance);
        let falloff = 1.0 - clamp(distance / radius, 0.0, 1.0);
        occlusion += max(ndotv - style.ao_params.z, 0.0) * falloff;
    }
    let ao = clamp(
        1.0 - occlusion / f32(SAMPLE_COUNT) * style.ao_params.w,
        0.0,
        1.0,
    );
    return vec4<f32>(ao, ao, ao, 1.0);
}
