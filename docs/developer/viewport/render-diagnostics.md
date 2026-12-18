# Render diagnostics

`ferrocad_wgpu` has opt-in diagnostics for the GPU path (the "black screen" class
of bug). They are compiled in, but every entry point is an atomic load and a
branch when disabled: no allocation, no formatting, no logging.

## Enable

Either knob works; `--trace` is checked by `ferrocad_shell_python::run_with` and by
`check_init`, so an edition's binary does not need to parse it.

```sh
# environment variable
FERROCAD_TRACE=1 ./target/debug/ferrocad_toy

# command-line flag (the shell reads it before booting Python)
./target/debug/ferrocad_toy --trace
```

`FERROCAD_TRACE=0`, `false`, `off` and an empty value all mean off.
The flag is a development/diagnosis tool: **do not ship it on**.

## Timing (`FERROCAD_TIMING`)

A second switch, independent of `--trace`, prints one line per second while the
application runs. The trace answers "did the frame draw"; these answer "where did the
second go". They are split by owner, because a slow second is only readable when each
part is measured where it happens:

| Line | Where | Contains |
| --- | --- | --- |
| `ferrocad: open …`, `stage sync: meshes … + build …` | boot, document sync | the open cost and the display-mesh sync, split into meshing and build |
| `ferrocad: window adapter "…" (device_type, backend)` | presenter creation | the adapter the **window's** renderer picked. It composites every presented frame, and it is *not* the adapter the viewport's own setting chooses |
| `ferrocad: fps …, interval …, prepare …, present n/avg …, pick avg … (n)` | once a second | the viewport's share: frame cadence, `refresh`, the `gpu_canvas` present callback, and pointer picks |
| `ferrocad: window fps …, interval …, passes …` | once a second | the engine's share, from the `FramePipeline` decorator: `evaluate`, `layout`, `paint` (which contains the canvas callback), `finish`, `end`, the `gap` no pass owns, and the presenter frames skipped in that second |
| `ferrocad: pick …`, `hover pick: resolve/submit …`, `pick detail: encode/submit/readback …` | per pick | a pick over 5 ms, a hover pick over 2 ms, and a blocking pick's split |

`interval` is the honest frame time, and everything the two `fps` lines report is what
was spent of it. A **window** line whose passes are cheap and whose interval is not is
the platform's present, which no pipeline sees. A **viewport** line with `present 0` and
a non-zero `fps` means the canvas callback did not run in that second.

The window line closes that last gap: `gap` is the time between one frame's `end` pass
and the next frame's `begin`, so `interval == passes + gap` by construction. When the gap
is most of the interval the frame rate is set by how often the platform hands the window a
frame, not by anything the application runs. Measured on a **one-box** document — where the
scene cannot be the cost — an idle machine still alternates between

    fps 60.1, interval 16.6 ms, passes 4.3 ms, gap 12.3 ms worst 15.0
    fps 14.1, interval 71.0 ms, passes 8.9 ms, gap 62.2 ms worst 614.8

so a workload comparison is the wrong instrument until the gap is small.

The window line comes from
[`frame_timing`](../../../crates/ferrocad_shell_core/src/runtime/frame_timing.rs), a
`FramePipeline` decorator installed with `Application::with_frame_pipeline`. It forwards
every pass to `StandardImmediatePipeline`, so the frames it produces are the ones the
application draws without it.

### GPU pass timings (`FERROCAD_GPU_TIMING`)

`FERROCAD_GPU_TIMING=1` turns on timestamp queries for the individual render
passes. Every 30 collected frames it logs one line with the average and
`[min..max]` per pass, in milliseconds:

    ferrocad gpu timing (30 frames, ms): shadow=… ssao_depth=… ssao_ao=… scene=…

`shadow` is blank unless `cast_shadows` is on. `ssao_depth` is the half-resolution
depth prepass, `ssao_ao` the half-resolution ambient-occlusion pass, and `scene`
the main colour pass (canvas gradient, geometry, MSAA resolve and overlays). The
adapter must expose `TIMESTAMP_QUERY`; otherwise the timer prints one line and
stays off.

Collecting the timestamps waits for the frame to finish, so the instrumentation
serializes CPU and GPU while enabled. The values are per-pass GPU durations, not
achieved frame rate; disable it when profiling pacing or present gaps.

`FERROCAD_MSAA=1|2|4` selects the sample count the renderer is built with, which
is how the anti-aliasing share of the scene pass is compared (WebGPU guarantees
only 1× and 4×; other counts need `TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES`,
which the offscreen renderer requests when the adapter offers it). The ignored test
`measure_gpu_passes_from_spec` drives a snapshot spec 120 times without any
readback or window, and reads the spec dimensions and finish:

```sh
FERROCAD_GPU_TIMING=1 \
FERROCAD_GPU_TIMING_SPEC=/tmp/bearing_bracket_hero.json \
FERROCAD_GPU_TIMING_ADAPTER=adapter:NVIDIA \
FERROCAD_MSAA=4 \
cargo test -p ferrocad_wgpu --lib measure_gpu_passes_from_spec -- --ignored --nocapture
```

`FERROCAD_GPU_TIMING_ADAPTER` uses the persisted adapter grammar
([`AdapterChoice`](../../../crates/ferrocad_wgpu/src/adapter.rs)); omit it to use
the same default adapter as the renderer. Measured on the hero bracket (6,832
triangles, `steel` finish) with the renderer's default target:

| Adapter | Size | MSAA | `ssao_depth` | `ssao_ao` | `scene` | Total |
| --- | --- | --- | --- | --- | --- | --- |
| GTX 1050 Ti (discrete) | 1200×960 | 4× | 0.023 | 0.116 | 1.22 | 1.36 |
| GTX 1050 Ti (discrete) | 1200×960 | 1× | 0.023 | 0.092 | 0.43 | 0.54 |
| GTX 1050 Ti (discrete) | 2400×1920 | 2× | 0.076 | 0.370 | 2.65 | 3.10 |
| GTX 1050 Ti (discrete) | 2400×1920 | 1× | 0.078 | 0.45 | 1.63–1.92 | 2.16–2.45 |
| Intel UHD 630 (integrated) | 1200×960 | 4× | 0.07 | 0.43 | 5.4–6.4 | 5.9–6.9 |
| Intel UHD 630 (integrated) | 1200×960 | 1× | 0.07 | 0.45 | 2.5–3.8 | 3.0–4.3 |
| Intel UHD 630 (integrated) | 2400×1920 | 4× | 0.17 | 1.6 | 18–28 | 20–30 |

The discrete measurements are steady. The integrated ones were taken while the
shared desktop, browser and other processes were active (load average around 9),
so their minimum values are the useful ones; sustained averages rose well above
them with contention. At the viewport's usual size, even the integrated GPU keeps
the full PBR + studio strip + half-resolution SSAO stack well inside a 60 fps
frame budget, and dropping MSAA to 1× removes most of the remaining fill cost at
large window sizes. The shadow map stays opt-in because it is the only pass whose
cost scales with the scene rather than the viewport.

### Choosing the adapter (`FERROCAD_GPU`)

`low`/`integrated`, `high`/`discrete` (**the default**), or `auto`. gpui's own default is
`LowPower` — the integrated adapter on a hybrid machine — and that is the same card that
then composites every presented frame. Measured on the 900a document (1.25 M triangles,
Intel UHD 630 + GTX 1050 Ti): integrated held the window at 12–15 fps with 100–160 ms
blocking-pick readback; discrete gave 17–19 fps and 3.3–4.4 ms. `layout` was identical on
both, which is what identified the adapter as the variable rather than the UI.

`Application::with_gpu_preference` is the only lever that moves the window; the viewport's
own adapter setting reaches the offscreen and image paths only. The `window adapter` line
above reports the one that was actually picked. A device with no discrete adapter ranks the
integrated one next, so the preference is not a pin.

`ferrocad: ring skip (no free slot of N)` counts a producer frame the dma-buf ring could
not draw, and the window line reports the total as `N skipped`. It is a **pacing** signal,
not a stall: the count is non-zero at a clean 60 fps with a single-triangle scene, so it
does not mean the consumer is behind. The release handshake is sound — `bite-gp-wgpu`
signals the release descriptor on `on_submitted_work_done`, and releases the frames it
chooses not to present — so `N / 0.25 s` is a floor no healthy run approaches.

### Bind groups and dma-buf fences

`gpui_wgpu` creates the window device from `wgpu::Limits::downlevel_defaults()`
(raising storage, uniform-size and inter-stage limits, but not `max_bind_groups`),
so the window device's `max_bind_groups` is the WebGPU-guaranteed **4**. The scene
shader therefore uses exactly four groups: 0 uniforms, 1 textures, 2 program ABI,
3 style uniform + shadow map/sampler + SSAO map/sampler. `WgpuRenderer` asserts
`device.limits().max_bind_groups >= SCENE_BIND_GROUP_COUNT`, and the presenter falls
back to the image path with a note when the window device is short.

If a future shader adds `@group(4)`, wgpu validation rejects the presenter's command
buffer before `vkQueueSubmit`, so the acquire semaphore is never submitted. On NVIDIA,
`vkGetSemaphoreFdKHR(SYNC_FD)` then returns `VK_SUCCESS` with `fd = -1` (not an errno
failure: `errno` is stale unless cleared, and with it cleared is `0`). `gpui_interop`'s
`OwnedFd::from_raw_fd(-1)` debug assert panics and unwinds through gpui. If that panic
reappears, grep the trace for `exceeds the max_bind_groups limit` / `TooManyGroups`
before debugging the fence; the `the_scene_pipelines_build_on_a_four_bind_group_device`
test guards this limit.

### Telling the present apart from the compositor (`FERROCAD_PRESENTER=image`)

`FERROCAD_PRESENTER=image` disables the dma-buf ring and falls back to the image path,
which renders offscreen and reads the frame back instead of handing a buffer to the
window. Compare the window line's `gap` between a normal run and one with this set: the
application's passes are the same either way, so a gap that survives the switch belongs
to the window's frame pacing and the compositor, not to the hand-off.

## What is logged

Every line starts with `ferrocad trace:` and a monotonic `t=<ms>` timestamp, so
an intermittent event has a trail even when it is not caught live.

| Line | When | Contains |
| --- | --- | --- |
| `gpu: adapter=… backend=… device_type=… driver=…` | renderer creation | adapter identity |
| `gpu: target format=… samples=… min_uniform_buffer_offset_alignment=…` | renderer creation | the selected target format and sample count, plus the limits that shape the ABI |
| `gpu: limits={…}` / `gpu: features={…}` | renderer creation | the full wgpu limits/features |
| `surface: none (offscreen target; …)` | renderer creation | this crate has no swapchain (see below) |
| `callbacks: installed …` | renderer creation | the error hooks are live |
| `frame N: render/encode/views=… packets=… programs=…` | every frame | frame counter and the drawn batch shape |
| `frame N: view I eye=(…) projection=…` | every view | the camera, so a repro script can tell whether its orbit/zoom reached the viewport |
| `frame N: group2 …` | every group-2 bind | program hash or `default`, frame slot, uniform slot, dynamic offset |
| `program pipeline: hash=… depth_compare=… depth_write=… samples=… format=…` | pipeline cache miss | the exact state the pipeline was built for |
| `program buffer: hash=… size=1328 bytes` | program group creation | the fixed ABI block |
| `frame N: encoded views=…` / `frame N: submitted … index=…` | encode/submit | the command buffer reached the queue, and its submission index |
| `presenter: ring depth=… target=… size=… release_capable=…` | presenter creation and every resize | the ring was (re)allocated at one size, and whether the slots carry a consumer-release descriptor |
| `presenter: painted a fresh frame (pending=…)` | every zero-copy frame | a produced frame whose acquire fence had signalled was handed to the canvas; `pending` frames were still in flight |
| `presenter: repainted the last good frame (pending=…)` | a paint with no fresh frame | the blank-frame guard repeated the last complete frame instead of painting an empty canvas (also the paused-repaint path) |
| `presenter: N submitted frame(s) never reached the canvas (…)` | frames expired or overtaken before their fence signalled | produced frames were dropped before any was handed over — the "no frame" case, distinct from a black frame that did arrive |
| `presenter: skipped a frame (reason); depth=…` | a draw found no reusable slot | all slots may still be in flight; the last complete frame is repainted |
| `presenter: nothing to present (reason)` | a paint with no new frame and no valid previous frame | the canvas genuinely has nothing (startup, or every presented slot failed) |
| `presenter: <stage> failed: <error>` | import, encode, submit or ring/surface allocation failed | the reason is also recorded in the presenter's note, which the shell shows in its copyable diagnostics notice |
| `presenter: disabled after present (reason); …` | presenter failure | the last good frame was shown, then the image path takes over |
| `resize: AxB -> CxD samples=…` | target resize | the attachments were recreated |
| `frame N: wgpu validation/out-of-memory/internal: …` | any uncaptured error | the full wgpu message and its detail |
| `frame N: device lost: reason=… message=…` | device loss | why the device went away |
| `frame N: black (r=…,g=…,b=…) size=…` | readback probe | an all-but-black frame (see below) |
| `frame N: recovered (no longer black)` | readback probe | the first lit frame after a black one |
| `image readback AxB N B format=…: submit … ms, wait … ms, copy … ms (sync)` | a synchronous `image()` (snapshot/headless) | the three stages of the blocking readback |
| `image readback AxB N B format=…: submit … ms (async)` | an asynchronous readback | what the **UI thread** pays: the texture-to-buffer submission only |
| `image readback AxB N B: wait … ms, copy … ms (worker)` | the readback worker | the GPU wait and the mapped copy, off the UI thread |
| `image AxB: rgba->bgra swap … ms, wrap … ms` / `image AxB: bgra (native) …` | `render_image` | the CPU channel swap (when the target is RGBA) and the gpui wrapper |

The frame number is the one in flight when an error arrives, which is why the
counter is incremented before encoding: a validation error from frame N cannot be
mistaken for frame N+1.

### The image path's target and readback

The GPUI image path asks for a `Bgra8UnormSrgb` target (`IMAGE_BGRA_FORMAT`), so the
readback lands in `RenderImage`'s channel order and `render_image` only wraps it. The
snapshot and headless writers keep `Rgba8UnormSrgb` because they write RGBA PNGs, and
an adapter that cannot render to BGRA falls back to RGBA; the readback's
`ImageData.bgra` says which happened.

The live readback is **deferred**: the UI submits the texture-to-buffer copy and the
worker owns the blocking wait and the mapped copy. The paint that requested it returns
immediately, and the completed image is collected on a later paint; `readback_poll`
separates those polls from real invalidations so an idle viewport stops requesting
frames once the image has landed.

### The black-frame probe

`image()` (the readback fallback path) classifies the frame from a 5 x 5 sample
grid that excludes the border. A frame is black when every sampled pixel's
brightest channel is below 8/255. The sample is cheap and the classification is
only run while tracing is enabled.

**The zero-copy presenter path cannot be probed this way.** On Linux the viewport
renders into a `WgpuSharedBuffer` (`gpui_interop`), or a `WgpuSurface` where
export is unavailable, and hands it to gpui without a readback. Those textures
are created with `RENDER_ATTACHMENT` only, so there is no `COPY_SRC`/sampling
path the renderer could use to inspect them.

The trace infers the frame's fate from the presenter instead, and the rule is
implemented in `interop.rs`'s `present`:

- **A frame reached the canvas**: `presenter: painted a fresh frame`. The handle
  was a frame submitted since the previous paint whose acquire fence had
  signalled. If the canvas is black after this line, the problem is in the
  content (shader, scene, camera, clear colour) or in the compositor's sampling —
  not in the producer dropping the frame. Cross-check the `view I eye=…`,
  `packets=` and `programs=` lines for the same frame, and run
  `FERROCAD_PRESENTER=image` to see the same scene through the readback probe.
- **No frame reached the canvas, but frames were produced**: either
  `presenter: repainted the last good frame (pending>0)` (a frame is still in
  flight; if it repeats forever, its fence never signalled) or
  `presenter: N submitted frame(s) never reached the canvas` (the queue was
  emptied by the release timeout or by newer frames overtaking it).
- **Nothing was ever produced or all frames failed**: `presenter: nothing to
  present (reason)` names the reason, and `presenter: <stage> failed` /
  `presenter: disabled after present` name a real failure before the image path
  takes over.

A black screen with a `painted a fresh frame` line is therefore *not* the same
failure as a black screen whose log ends at `skipped`/`repainted`/
`nothing to present`. `presenter: ring`, `presenter: skipped` and
`presenter: disabled` complete the picture; `docs/project/research/gpu-interop-assessment.md`
§10 explains the ring's handshake.

### Surfaces and `SurfaceError`

This application has no swapchain in `ferrocad_wgpu`: frames go to an offscreen
texture (image path) or the presenter's exportable texture (zero-copy path).
wgpu 30 therefore never surfaces an acquisition error here; the window surface is
gpui's. `trace::surface_status` maps wgpu 30's `CurrentSurfaceTexture` outcomes
(`Success`, `Suboptimal`, `Timeout`, `Occluded`, `Outdated`, `Lost`,
`Validation`) for a host that does own a surface, and `OutOfMemory` is reported
through the device error callback.

### Callback ownership

A wgpu device has exactly one `on_uncaptured_error` handler and one device-lost
callback. gpui's window renderer installs its own (it records errors silently in
`bite-gp-wgpu`'s `DeviceErrorState`). **Trace mode replaces those handlers on the
device the renderer wraps**, so the log can see a validation error that gpui would
otherwise swallow. That is deliberate; it is also why trace mode is not for
shipment. Without trace mode the handlers are untouched.

## Reproduce

The toy edition is the reproduction host. Cap the build jobs (the host lost a
GNOME session to memory pressure on 2026-10-21) and never leave more than one
GUI process running.

```sh
cd /home/john/projects/ferrocad/ferrocad    # the workspace root

# 1. Build once.
CARGO_BUILD_JOBS=2 cargo build -p ferrocad_toy

# 2. One bounded run, one log.
mkdir -p target/trace
FERROCAD_TRACE=1 timeout 60 ./target/debug/ferrocad_toy \
    > target/trace/toy.log 2>&1
echo "exit=$?"          # 124 means the timeout stopped it, as intended

# 3. Exercise the window while that run is up: resize the window (drag or
#    Alt+F10 twice), scroll to zoom, drag to orbit, and open/apply
#    View → Grid Overlay (Coin) from the commands bar (it has no default
#    accelerator; Ctrl+Shift+S is Toy_MakeSlab).

# 4. Read the trail around the last picture.
grep -n "wgpu \|device lost\|black (\|recovered\|resize:" target/trace/toy.log
tail -80 target/trace/toy.log
```

A non-interactive smoke run (no resizing) is still useful and is what CI can do:

```sh
FERROCAD_TRACE=1 timeout 20 ./target/debug/ferrocad_toy \
    > target/trace/smoke.log 2>&1
grep -c "frame .*: encode" target/trace/smoke.log   # frames rendered
grep -n "wgpu \|device lost" target/trace/smoke.log  # must be empty
```

The headless example exercises the program pipeline without a window (and does
run the black-frame probe, because it reads back):

```sh
PYTHONPATH=python cargo run -p ferrocad_shell_python --example inventor_roundtrip \
    -- --coin-overlay target/trace/coin.png
# (rebuild the example first if the workspace changed)
```

Tests:

```sh
CARGO_BUILD_JOBS=2 cargo test -p ferrocad_wgpu -p ferrocad_shell_python --offline \
    -- --test-threads=1
```

The GPU tests skip (rather than fail) when no adapter exists. The resize/program
test is `renderer::tests::a_program_view_survives_resize_between_frames`; the
black-frame classifier has CPU tests in `ferrocad_wgpu::trace::tests`.

## The 2026-10-21 run on this machine

Adapter: `Intel(R) UHD Graphics 630 (CFL GT2)`, Vulkan, Mesa 26.0.3, 4x MSAA,
`Rgba8UnormSrgb`, `min_uniform_buffer_offset_alignment = 64`.

- A 15 s traced windowed run presented through `dma-buf + sync_file`, drew a
  4-view / 49-packet frame with the Coin grid program (`programs=1`), resized
  twice at startup (640x480 -> 1176x940 -> 1176x938), and logged **no** wgpu
  error, device loss, presenter failure or black readback.
- The renderer re-encoded continuously (~13 fps) while the app was idle: frames
  1..187 over 14.3 s, all `views=4 packets=49 programs=1`. At the time the
  presenter owned a **single** exportable buffer, which the `gpui_interop`
  documentation explicitly says must not be written again until the consumer has
  sampled it ("keep a ring of buffers for a producer that renders
  continuously", `gpui_interop-0.1.0/src/wgpu_dmabuf.rs:246-249`). That was the
  leading hypothesis for an intermittent black/torn frame; the grid's
  full-screen fragment shader makes each frame longer, widening the window in
  which the previous frame has not been sampled. It is now fixed by the ring
  described in §10 of the assessment.
- The renderer-level path is ruled out for the tested cases: the multi-view
  program frame draws correctly at 4x MSAA before, after and between resizes.
- A mouse-only gesture was injected through a temporary `/dev/uinput` device
  (move to the viewport, scroll, drag). The camera trace never changed and the
  repaint loop stopped when the gesture was delivered, so the events did not
  reach the viewport in this session. No wgpu error was produced. The
  `view I eye=… projection=…` lines are what make this checkable in a live
  session; interactive resize/orbit/dialog coverage still needs a human at the
  window (or a session that permits screenshot/input automation).

Ranked hypotheses when a traced run shows no wgpu error:

1. **Single dma-buf reused while gpui still samples it** (presentation, not
   wgpu). Evidence: continuous encode at a steady rate, one output buffer, the
   upstream warning. **Addressed 2026-10-21**: `interop.rs` now allocates a
   three-deep ring, prefers the handle's `release` completion descriptor, and
   falls back to a `reuse_distance >= RING_DEPTH` rule; see
   `gpu-interop-assessment.md` §10 and the rerun below.
2. **Presenter failure masked as a black canvas.** `present` consumes the
   encoded commands; if a paint happens after `draw` returned `false` (or after
   `rebuild` cleared `commands`), the canvas paints nothing. **Addressed
   2026-10-21**: such a paint repaints the last complete frame, and a draw
   failure retires the presenter after that repaint rather than before it. The
   trace's `presenter: <stage> failed` line and the presenter's status note remain
   the tell for a real failure.
3. **Device loss/OOM** under memory pressure. The trace names it directly; none
   was seen.
4. **Depth/MSAA invalidation across resize.** Ruled out at the renderer level by
   the resize test; the pipeline key includes sample count and format.

### The ring fix: traced rerun (2026-10-21)

Same command, after the ring landed:

```sh
FERROCAD_TRACE=1 timeout 30 ./target/debug/ferrocad_toy \
    > target/trace/toy-ring-final.log 2>&1
# exit=124 (the timeout stopped it)
```

Excerpt:

```text
ferrocad: viewport presenting through dma-buf + sync_file (3 buffers)
ferrocad trace: t=154ms presenter: ring depth=3 target=dma-buf + sync_file size=640x480 release_capable=true
ferrocad trace: t=182ms presenter: ring depth=3 target=dma-buf + sync_file size=1176x940 release_capable=true
ferrocad trace: t=305ms presenter: ring depth=3 target=dma-buf + sync_file size=1176x938 release_capable=true
ferrocad trace: t=664ms frame 5: presenter slot=2 depth=3 first_use=true submission=3
ferrocad trace: t=2367ms frame 6: presenter slot=1 depth=3 reuse_distance=2 via_release=true submission=4
ferrocad trace: t=3291ms frame 8: presenter slot=0 depth=3 reuse_distance=5 via_release=false submission=6
```

36 frames encoded over 23 s while the window was active (the idle app then
stopped requesting paint), 35 slot selections: four first uses, 30 chosen by the
consumer's release signal at a reuse distance of 2, and one conservative reuse at
distance 5 (`via_release=false`) after a lull when no release had been observed.
No reuse was below the ring depth. The two startup resizes reallocated all three
slots. No `wgpu` error, device loss, encode/submit/import failure or leftover
process. The run is still non-interactive: it does not prove the Coin-grid black
screen is gone, only that the overwrite race is no longer the unconditional
behaviour.
