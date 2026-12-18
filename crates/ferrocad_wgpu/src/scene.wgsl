// The scene pipeline: one vertex/fragment pair drawing meshes with a per-draw,
// dynamic-offset uniform (view-projection, model, colour). Solid surfaces take the
// material lighting (specular, hemisphere ambient, highlight tone map); inks keep the
// legacy diffuse path.

// The scene pass and the pick pass share one uniform layout, so the last two words
// (read only by pick.wgsl) are declared here too; the scene shader ignores them.
struct Globals {
    view_proj: mat4x4<f32>,
    model: mat4x4<f32>,
    color: vec4<f32>,
    // The side/down-facing ink; alpha 0 means single-colour.
    shade: vec4<f32>,
    pick: u32,
    topology: u32,
    depth_bias: f32,
    // Whether this draw has a shade ink at all (`shade.a > 0`). **Polarity note:** this
    // used to mean "select the shade ink for non-up facets"; the facet threshold moved to
    // the per-view style (`params.x`), so this is now only "two inks are present".
    two_tone: u32,
    // The view's size in device pixels: `[width, height, 0, 0]`. A point sprite is
    // sized in pixels, so it needs this; nothing else reads it.
    viewport: vec4<f32>,
    // Whether this draw is a shaded solid surface (`1`) rather than an ink overlay (`0`).
    lit_surface: u32,
    // Padding so the uniform block stays 16-byte aligned with `UniformData`.
    pad0: u32,
    pad1: u32,
    pad2: u32,
};

// The per-view scene look (group 3, binding 0): the preset's canvas ends and the rigid
// three-point rig, plus the V2b threshold. One write per frame, not per packet.
struct SceneStyle {
    canvas_void: vec4<f32>,
    canvas_far: vec4<f32>,
    key: vec4<f32>,
    fill: vec4<f32>,
    rim: vec4<f32>,
    // `[threshold, 0, 0, 0]`: `0.5` bi-tone (V2b), `1.1` = uniform (V2a).
    params: vec4<f32>,
    // Camera eye in world space; `w` is `1` for an orthographic view.
    eye: vec4<f32>,
    // World-space direction toward the camera for an orthographic view (perspective
    // views derive it per fragment from `eye`); `w` is unused.
    view_to_eye: vec4<f32>,
    // World → light clip for the cached shadow map.
    shadow_view_proj: mat4x4<f32>,
    // `[enabled, normal_bias, depth_bias, strength]`.
    shadow_params: vec4<f32>,
    // World → clip inverse for the half-res SSAO pass.
    ao_inv_view_proj: mat4x4<f32>,
    // `[enabled, radius_world, bias, strength]`.
    ao_params: vec4<f32>,
    // `[roughness, metallic, env_scale, fresnel_rim]`: the uniform PBR finish of shaded solids.
    surface: vec4<f32>,
    // The cool sky end of the hemisphere ambient.
    ambient_sky: vec4<f32>,
    // The darker ground bounce of the hemisphere ambient.
    ambient_ground: vec4<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;
@group(1) @binding(0) var shape_texture: texture_2d<f32>;
@group(1) @binding(1) var shape_sampler: sampler;
@group(3) @binding(0) var<uniform> style: SceneStyle;
@group(3) @binding(1) var shadow_map: texture_depth_2d;
@group(3) @binding(2) var shadow_sampler: sampler_comparison;
@group(3) @binding(3) var ao_map: texture_2d<f32>;
@group(3) @binding(4) var ao_sampler: sampler;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(4) color: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) world_position: vec3<f32>,
    @location(4) object_position: vec3<f32>,
};

@vertex
fn vs_main(input: VertexInput) -> VertexOutput {
    return place(input);
}

/// The world → clip transform every vertex stage shares (a WGSL entry point cannot call
/// another, so the transform lives here).
fn place(input: VertexInput) -> VertexOutput {
    var output: VertexOutput;
    let world = globals.model * vec4<f32>(input.position, 1.0);
    // Uniform scale is assumed, so the model matrix doubles as the normal matrix.
    output.normal = (globals.model * vec4<f32>(input.normal, 0.0)).xyz;
    output.uv = input.uv;
    output.color = input.color;
    output.world_position = world.xyz;
    output.object_position = input.position;
    var clip = globals.view_proj * world;
    // A positive bias moves the fragment towards the camera (smaller depth), so a
    // coplanar selection highlight wins the depth test against the surface it marks.
    clip.z -= globals.depth_bias * clip.w;
    output.clip_position = clip;
    return output;
}

// A soft highlight shoulder: linear response below the knee, then a rational
// compression asymptotically approaching one. Specular highlights roll off instead of
// clipping, while mid-tones and the palette stay unchanged.
const TONE_KNEE: f32 = 0.8;

fn tone_map(color: vec3<f32>) -> vec3<f32> {
    let over = max(color - vec3<f32>(TONE_KNEE), vec3<f32>(0.0));
    let range = 1.0 - TONE_KNEE;
    return min(color, vec3<f32>(TONE_KNEE)) + over / (1.0 + over / vec3<f32>(range));
}

// Narkowicz's ACES filmic approximation, used for high-metallic surfaces so the
// studio strip peaks can reach near-white without compressing the steel midtones.
fn aces_tone_map(color: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    let curved = (color * (a * color + vec3<f32>(b)))
        / (color * (c * color + vec3<f32>(d)) + vec3<f32>(e));
    return clamp(curved, vec3<f32>(0.0), vec3<f32>(1.0));
}

// The shadow map resolution (`ferrocad_wgpu::shadow::SIZE`).
const SHADOW_TEXEL: f32 = 1.0 / 1024.0;

// A wrapped Lambert term: `max(dot, 0)` with a small negative-side wrap so a curved
// surface's terminator rolls off instead of snapping hard.
fn wrapped_lambert(normal: vec3<f32>, light_dir: vec3<f32>) -> f32 {
    return max((dot(normal, light_dir) + 0.05) / 1.05, 0.0);
}

// A satin machined sheen: GGX distribution with a Smith-Schlick visibility term and
// Schlick Fresnel on a per-channel `f0` (metallic blend). The roughness comes from the
// view's one scalar (`SceneStyle::surface`), so a cylinder's specular reads as a broad
// band without any texture or procedural grain.
fn ggx_specular(
    normal: vec3<f32>,
    light_dir: vec3<f32>,
    view_dir: vec3<f32>,
    roughness: f32,
    f0: vec3<f32>,
) -> vec3<f32> {
    let n_dot_l = max(dot(normal, light_dir), 0.0);
    if (n_dot_l <= 0.0) {
        return vec3<f32>(0.0);
    }
    let n_dot_v = max(dot(normal, view_dir), 1e-4);
    let half_sum = light_dir + view_dir;
    let half_len = length(half_sum);
    if (half_len <= 1e-5) {
        return vec3<f32>(0.0);
    }
    let half_dir = half_sum / half_len;
    let n_dot_h = max(dot(normal, half_dir), 0.0);
    let v_dot_h = max(dot(view_dir, half_dir), 0.0);
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    let distribution = a2 / (3.14159265 * denom * denom);
    let k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    let g_l = n_dot_l / (n_dot_l * (1.0 - k) + k);
    let g_v = n_dot_v / (n_dot_v * (1.0 - k) + k);
    let fresnel = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - v_dot_h, 5.0);
    return vec3<f32>(distribution * g_l * g_v / (4.0 * n_dot_v)) * fresnel;
}

// A cheap analytical studio dome for the environment reflection. Dielectrics get the
// soft cool-sky/dark-floor dome with a key softbox and a cool fill card; high-metallic
// surfaces get a high-contrast studio light-card layout (deep charcoal base, suppressed
// horizon band, bright overhead key strip and an opposing cool rim strip), with the
// strip falloff tightening as roughness drops. No cubemap/texture, so no orbit shimmer.
fn environment_color(
    direction: vec3<f32>,
    key_dir: vec3<f32>,
    fill_dir: vec3<f32>,
    rim_dir: vec3<f32>,
    studio_key: vec3<f32>,
    studio_rim: vec3<f32>,
    roughness: f32,
    metal_blend: f32,
) -> vec3<f32> {
    let up = clamp(direction.z, -1.0, 1.0);
    let sky = mix(
        vec3<f32>(0.32, 0.35, 0.39),
        vec3<f32>(0.74, 0.78, 0.84),
        smoothstep(0.0, 0.9, up),
    );
    let floor = mix(
        vec3<f32>(0.24, 0.26, 0.30),
        vec3<f32>(0.07, 0.08, 0.10),
        smoothstep(0.0, 0.9, -up),
    );
    let dome = select(floor, sky, up > 0.0);
    let softbox = pow(max(dot(direction, key_dir), 0.0), 12.0)
        * vec3<f32>(0.85, 0.88, 0.92);
    let fill_card = pow(max(dot(direction, fill_dir), 0.0), 16.0)
        * vec3<f32>(0.40, 0.46, 0.55);
    let soft = dome + softbox + fill_card;

    // Hero/high-metallic studio strip layout: deep charcoal base with a slightly cooler
    // upper ambient, a suppressed horizon band and two broad light-card lobes.
    let upper = smoothstep(0.0, 1.0, up);
    let base_ambient = mix(
        vec3<f32>(0.112, 0.122, 0.140),
        vec3<f32>(0.135, 0.150, 0.175),
        upper,
    );
    let horizon = mix(0.18, 1.0, smoothstep(0.02, 0.18, abs(up)));
    let tightness = clamp((0.55 - roughness) / 0.33, 0.0, 1.0);
    let key_power = mix(4.0, 12.0, tightness);
    let rim_power = mix(2.5, 5.0, tightness);
    let key_strip = pow(max(dot(direction, studio_key), 0.0), key_power)
        * 1.75 * vec3<f32>(1.0, 0.99, 0.97);
    let rim_strip = pow(max(dot(direction, studio_rim), 0.0), rim_power)
        * 1.5 * vec3<f32>(0.80, 0.89, 1.0);
    let studio = base_ambient * horizon + key_strip + rim_strip;
    return mix(soft, studio, metal_blend);
}

// A fine object-space brushed pattern: stretched along X, gently varying across Y/Z.
// Used only to vary hero metal roughness by a few hundredths; no albedo grunge.
fn brushed_grain(position: vec3<f32>) -> f32 {
    let cross = sin(position.y * 3.1 + sin(position.z * 0.9) * 1.3)
        + sin(position.z * 2.7 + sin(position.y * 1.1) * 0.9);
    let drift = sin(position.x * 0.8 + position.y * 0.4 + position.z * 0.6);
    return clamp(cross * 0.35 + drift * 0.15, -1.0, 1.0);
}

// A 3×3 PCF tap on the cached directional shadow map. The reference depth is biased
// towards the light, and the world position is offset along the normal on the light's
// side, both to keep a caster from shadowing itself.
fn shadow_factor(world_position: vec3<f32>, normal: vec3<f32>, key_dir: vec3<f32>) -> f32 {
    if (style.shadow_params.x < 0.5) {
        return 1.0;
    }
    let light_side = select(-1.0, 1.0, dot(normal, key_dir) >= 0.0);
    let world = world_position + normal * light_side * style.shadow_params.y;
    let clip = style.shadow_view_proj * vec4<f32>(world, 1.0);
    let ndc = clip.xyz / clip.w;
    let uv = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    let depth = clamp(ndc.z - style.shadow_params.z, 0.0, 1.0);
    var sum = 0.0;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let offset = vec2<f32>(f32(x), f32(y)) * SHADOW_TEXEL;
            sum += textureSampleCompareLevel(shadow_map, shadow_sampler, uv + offset, depth);
        }
    }
    let lit = sum / 9.0;
    return mix(1.0, lit, style.shadow_params.w);
}

@fragment
fn fs_main(input: VertexOutput) -> @location(0) vec4<f32> {
    // A three-point rig, authored in the Z-up world frame and **rotated as one piece** by
    // the view's `LightRig` (the style block carries all three directions, so the fill
    // and rim keep their angles to the key). The key separates the four side facets; the
    // fill comes from the opposite side so the faces the key leaves dark keep some form;
    // the rim comes from behind to pick the silhouette out of the background. The weights
    // sum to one, so `ambient + (1 - ambient) * diffuse` still maps to [0, 1].
    let normal = normalize(input.normal);
    let key_dir = normalize(style.key.xyz);
    let fill_dir = normalize(style.fill.xyz);
    let rim_dir = normalize(style.rim.xyz);
    // Two-sided: culling is off for the POC, so accept either face orientation.
    let key = abs(dot(normal, key_dir));
    let fill = abs(dot(normal, fill_dir));
    let rim = abs(dot(normal, rim_dir));
    let diffuse = 0.72 * key + 0.20 * fill + 0.08 * rim;
    // The texture (the default is opaque white) and the per-vertex colour both
    // multiply into the packet colour.
    let albedo = globals.color * input.color * textureSample(shape_texture, shape_sampler, input.uv);
    // V2b: an up-facing facet uses the glass-top ink (`color`); every other facet uses
    // the glass-shade ink (`shade`). The threshold is the style's: `0.5` keeps the
    // two-tone split, while `1.1` (V2a) no normal can exceed, so every facet takes the
    // shade. A packet without a shade ink stays single-colour.
    // The world is Z-up (the camera's `world_up` and the NaviCube agree), so "up"
    // is +Z, not +Y.
    let up = dot(normal, vec3<f32>(0.0, 0.0, 1.0)) > style.params.x;
    var base = albedo.rgb;
    if (globals.two_tone != 0u) {
        base = select(globals.shade.rgb, albedo.rgb, up);
    }
    if (globals.lit_surface == 0u) {
        // Wires, points, grids, gizmos and navigation overlays keep the legacy diffuse
        // path so their token inks do not move.
        let ambient = 0.18;
        let lit = base * (ambient + (1.0 - ambient) * diffuse);
        return vec4<f32>(lit, albedo.a);
    }

    // Solid-surface path: camera-relative three-point rig, satin specular, cool
    // hemisphere ambient, Fresnel rim and a soft highlight shoulder.
    let ortho = style.eye.w > 0.5;
    let to_eye = select(style.eye.xyz - input.world_position, style.view_to_eye.xyz, ortho);
    let view_dir = normalize(select(vec3<f32>(0.0, 0.0, 1.0), to_eye, length(to_eye) > 1e-6));
    // Orient the two-sided normal toward the viewer for the directional rig.
    let facing = select(-1.0, 1.0, dot(normal, view_dir) >= 0.0);
    let oriented = normal * facing;
    let shadow = shadow_factor(input.world_position, normal, key_dir);
    // The directional rig: a key from upper-front-left, a cool fill from lower-right
    // and a rim from behind. The weights sum to 1.1 and are normalised, so a fully lit
    // facet still reaches 1 and `ambient + (1 - ambient) * diffuse` stays in range.
    let diffuse_lit = (
        0.65 * wrapped_lambert(oriented, key_dir) * shadow
        + 0.25 * wrapped_lambert(oriented, fill_dir) * vec3<f32>(0.80, 0.88, 1.0)
        + 0.20 * wrapped_lambert(oriented, rim_dir) * vec3<f32>(0.92, 0.96, 1.0)
    ) / 1.10;
    // Uniform PBR finish: a single roughness scalar drives both GGX lobes, and a low
    // metallic fraction blends `f0` from a dielectric towards the base colour.
    let metallic = clamp(style.surface.y, 0.0, 1.0);
    let env_scale = max(style.surface.z, 0.0);
    let fresnel_rim_scale = max(style.surface.w, 0.0);
    // Hero/high-metallic surfaces get the studio strip environment, ACES tone mapping,
    // a fine brushed roughness variation and an edge catchlight; dielectrics keep the
    // soft dome and the existing shoulder.
    let metal_blend = smoothstep(0.35, 0.75, metallic);
    let base_roughness = clamp(style.surface.x, 0.04, 1.0);
    let grain = brushed_grain(input.object_position) * 0.035 * metal_blend;
    let roughness = clamp(base_roughness + grain, 0.04, 1.0);
    let base_f0 = mix(vec3<f32>(0.06), base, metallic);
    let key_spec = ggx_specular(oriented, key_dir, view_dir, roughness, base_f0) * shadow;
    let rim_spec = ggx_specular(oriented, rim_dir, view_dir, roughness, base_f0);
    let specular = vec3<f32>(1.0, 0.98, 0.95) * (0.24 * key_spec)
        + vec3<f32>(0.78, 0.86, 1.0) * (0.18 * rim_spec);

    // Hemisphere ambient: a cooler sky above and a darker ground bounce below; the
    // finish owns both ends of the gradient.
    let hemisphere = normal.z * 0.5 + 0.5;
    let ambient = mix(style.ambient_ground.xyz, style.ambient_sky.xyz, hemisphere);
    // Analytical sky/ground + dual-strip reflection adds the machined sheen on curved
    // surfaces without a cubemap; roughness widens the Fresnel grazing lobe.
    let n_dot_v = max(dot(oriented, view_dir), 0.0);
    let reflected = reflect(-view_dir, oriented);
    // Camera-locked studio light cards in view space: a key strip above/behind the
    // camera's up axis so flat top faces catch a tonal ramp, and a lower-left-back cool
    // rim card for the shadow-side walls and inner bore. Falls back to world axes when
    // the camera looks straight down.
    let up_ref = vec3<f32>(0.0, 0.0, 1.0);
    let right_raw = cross(up_ref, view_dir);
    let screen_right = select(
        normalize(right_raw),
        vec3<f32>(1.0, 0.0, 0.0),
        length(right_raw) > 1e-4,
    );
    let screen_up = normalize(cross(view_dir, screen_right));
    let studio_key = normalize(
        -0.55 * screen_right + 0.62 * screen_up - 0.56 * view_dir,
    );
    let studio_rim = normalize(
        0.72 * screen_right + 0.30 * screen_up - 0.58 * view_dir,
    );
    let env = environment_color(
        reflected,
        key_dir,
        fill_dir,
        rim_dir,
        studio_key,
        studio_rim,
        roughness,
        metal_blend,
    ) * env_scale;
    let fresnel_env = base_f0
        + (max(vec3<f32>(1.0 - roughness), base_f0) - base_f0) * pow(1.0 - n_dot_v, 5.0);
    let ibl = env * fresnel_env;
    // A subtle Fresnel rim separates dark sides from the void backdrop.
    let fresnel_rim = pow(1.0 - n_dot_v, 3.0) * fresnel_rim_scale;
    var ao = 1.0;
    if (style.ao_params.x > 0.5) {
        let screen_uv = input.clip_position.xy / max(globals.viewport.xy, vec2<f32>(1.0));
        let raw_ao = clamp(
            textureSample(ao_map, ao_sampler, screen_uv).r,
            0.0,
            1.0,
        );
        ao = pow(raw_ao, 1.5);
    }
    // Metallic workflow: direct diffuse and hemisphere ambient are both scaled by
    // `(1 - metallic)`, so high-metallic hero steel reads as reflection rather than
    // sky-dome wash.
    let diffuse_weight = 1.0 - metallic;
    let lit = base * (ambient + (vec3<f32>(1.0) - ambient) * diffuse_lit) * ao * diffuse_weight
        + (specular + ibl + vec3<f32>(0.85, 0.92, 1.0) * fresnel_rim * base)
            * mix(1.0, ao, 0.5);
    let mapped = mix(tone_map(lit), aces_tone_map(lit), metal_blend);
    return vec4<f32>(mapped, albedo.a);
}

// A screen-space **point sprite**: the four vertices of one mark share a position and
// carry the quad's corner in `uv`, so the mark is expanded here — after projection, in
// pixels — instead of being sized in the world.
//
// This is what keeps a dot field cheap: a world-sized dot has to be rebuilt whenever the
// camera moves (its width comes from the projection) and foreshortens with depth, while
// this one is the same mark at every depth and the mesh never changes. Two device pixels
// is the Coin shader's floor (`dot_cov` never goes below a one-pixel radius), so the two
// backends draw the same mark.
const SPRITE_PX: f32 = 2.0;

@vertex
fn vs_sprite(input: VertexInput) -> VertexOutput {
    var output = place(input);
    // NDC spans 2 across the viewport, so one pixel is `2 / viewport` in NDC and the
    // quad's half-extent is `SPRITE_PX / viewport`. Multiplying by `w` cancels the
    // perspective divide, which is what makes the mark the same size near and far (and it
    // is a no-op for an orthographic projection, whose `w` is 1).
    let corner = input.uv * 2.0 - 1.0;
    let offset = corner * (SPRITE_PX / globals.viewport.xy) * output.clip_position.w;
    output.clip_position = vec4<f32>(
        output.clip_position.xy + offset,
        output.clip_position.z,
        output.clip_position.w,
    );
    return output;
}

// The sprite's ink is its per-vertex colour, unlit: a dot is a mark on the drawing, not a
// surface. The quad is `SPRITE_PX` across and the MSAA target antialiases its edge, so
// there is no per-pixel coverage term to compute.
@fragment
fn fs_sprite(input: VertexOutput) -> @location(0) vec4<f32> {
    return globals.color * input.color;
}

// A screen-space control ribbon: unlit, and feathered over its last screen pixel.
//
// `uv.x` is the lateral coordinate across the quad (0 at one edge, 1 at the other), so
// `fwidth(uv.x)` is exactly one pixel in uv units whatever the ribbon's width. That
// turns the hard triangle-quad staircase into a smooth vector edge without a texture
// or a per-draw width uniform. A vertex that leaves `uv.x` at 0.5 (the filled
// arrowhead) gets full coverage everywhere.
@fragment
fn fs_ribbon(input: VertexOutput) -> @location(0) vec4<f32> {
    // `fwidth(uv.x)` is one screen pixel in uv units whatever the ribbon's width, so
    // convert both the half-width and the fragment's distance to pixels and feather a
    // single pixel around the geometric edge. Full coverage is kept for any fragment
    // whose centre is at least half a pixel inside the edge.
    let fw = max(fwidth(input.uv.x), 1e-6);
    let half_width = 0.5 / fw;
    let distance = abs(input.uv.x - 0.5) / fw;
    let coverage = 1.0 - smoothstep(half_width - 0.5, half_width + 0.5, distance);
    let ink = globals.color * input.color;
    return vec4<f32>(ink.rgb, ink.a * coverage);
}
