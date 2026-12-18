// The shadow pass: the same light-space depth-only transform for every caster.
//
// The renderer writes one `UniformData` slot per caster with `view_proj` = the light's
// orthographic world → clip and `model` = the caster's world transform, so this shader
// needs only those two matrices from the shared per-draw block.

struct Globals {
    view_proj: mat4x4<f32>,
    model: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> globals: Globals;

struct VertexInput {
    // Only the position is read; the vertex buffer is still the interleaved scene
    // layout (stride = GpuVertex), so the attribute offset is zero.
    @location(0) position: vec3<f32>,
};

@vertex
fn vs_main(input: VertexInput) -> @builtin(position) vec4<f32> {
    let world = globals.model * vec4<f32>(input.position, 1.0);
    return globals.view_proj * world;
}
