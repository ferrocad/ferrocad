//! The cached directional shadow map.
//!
//! One depth-only pass renders every shaded solid (`StateSnapshot::lit_surface`) from
//! the key light's point of view into a fixed-resolution depth texture. The renderer
//! caches that texture across frames: orbiting with a fixed light reuses it, and it is
//! rebuilt only when the casters, their transforms or the light direction change.
//!
//! The map is sampled by `scene.wgsl` as a comparison sampler with a small PCF kernel;
//! it attenuates the key light's diffuse and specular terms, leaving the fill, rim and
//! hemisphere ambient intact so shadowed faces keep their form.

use ferrocad_types::Matrix4;

/// The shadow map resolution on each side.
pub const SIZE: u32 = 1024;

/// How much of the key light a fully shadowed fragment loses (`0` = none, `1` = all).
///
/// Cast shadows in a CAD view are a form cue, not a photometric simulation: keeping a
/// little key energy keeps the shadowed face readable next to the glass-shade ink.
pub const STRENGTH: f32 = 0.78;

/// The depth comparison bias subtracted in light space before the PCF taps.
pub const DEPTH_BIAS: f32 = 0.0015;

/// The bind group layout of group 4: the shadow depth texture and its comparison sampler.
pub fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ferrocad shadow"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                count: None,
            },
        ],
    })
}

/// The render target and bind group of the cached shadow map.
pub struct ShadowMap {
    /// The depth view sampled by the scene shader.
    pub texture_view: wgpu::TextureView,
    /// Group 4 bound to the scene shader.
    pub bind_group: wgpu::BindGroup,
    _texture: wgpu::Texture,
    _sampler: wgpu::Sampler,
}

impl ShadowMap {
    /// Allocate the depth texture, comparison sampler and bind group.
    pub fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ferrocad shadow map"),
            size: wgpu::Extent3d {
                width: SIZE,
                height: SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let texture_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ferrocad shadow sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ferrocad shadow"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&texture_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        Self {
            texture_view,
            bind_group,
            _texture: texture,
            _sampler: sampler,
        }
    }
}

/// The light-space projection and its sampling biases for one scene.
#[derive(Clone, Copy, Debug)]
pub struct LightProjection {
    /// World → light clip (orthographic, depth `[0, 1]`).
    pub view_proj: Matrix4,
    /// World-space offset along the surface normal, scaled to one shadow texel.
    pub normal_bias: f32,
    /// NDC depth bias subtracted before sampling.
    pub depth_bias: f32,
}

/// Build an orthographic light projection covering the world AABB `min..max`.
///
/// `key` is the unit direction from the scene toward the key light.
pub fn light_projection(min: [f64; 3], max: [f64; 3], key: [f32; 3]) -> LightProjection {
    let center = [
        (min[0] + max[0]) * 0.5,
        (min[1] + max[1]) * 0.5,
        (min[2] + max[2]) * 0.5,
    ];
    let half = [
        (max[0] - min[0]) * 0.5,
        (max[1] - min[1]) * 0.5,
        (max[2] - min[2]) * 0.5,
    ];
    let radius = (half[0] * half[0] + half[1] * half[1] + half[2] * half[2])
        .sqrt()
        .max(1e-3);
    let extent = radius * 1.08;
    let light = normalize([f64::from(key[0]), f64::from(key[1]), f64::from(key[2])]);
    let distance = extent * 2.5;
    let eye = [
        center[0] + light[0] * distance,
        center[1] + light[1] * distance,
        center[2] + light[2] * distance,
    ];
    let forward = [-light[0], -light[1], -light[2]];
    let hint = if light[2].abs() > 0.98 {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    let right = normalize(cross(forward, hint));
    let up = cross(right, forward);
    let view = Matrix4::from_values([
        right[0],
        right[1],
        right[2],
        -dot(right, eye),
        up[0],
        up[1],
        up[2],
        -dot(up, eye),
        -forward[0],
        -forward[1],
        -forward[2],
        dot(forward, eye),
        0.0,
        0.0,
        0.0,
        1.0,
    ]);
    let near = extent * 0.5;
    let far = extent * 4.0;
    let mut projection = [0.0; 16];
    projection[0] = 1.0 / extent;
    projection[5] = 1.0 / extent;
    projection[10] = 1.0 / (near - far);
    projection[11] = near / (near - far);
    projection[15] = 1.0;
    let view_proj = Matrix4::from_values(projection).mul(&view);
    let texel_world = (extent * 2.0) / f64::from(SIZE);
    LightProjection {
        view_proj,
        normal_bias: (texel_world * 1.5) as f32,
        depth_bias: DEPTH_BIAS,
    }
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f64; 3]) -> [f64; 3] {
    let length = dot(v, v).sqrt();
    if length <= 1e-12 {
        [0.0, 0.0, 1.0]
    } else {
        [v[0] / length, v[1] / length, v[2] / length]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrocad_types::Vector3;

    /// The light projection maps the scene into the clip cube with room to spare.
    #[test]
    fn the_light_projection_frames_the_bounds() {
        let min = [-50.0, -50.0, 0.0];
        let max = [50.0, 50.0, 50.0];
        let projection = light_projection(min, max, [0.371_391, 0.557_086, 0.742_781]);
        for corner in [
            [min[0], min[1], min[2]],
            [max[0], min[1], max[2]],
            [min[0], max[1], max[2]],
            [max[0], max[1], min[2]],
        ] {
            let point = projection
                .view_proj
                .transform(&Vector3::new(corner[0], corner[1], corner[2]));
            assert!(
                point.x.abs() <= 1.0 && point.y.abs() <= 1.0 && (0.0..=1.0).contains(&point.z),
                "corner {corner:?} maps to {point:?}"
            );
        }
        assert!(projection.normal_bias > 0.0 && projection.normal_bias < 1.0);
        assert!(projection.depth_bias > 0.0);
    }
}
