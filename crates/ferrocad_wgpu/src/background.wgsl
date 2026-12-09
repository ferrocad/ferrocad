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

@fragment
fn fs_main(input: VertexOut) -> @location(0) vec4<f32> {
    // The active preset's canvas: `VoidGradient` is `#0F1218` at the top and `#161B22`
    // at the bottom; `FlatVoid` names the same colour at both ends.
    return vec4<f32>(mix(canvas.bottom.rgb, canvas.top.rgb, clamp(input.t, 0.0, 1.0)), 1.0);
}
