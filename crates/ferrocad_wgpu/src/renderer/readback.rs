//! The blocking half of the image path, on its own thread.
//!
//! The UI thread submits the copy and later polls the result channel; this worker
//! waits for the mapping, copies the rows out of GPU memory, and returns the
//! staging buffer for reuse.

// wasm-audit: native-only — declared behind `#[cfg(not(target_family = "wasm"))]` in
// `renderer.rs`; a browser has no threads, and its image path falls back to the
// synchronous `image()`.

use std::sync::mpsc;
use std::time::Duration;

use web_time::Instant;

use super::{ReadbackDone, ReadbackJob, RenderError, copy_rows};
use crate::trace;

/// Spawn the readback worker. The thread exits when the renderer drops its sender.
pub(super) fn spawn_readback_worker() -> (mpsc::Sender<ReadbackJob>, mpsc::Receiver<ReadbackDone>) {
    let (job_tx, job_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("ferrocad-readback".to_string())
        .spawn(move || readback_worker(job_rx, done_tx));
    (job_tx, done_rx)
}

/// Wait for a submitted copy, map it and copy the rows out of GPU memory.
///
/// This is the blocking half of the image path, and it runs on its own thread: the UI
/// thread only submits the copy and later polls the result channel.
fn readback_worker(jobs: mpsc::Receiver<ReadbackJob>, results: mpsc::Sender<ReadbackDone>) {
    // A device that never completes the copy must not wedge the worker forever; the
    // UI keeps its previous frame and the next request starts a fresh job.
    const MAP_TIMEOUT: Duration = Duration::from_secs(5);
    while let Ok(job) = jobs.recv() {
        let wait_started = Instant::now();
        let slice = job.buffer.slice(..);
        let (mapped_tx, mapped_rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = mapped_tx.send(result);
        });
        // Poll from the worker rather than blocking in `PollType::Wait`: a wait holds
        // the device's progress lock, and the UI thread polls the same device for
        // hover picks. A short spin keeps both callers moving and never blocks the UI.
        let deadline = wait_started + MAP_TIMEOUT;
        let mapped = loop {
            match mapped_rx.try_recv() {
                Ok(result) => break result.is_ok(),
                Err(mpsc::TryRecvError::Disconnected) => break false,
                Err(mpsc::TryRecvError::Empty) => {}
            }
            if Instant::now() >= deadline {
                break false;
            }
            if job.device.poll(wgpu::PollType::Poll).is_err() {
                break false;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        let wait = wait_started.elapsed();
        let done = if mapped {
            let copy_started = Instant::now();
            let image = copy_rows(&slice, job.size, job.padded, job.unpadded, job.bgra);
            let copy = copy_started.elapsed();
            job.buffer.unmap();
            trace::readback_done(
                job.size,
                u64::from(job.padded) * u64::from(job.size[1]),
                wait,
                copy,
            );
            ReadbackDone {
                buffer: Some(job.buffer),
                image,
            }
        } else {
            job.buffer.unmap();
            ReadbackDone {
                buffer: Some(job.buffer),
                image: Err(RenderError::Readback("mapped range unavailable")),
            }
        };
        if results.send(done).is_err() {
            break;
        }
    }
}
