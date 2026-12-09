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
    ) {
        let tokens = style.tokens();
        let rig = style.rig(camera);
        let data = SceneStyleData {
            canvas_void: tokens.canvas_void,
            canvas_far: tokens.canvas_far,
            key: [rig.key[0], rig.key[1], rig.key[2], 0.0],
            fill: [rig.fill[0], rig.fill[1], rig.fill[2], 0.0],
            rim: [rig.rim[0], rig.rim[1], rig.rim[2], 0.0],
            params: [style.threshold(), 0.0, 0.0, 0.0],
        };
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&data));
    }
}
