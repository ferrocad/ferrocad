//! Half-resolution screen-space ambient occlusion.
//!
//! A half-size depth prepass renders the main view's lit surfaces, then a full-screen
//! pass reconstructs world positions/normals from that depth and writes a single-channel
//! AO map. The scene shader samples the half-res map with a linear sampler, so the
//! occluder edges stay smooth without a full-resolution extra pass.

/// The AO target format: one filterable channel, half the viewport in each dimension.
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// The normalized hemisphere bias subtracted from each neighbour.
pub const BIAS: f32 = 0.05;

/// The bind group layout of the AO pass's group 1 (the half-res depth prepass).
pub fn depth_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ferrocad ssao depth"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Depth,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    })
}

/// The scene shader's group 5 layout: the half-res AO map and its linear sampler.
pub fn scene_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("ferrocad ssao"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

/// Build the full-screen AO pipeline (style uniform + half-res depth input).
pub fn pipeline(
    device: &wgpu::Device,
    style_layout: &wgpu::BindGroupLayout,
    depth_layout: &wgpu::BindGroupLayout,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("ferrocad ssao"),
        source: wgpu::ShaderSource::Wgsl(include_str!("ssao.wgsl").into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("ferrocad ssao"),
        bind_group_layouts: &[Some(style_layout), Some(depth_layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("ferrocad ssao"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState {
            count: 1,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: FORMAT,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// The half-resolution depth and AO targets for one viewport size.
pub struct Targets {
    /// The half-resolution size in device pixels.
    pub size: [u32; 2],
    /// The depth prepass view (rendered into by the prepass pass, sampled by AO).
    pub depth_view: wgpu::TextureView,
    /// The AO output view (rendered into by the AO pass, sampled by the scene shader).
    pub ao_view: wgpu::TextureView,
    /// Group 1 of the AO pass: the depth prepass view.
    pub depth_bind_group: wgpu::BindGroup,
    /// Group 5 of the scene shader: the AO map and its linear sampler.
    pub ao_bind_group: wgpu::BindGroup,
    _depth: wgpu::Texture,
    _ao: wgpu::Texture,
    _sampler: wgpu::Sampler,
}

impl Targets {
    /// Allocate both half-res targets for `size` (full device pixels).
    pub fn new(
        device: &wgpu::Device,
        size: [u32; 2],
        depth_layout: &wgpu::BindGroupLayout,
        scene_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let half = [size[0].max(1).div_ceil(2), size[1].max(1).div_ceil(2)];
        let extent = wgpu::Extent3d {
            width: half[0],
            height: half[1],
            depth_or_array_layers: 1,
        };
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ferrocad ssao depth"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let depth_view = depth.create_view(&wgpu::TextureViewDescriptor::default());
        let ao = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ferrocad ssao map"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let ao_view = ao.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ferrocad ssao sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let depth_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ferrocad ssao depth"),
            layout: depth_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&depth_view),
            }],
        });
        let ao_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ferrocad ssao"),
            layout: scene_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&ao_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        Self {
            size: half,
            depth_view,
            ao_view,
            depth_bind_group,
            ao_bind_group,
            _depth: depth,
            _ao: ao,
            _sampler: sampler,
        }
    }
}
