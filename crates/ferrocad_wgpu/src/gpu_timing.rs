//! Opt-in per-pass GPU timings via timestamp queries.
//!
//! Set `FERROCAD_GPU_TIMING=1` to log averaged pass durations every 30 collected
//! frames: shadow-map rebuild, SSAO depth prepass, SSAO resolve and the main scene
//! pass (background + geometry). Collecting a frame waits for the GPU, so the
//! instrumentation serializes the pipeline while enabled; it is a diagnostic mode,
//! not a shipping path. Adapters without `TIMESTAMP_QUERY` leave the timer off.

use std::sync::OnceLock;

/// The environment variable that switches GPU pass timing on.
pub const ENV: &str = "FERROCAD_GPU_TIMING";

/// The four pass slots, in query-pair order.
pub const PASS_NAMES: [&str; 4] = ["shadow", "ssao_depth", "ssao_ao", "scene"];

/// Query indices for each pass: `(begin, end)`.
const PASS_QUERIES: [(u32, u32); 4] = [(0, 1), (2, 3), (4, 5), (6, 7)];
const QUERY_COUNT: u32 = 8;
const QUERY_BYTES: u64 = QUERY_COUNT as u64 * 8;
const REPORT_EVERY: u64 = 30;

/// Which pass slot the encoder is writing.
pub const SHADOW_SLOT: usize = 0;
/// The half-resolution SSAO depth prepass.
pub const SSAO_DEPTH_SLOT: usize = 1;
/// The full-screen half-resolution SSAO resolve.
pub const SSAO_AO_SLOT: usize = 2;
/// The main colour pass (canvas gradient + scene views).
pub const SCENE_SLOT: usize = 3;

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os(ENV).is_some_and(|value| {
            let text = value.to_string_lossy();
            let text = text.trim();
            !(text.is_empty()
                || text == "0"
                || text.eq_ignore_ascii_case("false")
                || text.eq_ignore_ascii_case("off"))
        })
    })
}

/// Timestamp writes for one render pass, or `None` when timing is off.
pub fn timestamp_writes(
    query_set: Option<&wgpu::QuerySet>,
    slot: usize,
) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
    let query_set = query_set?;
    let (begin, end) = *PASS_QUERIES.get(slot)?;
    Some(wgpu::RenderPassTimestampWrites {
        query_set,
        beginning_of_pass_write_index: Some(begin),
        end_of_pass_write_index: Some(end),
    })
}

/// The per-renderer timestamp resources and rolling report.
pub struct GpuTiming {
    query_set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    readback: wgpu::Buffer,
    period_ns: f32,
    pending: bool,
    active: [bool; 4],
    frames: u64,
    sums: [f64; 4],
    mins: [f64; 4],
    maxs: [f64; 4],
    counts: [u64; 4],
}

impl GpuTiming {
    /// Create the query resources if timing is enabled and the device supports it.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        if !enabled() {
            return None;
        }
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            eprintln!(
                "ferrocad gpu timing: device lacks TIMESTAMP_QUERY; pass timings disabled"
            );
            return None;
        }
        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("ferrocad gpu timing"),
            ty: wgpu::QueryType::Timestamp,
            count: QUERY_COUNT,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ferrocad gpu timing resolve"),
            size: QUERY_BYTES,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ferrocad gpu timing readback"),
            size: QUERY_BYTES,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Some(Self {
            query_set,
            resolve,
            readback,
            period_ns: queue.get_timestamp_period(),
            pending: false,
            active: [false; 4],
            frames: 0,
            sums: [0.0; 4],
            mins: [f64::INFINITY; 4],
            maxs: [f64::NEG_INFINITY; 4],
            counts: [0; 4],
        })
    }

    /// Start timing a frame: returns the query set to write into, or `None` if the
    /// previous frame has not been collected yet.
    pub fn begin_frame(&mut self, active: [bool; 4]) -> Option<wgpu::QuerySet> {
        if self.pending {
            return None;
        }
        self.pending = true;
        self.active = active;
        Some(self.query_set.clone())
    }

    /// Resolve and copy this frame's query results before the encoder finishes.
    pub fn encode_resolve(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        query_set: &wgpu::QuerySet,
    ) {
        encoder.resolve_query_set(query_set, 0..QUERY_COUNT, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.readback, 0, QUERY_BYTES);
    }

    /// Wait for the submitted frame, read the timestamps and report every 30 frames.
    pub fn collect(&mut self, device: &wgpu::Device) {
        if !self.pending {
            return;
        }
        self.pending = false;
        let slice = self.readback.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        if device
            .poll(wgpu::PollType::wait_indefinitely())
            .is_err()
        {
            return;
        }
        let Ok(view) = slice.get_mapped_range() else {
            return;
        };
        let mut values = [0u64; QUERY_COUNT as usize];
        for (index, chunk) in view.chunks_exact(8).take(QUERY_COUNT as usize).enumerate() {
            if let Ok(bytes) = <[u8; 8]>::try_from(chunk) {
                values[index] = u64::from_le_bytes(bytes);
            }
        }
        drop(view);
        self.readback.unmap();

        self.frames += 1;
        for pass in 0..PASS_NAMES.len() {
            if !self.active[pass] {
                continue;
            }
            let (start, end) = PASS_QUERIES[pass];
            let ticks = values[end as usize].saturating_sub(values[start as usize]);
            let ms = ticks as f64 * f64::from(self.period_ns) / 1_000_000.0;
            self.sums[pass] += ms;
            self.mins[pass] = self.mins[pass].min(ms);
            self.maxs[pass] = self.maxs[pass].max(ms);
            self.counts[pass] += 1;
        }
        if self.frames % REPORT_EVERY == 0 {
            let mut line = format!("ferrocad gpu timing ({} frames, ms):", REPORT_EVERY);
            for pass in 0..PASS_NAMES.len() {
                let count = self.counts[pass];
                if count == 0 {
                    continue;
                }
                line.push_str(&format!(
                    " {}={:.3} [{:.3}..{:.3}]",
                    PASS_NAMES[pass],
                    self.sums[pass] / count as f64,
                    self.mins[pass],
                    self.maxs[pass]
                ));
                self.sums[pass] = 0.0;
                self.mins[pass] = f64::INFINITY;
                self.maxs[pass] = f64::NEG_INFINITY;
                self.counts[pass] = 0;
            }
            eprintln!("{line}");
        }
    }
}
