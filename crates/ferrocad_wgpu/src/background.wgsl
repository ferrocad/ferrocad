// The canvas background: a full-screen triangle with the vertical void gradient.

// The first two words of the scene-style block (group 0 here, group 3 in `scene.wgsl`).
// A preset switch is one write to that buffer, so the canvas and the surfaces it sits
// behind cannot drift apart.
struct Canvas {
    top: vec4<f32>,
    bottom: vec4<f32>,
};

@group(0) @binding(0) var<uniform> canvas: Canvas;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    // 0 at the bottom edge, 1 at the top edge.
    @location(0) t: f32,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOut {
    // One triangle covers the viewport: (-1,-1), (3,-1), (-1,3).
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = positions[index];
    var out: VertexOut;
    out.position = vec4<f32>(p, 0.0, 1.0);
    out.t = p.y * 0.5 + 0.5;
    return out;
}

// Interleaved gradient noise, used as a stable spatial dither seed.
fn ign(pixel: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pixel, vec2<f32>(0.06711056, 0.00583715))));
}

fn srgb_from_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

fn linear_from_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((max(c, vec3<f32>(0.0)) + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_main(input: VertexOut) -> @location(0) vec4<f32> {
    // The active preset's canvas: `VoidGradient` is `#0F1218` at the top and `#161B22`
    // at the bottom; `FlatVoid` names the same colour at both ends.
    let gradient = mix(canvas.bottom.rgb, canvas.top.rgb, clamp(input.t, 0.0, 1.0));
    // 1-LSB triangular IGN dither in encoded sRGB space, converted back to linear so
    // the sRGB target lands on the dithered value and the gradient cannot band.
    let pixel = input.position.xy;
    let tri = ign(pixel) + ign(pixel + vec2<f32>(17.0, 31.0)) - 1.0;
    let encoded = srgb_from_linear(gradient) + vec3<f32>(tri * (0.5 / 255.0));
    return vec4<f32>(linear_from_srgb(clamp(encoded, vec3<f32>(0.0), vec3<f32>(1.0))), 1.0);
}
