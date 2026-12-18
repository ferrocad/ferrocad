//! Dynamic uniforms: per-frame globals and per-packet data in one buffer.
//!
//! Each draw's data (view-projection, model, colour) is packed with a fixed stride
//! into a single uniform buffer and selected with a dynamic offset, so one bind
//! group layout serves every draw without a bind group per packet. The stride is
//! padded to the adapter's `min_uniform_buffer_offset_alignment`.

use std::mem::size_of;

use bytemuck::{Pod, Zeroable};

/// The per-draw uniform block. Matrices are **column-major** (as WGSL expects).
///
/// The last four words are what the G-buffer pick shader reads; the scene shader
/// declares the same struct but ignores them, so one layout serves both passes.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct UniformData {
    /// The combined world → clip matrix (`projection * view`).
    pub view_proj: [[f32; 4]; 4],
    /// The draw's world transform.
    pub model: [[f32; 4]; 4],
    /// The draw's linear RGBA colour (the up-facing ink for a two-tone surface).
    pub color: [f32; 4],
    /// The side/down-facing linear RGBA colour; alpha `0` means single-colour.
    pub shade: [f32; 4],
    /// The pick id written to the G-buffer's red channel (`0` = not pickable).
    pub pick: u32,
    /// The topology ordinal written to the G-buffer's normal target's `w` channel.
    pub topology: u32,
    /// A clip-space depth offset (positive = towards the camera) for coplanar overlays
    /// such as a selection highlight.
    pub depth_bias: f32,
    /// Whether the fragment shader selects `shade` for non-up-facing facets.
    ///
    /// This occupies the old padding word, so the uniform block stays a multiple of
    /// 16 bytes and the pick shader's layout matches.
    pub two_tone: u32,
    /// The view's size in **device pixels**, `[width, height, 0, 0]`.
    ///
    /// A screen-space point sprite is sized in pixels (`vs_sprite`), and one pixel is
    /// `2 / viewport` in normalised device coordinates. The trailing pair is padding so
    /// the row is 16-byte aligned; the pick shader does not declare the field.
    pub viewport: [f32; 4],
    /// Whether this draw is a shaded solid surface (`1`) rather than an ink overlay (`0`).
    ///
    /// Surface lighting (specular, hemisphere ambient, highlight tone map) applies only
    /// when this is set, so wires, grids and gizmos keep their existing shading. The
    /// pick shader does not declare this row.
    pub lit_surface: u32,
    /// Padding so the block stays 16-byte aligned.
    pub _reserved: [u32; 3],
}

/// The size of one [`UniformData`] in bytes.
pub const UNIFORM_SIZE: u64 = size_of::<UniformData>() as u64;

/// The bind group layout for the uniform buffer (binding 0, dynamic offset).
pub fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ferrocad uniforms"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: wgpu::BufferSize::new(UNIFORM_SIZE),
            },
            count: None,
        }],
    })
}

/// A uniform buffer holding `capacity` [`UniformData`] slots, plus its bind group.
pub struct DynamicUniforms {
    /// The uniform buffer (one padded slot per draw).
    pub buffer: wgpu::Buffer,
    /// The bind group binding [`buffer`](Self::buffer).
    pub bind_group: wgpu::BindGroup,
    /// Bytes between consecutive slots (aligned for dynamic offsets).
    pub stride: u32,
    /// Number of slots the buffer holds.
    pub capacity: u32,
}

impl DynamicUniforms {
    /// Allocate `capacity` slots, aligned to `min_alignment`.
    pub fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        min_alignment: u32,
        capacity: u32,
    ) -> Self {
        let stride = align_up(UNIFORM_SIZE as u32, min_alignment.max(1));
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ferrocad uniforms"),
            size: u64::from(stride) * u64::from(capacity.max(1)),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ferrocad uniforms"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(UNIFORM_SIZE),
                }),
            }],
        });
        Self {
            buffer,
            bind_group,
            stride,
            capacity: capacity.max(1),
        }
    }

    /// The dynamic offset, in bytes, of slot `index`.
    pub fn offset(&self, index: u32) -> u32 {
        index * self.stride
    }

    /// Write slot `index`.
    pub fn write(&self, queue: &wgpu::Queue, index: u32, data: &UniformData) {
        queue.write_buffer(&self.buffer, u64::from(self.offset(index)), bytemuck::bytes_of(data));
    }
}

fn align_up(value: u32, alignment: u32) -> u32 {
    value.div_ceil(alignment) * alignment
}

// -- The per-view scene style ----------------------------------------------

/// The **per-view** scene look: the canvas ends, the three-point rig and the V2b
/// threshold. One slot, written once per frame.
///
/// The per-draw block above grows with every packet, so the look does not live there: a
/// preset switch is one `write_buffer` here, not a rewrite of every slot. The background
/// pipeline binds this block as group 0; the scene pipeline binds the same bind group at
/// group 3.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct SceneStyleData {
    /// The canvas gradient's top end and the clear colour.
    pub canvas_void: [f32; 4],
    /// The canvas gradient's bottom end.
    pub canvas_far: [f32; 4],
    /// The key light direction (world space; the shader normalises it).
    pub key: [f32; 4],
    /// The fill light direction.
    pub fill: [f32; 4],
    /// The rim light direction.
    pub rim: [f32; 4],
    /// `[threshold, 0, 0, 0]`: `0.5` bi-tone (V2b), `1.1` uniform (V2a).
    pub params: [f32; 4],
    /// The camera eye in world space; `w` is `1` for an orthographic view.
    pub eye: [f32; 4],
    /// The world-space direction toward the camera for an orthographic view (perspective
    /// views derive it per fragment from [`eye`](Self::eye)); `w` is unused.
    pub view_to_eye: [f32; 4],
    /// World → light clip for the cached shadow map (column-major, as WGSL expects).
    pub shadow_view_proj: [[f32; 4]; 4],
    /// `[enabled, normal_bias, depth_bias, strength]`: `enabled` is `0` when the frame
    /// has no lit casters, so the fragment shader skips the shadow taps entirely.
    pub shadow_params: [f32; 4],
    /// World → clip inverse for the main view, used by the half-res SSAO pass to
    /// reconstruct world positions from depth.
    pub ao_inv_view_proj: [[f32; 4]; 4],
    /// `[enabled, radius_world, bias, strength]` for the half-res SSAO pass.
    pub ao_params: [f32; 4],
    /// `[roughness, metallic, env_scale, fresnel_rim]`: the uniform PBR surface finish.
    pub surface: [f32; 4],
    /// The cool sky end of the hemisphere ambient.
    pub ambient_sky: [f32; 4],
    /// The darker ground bounce of the hemisphere ambient.
    pub ambient_ground: [f32; 4],
}

/// The size of one [`SceneStyleData`] in bytes.
pub const SCENE_STYLE_SIZE: u64 = size_of::<SceneStyleData>() as u64;

/// The layout of the scene-style block (binding 0, no dynamic offset).
pub fn style_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ferrocad scene style"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(SCENE_STYLE_SIZE),
            },
            count: None,
        }],
    })
}

/// The shadow-map payload accompanying a [`SceneStyleUniform`] write.
#[derive(Clone, Copy, Debug, Default)]
pub struct ShadowUniform {
    /// World → light clip in WGSL's column-major layout.
    pub view_proj: [[f32; 4]; 4],
    /// `[enabled, normal_bias, depth_bias, strength]`.
    pub params: [f32; 4],
}

/// The half-resolution SSAO payload accompanying a [`SceneStyleUniform`] write.
#[derive(Clone, Copy, Debug, Default)]
pub struct AoUniform {
    /// World → clip inverse in WGSL's column-major layout.
    pub inv_view_proj: [[f32; 4]; 4],
    /// `[enabled, radius_world, bias, strength]`.
    pub params: [f32; 4],
}

/// The scene-style buffer and its bind group. One per renderer.
pub struct SceneStyleUniform {
    /// The uniform buffer.
    pub buffer: wgpu::Buffer,
    /// The bind group binding [`buffer`](Self::buffer).
    pub bind_group: wgpu::BindGroup,
}

impl SceneStyleUniform {
    /// Allocate the one slot.
    pub fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ferrocad scene style"),
            size: SCENE_STYLE_SIZE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ferrocad scene style"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(SCENE_STYLE_SIZE),
                }),
            }],
        });
        Self { buffer, bind_group }
    }

    /// Resolve `style` for `camera` and write it.
    pub fn write(
        &self,
        queue: &wgpu::Queue,
        style: &ferrocad_graphics::SceneStyle,
        camera: Option<&ferrocad_graphics::Camera>,
        shadow: Option<&ShadowUniform>,
        ao: Option<&AoUniform>,
    ) {
        let tokens = style.tokens();
        let rig = style.rig(camera);
        let finish = style.finish;
        let (eye, view_to_eye) = match camera {
            Some(camera) => {
                let eye = camera.eye();
                let ortho = f32::from(u8::from(camera.is_orthographic()));
                let view = if camera.is_orthographic() {
                    camera.to_viewer()
                } else {
                    [0.0, 0.0, 0.0]
                };
                (
                    [eye.x as f32, eye.y as f32, eye.z as f32, ortho],
                    [view[0], view[1], view[2], 0.0],
                )
            }
            None => ([0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]),
        };
        let data = SceneStyleData {
            canvas_void: tokens.canvas_void,
            canvas_far: tokens.canvas_far,
            key: [rig.key[0], rig.key[1], rig.key[2], 0.0],
            fill: [rig.fill[0], rig.fill[1], rig.fill[2], 0.0],
            rim: [rig.rim[0], rig.rim[1], rig.rim[2], 0.0],
            params: [style.threshold(), 0.0, 0.0, 0.0],
            eye,
            view_to_eye,
            shadow_view_proj: shadow.map_or([[0.0; 4]; 4], |shadow| shadow.view_proj),
            shadow_params: shadow.map_or([0.0; 4], |shadow| shadow.params),
            ao_inv_view_proj: ao.map_or([[0.0; 4]; 4], |ao| ao.inv_view_proj),
            ao_params: ao.map_or([0.0; 4], |ao| ao.params),
            surface: [
                finish.roughness().clamp(0.04, 1.0),
                finish.metallic().clamp(0.0, 1.0),
                finish.env_scale().max(0.0),
                finish.fresnel_rim().max(0.0),
            ],
            ambient_sky: {
                let sky = finish.ambient_sky();
                [sky[0], sky[1], sky[2], 0.0]
            },
            ambient_ground: {
                let ground = finish.ambient_ground();
                [ground[0], ground[1], ground[2], 0.0]
            },
        };
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&data));
    }
}
