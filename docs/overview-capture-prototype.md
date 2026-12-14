# Live window capture on Hyprland 0.57: prototype findings

Gate question: can our own client, outside the compositor (no plugin), show **live** previews of
**every** window, including those on other workspaces, cheaply enough to build a Mission-Control-style
overview on? This decides whether a from-scratch overview, a single Rust binary like wsx and waybar-docker,
is worth building. hyprshell was dropped for lacking live previews (AGENTS.md, "Tried and dropped").

**Verdict: GO.** Both capture protocols work. They deliver live content from windows that are not on
screen (other workspaces, special/scratchpad workspaces, XWayland) at 60 fps per window, with one
refresh between asking for a frame and having it. With dmabuf buffers an 18-window overview costs
Hyprland roughly a fifth to two fifths of a core and of the GPU while it is open, depending on how
often tiles update. The overview will have to cap its own update rate, because the compositor reports
the whole window as changed on every repaint. GPU memory, the open risk after the first round, is
solved by drawing the previews ourselves. A shared pool of 4 capture buffers (42 MB) serves 18
windows at about 5 fps each. Presenting the captures directly takes 260–390 MB. The pool costs
Hyprland about the same, as long as the overview caps its own commits to 10–20 per second (see
"Client-side downscale (EGL)"). Two things from the Framework 16 (AMD) change the design, not the
verdict. Captures only advanced while the monitor showing the window's workspace was repainting, so
the overview will likely have to make every such monitor repaint while it waits for captures (shown
to work on the overlay's own monitor). And on amdgpu the pool's
buffers could not be reused for a smaller window, so slots have to match window sizes exactly
(see "AMD / Framework 16").

Measured on 2026-12-14 on the Framework 12 (Intel Raptor Lake-P UHD, i915), eDP-1 1920×1200 at
scale 1.5, 60 Hz, inside the author's live session, Hyprland 0.57.2 (lionheartp). The Framework 16
(AMD) results are in their own section, "AMD / Framework 16".

## The prototype

`tools/overview-proto/` is a standalone Cargo crate. It is not built into the image or tested by CI.

```
cd tools/overview-proto && cargo build --release
./target/release/overview-proto                     # active window, hyprland export, shm
./target/release/overview-proto --all --proto ext --buf dmabuf
./target/release/overview-proto 0x55bacec86c30 --buf dmabuf --timeout 10 -v
./target/release/overview-proto --help
```

It opens a full-screen `zwlr_layer_shell_v1` surface on the OVERLAY layer with exclusive keyboard
focus and draws a dimmed backdrop (a 1×1 shm buffer stretched with `wp_viewporter`). Each window
gets a desync `wl_subsurface` in a grid. **The capture buffer itself is attached to that subsurface**
and scaled down by `wp_viewporter`. The client never touches pixels: with dmabuf the path is
zero-copy, and the compositor does the scaling when it composites. It exits on Esc, when the layer
surface is closed, and on `--timeout` (default 30 s, clamped to 1–120 s). A separate watchdog thread
exits 5 s past the timeout even if the main loop is stuck in a Wayland or driver call. Esc was
exercised for real: one run ended when it was pressed mid-test. `--fps N` caps captures per window.

On exit it prints per-window frame rate, capture latency (request sent → `ready` received), frame age,
and damage fraction. It also prints its own CPU/GPU and Hyprland's over the run after a 2 s warm-up,
and the binary's RSS. **How cost is measured:** CPU is the whole Hyprland process (all threads) from
`/proc/<pid>/stat`, in % of one core. GPU is the sum of busy time over *all* i915 engines (render,
copy, video) of Hyprland's DRM clients from `/proc/<pid>/fdinfo`, in % of wall time ("n/a" when there
are no counters), since `intel_gpu_top` isn't installed. Busy time is not work: the same job reads as
more busy % when the GPU runs at a lower clock, which is why the GPU figures below come as ranges.

Stack: `wayland-client` 0.31, `wayland-protocols` (staging) for the ext protocols,
`wayland-protocols-wlr` for layer-shell, and `wayland-scanner` for `hyprland-toplevel-export-v1.xml`
(vendored from hyprland-protocols). libgbm is `dlopen`ed (the host has `libgbm.so.1` but no gbm-devel)
to allocate dmabufs. `--render egl` (below) adds a dlopen'd EGL/GLES2/wayland-egl binding and switches
`wayland-backend` to the system libwayland (also dlopen'd), so EGL can share the connection. About
3,600 lines.

## Which protocols worked

All of them, with both buffer types:

| protocol | addressing | shm | dmabuf |
|---|---|---|---|
| `hyprland_toplevel_export_manager_v1` v2 | `capture_toplevel(handle)`, where handle = **low 32 bits** of the `hyprctl clients` address | ✅ | ✅ (no modifiers advertised; we allocate) |
| `ext_image_copy_capture_manager_v1` + `ext_foreign_toplevel_image_capture_source_manager_v1` + `ext_foreign_toplevel_list_v1` | ext toplevel handle; its `identifier` **equals `stableId` in `hyprctl clients -j`** (e.g. `18000009`), an exact mapping (all 18 windows in the scale test matched) | ✅ | ✅ (advertises AR24/XR24 with 6 modifiers each, incl. Intel CCS) |

Both deliver identical content: the window's own surfaces, without Hyprland's border, rounded corners
or shadow, at the buffer's **physical** resolution. A 1276×770 logical window arrives as 1914×1155 at
scale 1.5. The first frame needs `ignore_damage` (hyprland export) so a window that is not repainting
still yields an image right away.

**The standard ext protocol is the better primary.** It is the cross-compositor route (it would also work
under Niri, an idea parked in AGENTS.md). It advertises modifiers, so we can allocate the compressed
buffers the GPU prefers, and in the measurements below it was the cheapest. The stableId match makes
its handles exact. The hyprland export makes a fine fallback, and its 32-bit truncated handle is
only a theoretical collision risk.

## Non-visible windows (the critical question)

**Yes: content is delivered for windows that are not on screen, live.**

- Windows on other workspaces (2, 9, 11–23, while workspace 3 was shown): captured at 60 fps. Real
  apps (Slack, Firefox, Alacritty) showed their actual current content, not black frames.
- A window on a special (scratchpad) workspace, `special:proto`: 60 fps, correct content. Hyprland has
  no separate "minimised" state; special workspaces and tab groups are how windows get hidden.
- Native Wayland (mpv) and XWayland (glxgears) alike. Two screenshots of a hidden mpv's preview taken
  1 s apart differ across the whole preview area, so it is live, not a frozen snapshot.
- Caveat: a client that throttles its own rendering while hidden (browsers do) will show whatever it
  last drew. That is correct content, but it may not animate. Untested: an inactive tab of a Hyprland
  group (`hidden: true`). It is very likely the same render path, but check it in the real build.

## shm vs dmabuf, cost, frame rate, latency

Two animated windows (mpv `testsrc2` 60 fps + glxgears, both on hidden workspace 9), 60 fps each =
120 captures/s. The ranges come from two sessions: one run each in the first, and three interleaved
runs of 6 s in the second, after the review fixes (below). Hyprland idle: 2–5 % CPU, 1–4 % GPU. The
overlay alone, with no capture, adds nothing measurable.

| run | Hyprland CPU | Hyprland GPU (all engines, busy %) | capture latency p50 / p95 | frame age p50 |
|---|---|---|---|---|
| hyprland export, shm | 24.7 % | 44.2 % | 16.7 / 17.4 ms | 4–12 ms |
| ext, shm | 23–25 % | 45–48 % | 16.7 / 17.6 ms | 3–13 ms |
| hyprland export, dmabuf (gbm implicit = Y-tiled) | 8.4–9.7 % | 21–40 % | 16.7 / 19.5 ms | 3–5 ms |
| hyprland export, dmabuf, `--mod` CCS `0x0100000000000008` | 8.6–9.4 % | 16–36 % | 16.7 / 18.5 ms | 2.5–5 ms |
| **ext, dmabuf (CCS, compositor-advertised)** | **7.8–9.0 %** | **12–29 %** | 16.7 / 18.9 ms | **2–5 ms** |

GPU busy % roughly doubled from the first session to the second for every dmabuf mode. CPU did not
move, so this looks like the GPU clocking lower and the same work reading as more busy time. Within a
session, the order never changed: ext dmabuf < hyprland dmabuf < shm.

The client itself: under 1 % CPU and 0 % GPU (it renders nothing). RSS is **3 MB** with shm and
**40 MB** with dmabuf. The difference is libgbm plus Mesa's iris driver mapped in; the dmabufs
themselves are GPU memory, see below.

- **shm is out.** Every frame is a GPU→CPU readback in the compositor: about 2.5× the CPU and up to 4×
  the GPU of dmabuf, and it collapses at scale (below).
- **dmabuf with the compositor's modifier is the cheapest.** The hyprland export doesn't say which
  modifiers it accepts. It took CCS when we forced it, but a real client would be guessing.
- **Capture latency is one refresh (16.7 ms).** That is request → `ready`, i.e. how long the compositor
  takes to fill a buffer. It is *not* source-to-screen latency: showing the preview costs at least one
  more repaint after `ready`, and that part was not measured (it would need presentation feedback).
  "Frame age" is the compositor's capture timestamp (CLOCK_MONOTONIC) to the client receiving
  `ready`: 2–5 ms with dmabuf.
- **Pacing matters.** Requesting the next capture only from `wl_surface.frame` (the compositor's "good
  time to draw the next frame" hint) gave 30 fps. Requesting it the moment a frame is ready, with 2–3
  buffers per window, gives 60 fps.
- **Capture only advances when the output repaints.** With `--no-display` (capture, never present),
  the rate fell to ~21 fps with 36–90 ms latency: nothing was redrawing the monitor. An overview keeps
  the output repainting with its own commits, so this is a non-issue there. But a "warm the cache in the
  background before the overview opens" design would be slow.

## Scale: 18 windows

15 animated mpv windows (each alone on hidden workspaces 9, 11–23) + glxgears + Slack/Firefox/Alacritty
(static, hidden), ext + dmabuf, two 9 s runs per row. Baseline is the overlay up with nothing captured:
Hyprland 9–17 % CPU (the 15 hidden mpv windows committing 60 frames/s each cost that on their own) and
0 % GPU.

| per-window cap (`--fps`) | captures/s total | Hyprland CPU | Hyprland GPU |
|---|---|---|---|
| none | 667–689 (~38 fps per window) | 27–43 % | 28–31 % |
| 30 | ~538 | 40–41 % | 28 % |
| 15 | ~269 | 34–35 % | 22 % |
| 5 | ~90 | 26 % | 10 % |

Uncapped, the compositor tops out around 690 captures/s here (each window at ~38 fps, capture
latency p50 30 ms), and the overview stayed smooth. The hyprland export behaved the same (667/s,
40.5 % CPU, 34 % GPU). shm managed only 219/s (~12 fps per window, 80 ms).

**Cost is not proportional to captures.** Going from ~670 to ~90 captures/s (7×) cut GPU time 3× and
Hyprland's CPU above baseline about 2×. A large share follows how often the screen is recomposited:
every tile update makes Hyprland redraw the whole overlay, including all 18 previews scaled down from
full-size textures. So no per-capture figure extrapolates reliably. Read the table instead: **an
18-window overview at 5–15 fps per tile costs Hyprland roughly 10–22 % GPU busy time and 10–25
points of CPU above baseline**, only while it is open. To get further down, cut repaints as well as
captures: commit all tile updates together once per frame instead of one desync subsurface each.

## Review corrections

A code review (codex) of the first version found real problems. They are fixed, and the numbers
above were re-measured where they depended on them:

- Two memory-safety bugs in the dmabuf path: libgbm could be unloaded before the buffer objects that
  used it were freed (at exit), and buffer-release events could mark the wrong buffer free after a
  stale buffer was removed. Neither showed up in the runs, but either could crash or let the client
  draw into a buffer the compositor was still showing.
- The ext path told the compositor that *every* buffer was entirely stale on every capture, which could
  have forced full copies by itself. It now sends only the damage that buffer is missing. Hyprland still
  reported 100 % damage per frame afterwards, including for an idle Slack, so finding 1 under
  "Surprises" stands as compositor behaviour.
- The 15-window projection was extrapolated linearly from one saturated run. It is replaced by the
  measured `--fps` table above, which shows the cost is not linear.
- Latency wording, the GPU metric's definition (all engines; "n/a" when unavailable, not 0) and the
  stableId mapping (now fails closed when a stableId matches nothing, instead of silently falling back
  to class+title) were corrected.

## Surprises

1. **Damage is not honoured.** Both protocols report 99–100 % of the buffer damaged on *every* frame,
   even for an idle Slack on a hidden workspace or an idle terminal, and even when the client asks only
   for the regions its buffer is missing. A capture of a static window is never skipped or held back
   until it changes, so **cost follows windows × update rate, not activity**, and the client must
   throttle. Whether Hyprland copies less internally for partial damage could not be observed, since it
   never reports any.
2. **The ext identifier is `stableId`.** It is not the address, but `hyprctl clients -j` exposes it, so
   the mapping is exact. Matching by title would break on duplicates and on title changes. The
   prototype only falls back to class + title, labelled, for a window without a stableId.
3. **The hyprland export handle is a truncated address** (`uint` = low 32 bits), as its XML says.
4. **GPU memory, not time, is the real scaling problem** when captures are presented directly. One
   full-resolution capture buffer of a 1914×1155 window is **10.5 MB** as allocated (Y-tiled CCS pads
   it beyond the 8.8 MB of 1914×1155×4; the size the kernel reports for the dmabuf), and zero-copy
   display needs 2–3 per window (one presented, one being filled): 18 windows measured **260 MB**
   (36 buffers) at a 5 fps cap and **390 MB** (54) uncapped, on an iGPU that shares system RAM. Neither
   protocol can ask the compositor for a smaller image. The EGL mode below fixes this.
5. With 0.57, `hyprctl clients -j` gives windows on a special workspace a `workspace` object without an
   `id` (`{"name":"special:proto","type":"special",…}`). The overview must key workspaces on `name`.
6. The window's preview size from `hyprctl` is logical (875×600 for mpv) while the buffer is physical
   (1313×900). Lay out by aspect, not by pixel size.

## HiDPI / scale

Buffers arrive at full physical resolution, so there is no blur from upscaling. The compositor scales
down when compositing the viewported subsurface. At ~2.3× (a 2×2 grid) Slack's UI text was
crisp and readable in the preview. At ~5× (an 18-window grid) previews are thumbnails, and
fine text aliases a little (the compositor samples without mipmaps). Fine for recognising windows. If
it matters, client-side downscaling with a proper filter fixes it, and that is the same change as
fixing memory (next section). On the Framework 16 (two monitors at scales 1.6 and 1.5) each capture
again arrived at its own full buffer size, and nothing scale-specific came up. Multiple monitors do
matter for capture rate, though (see "AMD / Framework 16").

## Client-side downscale (EGL)

The second round (2026-12-14, same machine and session conditions; Mesa 26.2.8, kernel 7.3.6) tested the
memory fix proposed by the first: don't present capture buffers, draw them yourself. `--render egl`:

- captures go into a **shared pool** of full-size dmabufs (`--pool N`, default 4; `--pool 0` = one per
  window). A pool slot is one gbm buffer object allocated at the largest capture size seen so far. Each
  capture size gets its own `wl_buffer` and `EGLImage` *view* of the same memory (same planes and
  strides, smaller width/height), because ext_image_copy_capture requires the buffer to match the
  source size exactly. One slot therefore serves windows of every size. All views showed correct
  content, the compressed ones included;
- on `ready`, the buffer is imported (`EGL_EXT_image_dma_buf_import_modifiers`, cached per view) and
  drawn downscaled into the window's own tile texture with a box filter (`--filter linear` for a
  single bilinear tap). The downscale runs in a second, surfaceless GL context. Tiles are
  triple-buffered and flip only when their downscale's fence signals. A texture is written again only
  after the overlay frame that last sampled it is done: if needed, the copy context waits for that
  frame's fence on the GPU (`eglWaitSyncKHR`). That never happened in the measured runs;
- the slot goes back to the pool when a sync_file (`EGL_ANDROID_native_fence_sync`) says our GPU read
  finished (`--reuse fence`, default), or as soon as the read is flushed (`--reuse flush`, see
  synchronisation below);
- all tiles are drawn into the overlay's own surface, **one commit per frame**, paced by
  `wl_surface.frame`, with `eglSwapBuffersWithDamageKHR` damaging only the tiles that changed.
  `--commit-fps N` caps the commit rate. `--rounds` hands out a shared pool only when all of it is
  free, so captures come in batches.

Measurements use the same 18-window scene as before (15 animated mpv on hidden workspaces 9 and 11–23,
glxgears on 9, Slack/Firefox/Alacritty hidden). Baseline this session, overlay up with no capture:
Hyprland 3.2 % CPU, 0.2 % GPU in both render modes. That is lower than the first session's 9–17 %:
the hidden mpv windows evidently did not render without a capture this time. Ranges are two
interleaved runs of 8 s each (6 s measured).

### 1. Modifiers

Hyprland offers XR24/AR24 with `LINEAR`, X-tiled `…01`, Y-tiled `…02`, Gen12 RC CCS `…06`, Gen12 RC CCS
with clear colour `…08`, and `INVALID` (implicit). Mesa's EGL imports **every one of them for
sampling**, none external-only. It also lists `…07` (Gen12 MC CCS, external-only), which the compositor
does not offer. Each offered modifier was forced in turn (`--mod`, which now applies to the ext
protocol too). All five imported, captured at 60 fps and rendered correctly (checked by screenshot).
Given the intersection, gbm picks `…08` (3 planes: main, CCS, clear colour). The compressed buffer's
dmabuf is no larger: for a 1313×900 window, linear and `…08` both measured 6.3 MB. "Measured" means
the size the kernel reports for the dmabuf (`lseek` to its end; all planes here are one buffer
object). Whatever compression metadata the driver keeps outside the object (Gen12's AUX mapping) is
not counted. Every memory figure in this report is that dmabuf size, so read them as close lower
bounds. So the allocation rule is: the compositor's offer ∩ EGL's importable list, minus `INVALID`,
and let gbm choose, and re-check the modifier when a buffer is reused for another session. Smaller
views of a compressed buffer worked every time here. That is an observation on this driver, not a
guarantee of the format: on amdgpu no view of a tiled buffer imported (see "AMD / Framework 16").

### 2. Synchronisation

Probed on every capture (a review pointed out where the first version of this section overclaimed;
the timing test and its control below were added because of it):

- **At `ready`, no write fence is pending on the buffer.** The dmabuf never had an unsignalled write
  fence when `ready` arrived (`poll(POLLIN)` on its fd, 0 in several thousand captures, no poll
  errors). This shows Hyprland's copy completed or left no implicit fence; it does not prove which.
  Either way, our read is ordered after any implicit write fence by the kernel.
- **Our read is visible to the kernel.** Straight after the downscale is flushed, the dmabuf has an
  unsignalled fence (`poll(POLLOUT)` fails) in 100 % of cases. No write was pending a moment earlier,
  and the compositor has no capture into that buffer in flight, so that fence is most likely our read
  (iris attaching implicit fences to imported buffers); the probe itself cannot tell whose fence it
  is.
- **Hyprland waits for our read before writing again (timing test plus control).** `--read-load 300` makes our
  read take 44 ms of GPU time (the downscale drawn 300 times). `--pool 1 --reuse flush` hands the one
  buffer back for the next window's capture as soon as that read is flushed. Three windows took turns
  through that buffer. A compositor that ignored our fence would write and report `ready` about one
  refresh later, while our read still had ~25 ms to go. Instead, **0 of 134** captures reported
  `ready` before our read had finished. Capture latency went from 4–7 ms (`--reuse fence`, same load)
  to **41–45 ms**, i.e. our read's duration. The capture timestamp → `ready` interval went from 1.5 ms
  to 32–35 ms. The earlier unloaded version of this check (0 of 1,149) could not tell waiting apart
  from our read simply finishing first. This one can, but on its own it cannot tell a wait on our
  fence from Hyprland's copy queueing behind our long GPU job. **Control:** `--busy-load 1000` keeps
  our GPU just as busy (86 % vs 86–94 %), in a separate batch that never touches the capture buffer,
  with the same `--pool 1 --reuse flush`. Capture latency stayed at one refresh (15.3 ms p50), our
  read finished in 0.6 ms, and again 0 of 289 were early. So the delay follows the fence on the
  buffer, not GPU load. That is consistent with Hyprland's copy waiting on the buffer's implicit
  (reservation) fence. The dependency itself was not traced (e.g. with i915 tracepoints).

So on i915 with Hyprland 0.57 **no explicit sync was needed**: Hyprland's next write into a buffer
waited for our read, and no write fence was ever pending when `ready` arrived.
A real client can still wait on its own fence before reusing a buffer (`--reuse fence`): it costs
no CPU, only pool throughput, and it is the safe choice on a driver or compositor that drops
implicit sync. ext_image_copy_capture v1 has no explicit-sync route for the capture buffer anyway.
On AMD the same test could not separate the two explanations (see "AMD / Framework 16"). Screenshots can only rule out persistent corruption, not a transient torn frame; the timing
test is what carries the conclusion.

**One unexplained effect.** In the 18-window scene, while the overlay presents frames, our downscale
finishes on the GPU about one refresh after it was submitted (p50 16–19 ms, from `ready` to fence
signalled). With no overlay commits it takes ~1 ms (p50 0.94 ms). With three windows it takes ~1 ms
(0.9 ms) even while presenting, and 1.7 ms with four, so the delay grows with the scene's load. It is a GPU-side wait: the CPU cost per downscale is ~0.1 ms,
and a blocking wait on the fence also took 12–18 ms. It is not our own queue: neither a separate GL
context nor triple-buffered tiles changed it. Presumably the GPU schedules our work behind the
compositor's frame (Hyprland asks for a high-priority context), but that was not proven. Its only
consequence is throughput: with `--reuse fence` a slot turns around in about two refreshes (capture,
then downscale), so **a pool of N slots caps captures at roughly 25–30 × N per second** (4 → ~105/s,
8 with `--reuse flush` → 190–235/s).

### 3. Cost

| mode (18 windows) | captures/s | Hyprland CPU | Hyprland GPU | overview client CPU / GPU | capture buffers |
|---|---|---|---|---|---|
| subsurface, `--fps 5` | 90 | 12.5–13.9 % | 7.3–7.8 % | 1.0–1.2 % / 0 % | 260 MB (36) |
| EGL pool 4, `--fps 5`, commits uncapped (37/s) | 90 | 24–25 % | 11.2–11.4 % | 6.0–6.5 % / 3.4 % | 42 MB (4) |
| EGL pool 4, `--fps 5 --commit-fps 20` | 90 | 17.2 % | 8.1–8.3 % | 4.2–4.3 % / 2.6–2.7 % | 42 MB (4) |
| EGL pool 4, `--fps 5 --commit-fps 10` | 81–83 | 10.2–10.4 % | 5.6–5.7 % | 2.7–2.8 % / 1.9 % | 42 MB (4) |
| EGL one per window, `--fps 5 --commit-fps 20` (11 commits/s) | 90 | 10.1–10.2 % | 5.7–5.8 % | 2.3–2.4 % / 2.2 % | 130 MB (18) |
| subsurface, `--fps 15` | 256–267 | 23–34 % | 15–21 % | 1.8–5.5 % / 0 % | 390 MB (54) |
| EGL pool 4, `--fps 15 --commit-fps 20` | 105 (pool-bound) | 18.1–20.4 % | 8.5–9.4 % | 5.2–5.3 % / 3.1–3.2 % | 42 MB (4) |
| EGL pool 8, `--fps 15 --reuse flush --commit-fps 20` | 191–200 | 22.5–22.8 % | 10.6–10.8 % | 7.3–8.0 % / 5.5–5.6 % | 84 MB (8) |
| subsurface, uncapped | 671–674 | 41.5–44.3 % | 29.7–30.2 % | 5.0 % / 0 % | 390 MB (54) |
| EGL pool 8, uncapped, `--reuse flush --commit-fps 30` | 221 (pool-bound) | 25.2–25.5 % | 12.6 % | 9.5 % / 6.4 % | 84 MB (8) |

**Hyprland's cost follows the overlay's commits, not the captures, and not the damaged area.** At a
fixed 90 captures/s with pool 4, Hyprland's CPU went 25 % → 17 % → 10 % as commits went 37 → 20 →
10 per second. That is about 0.7–0.8 points of CPU and 0.3 points of GPU per commit per second. Partial
damage alone did little: with only 7 % of the surface damaged per frame instead of 100 %, uncapped
went from 24.5 % to 20.7–21.9 % CPU. The same experiment also explains the first round's "cost is
not proportional to captures". A small shared pool makes this worse if left alone: windows take turns
through 4 buffers, so their tiles change at scattered moments and every change is a commit. With one
buffer per window, captures requested together also complete together, and the commits batch
themselves (11/s for 90 captures/s). Capping the commit rate gets the same effect with the small pool.
`--rounds` (hand out the pool only when all of it is free) did not: the round's fences still signal at
slightly different times (39 commits/s, 20 % CPU).

**Does one client surface cut Hyprland's recomposite cost? Only with the commit rate under control.**
Uncapped, the EGL overlay costs Hyprland about twice what desync subsurfaces do for the same captures
(25 % vs 13 % CPU). At 20 commits/s it costs ~25 % more Hyprland CPU than subsurfaces (17 % vs
12.5–13.9 %) at similar GPU (8.1–8.3 % vs 7.3–7.8 %). At 10 commits/s it is cheaper (10 % CPU, 5.7 %
GPU), with tiles slightly under the 5 fps asked for (81–83 captures/s instead of 90). Either way it
holds 6× less buffer memory. The client pays for
it: 2–10 % of a core and 2–6 % GPU busy (the subsurface client is near 0 % GPU), and 57–63 MB RSS
with EGL and Mesa loaded. The import + downscale costs ~0.1 ms CPU per capture, and drawing and
swapping a frame ~0.35 ms.

After the review fixes (frame fences on tile textures, modifier check on slot reuse, error-aware
polling), spot checks of the EGL rows showed the new tile wait never triggering and no poll errors,
so the code path measured above is unchanged. The re-check itself ran with the author's screensaver
open (a fullscreen, constantly animating terminal) as a 19th window. That raised every mode's cost,
the subsurface baseline too (24 % CPU), so those runs are not in the table. Within them, the
commit-capped EGL modes stayed level with subsurfaces (20–25 % vs 24 % CPU).

### 4. Memory, pool vs per window

| 18 windows (16 × 1914×1155-class + smaller) | buffers | memory |
|---|---|---|
| subsurface (zero-copy), `--fps 5` (and one `--fps 15` run) | 36 | 260 MB |
| subsurface, uncapped, and most `--fps 15` runs | 54 | 390 MB |
| EGL, one buffer per window (`--pool 0`) | 18 | 130 MB |
| EGL, shared pool of 8 | 8 | 84 MB |
| EGL, shared pool of 4 | 4 | **42 MB** |

(dmabuf sizes, see above.) The pool's slots are sized for the largest window (10.5 MB at 1914×1155), so pool memory is
N × largest window, independent of the window count. The tiles themselves are small: at most
18 × 312×188 px × 4 bytes × 3 buffers ≈ 13 MB (less with double buffering). That is GPU memory the
pool numbers above do not include. The
pool's limit is throughput, not memory: roughly 25–30 captures/s per slot (see above). For 18 windows
at 5 fps, 4 slots are enough. At 15 fps, 8–10 are needed (84–105 MB), still a quarter of direct
presentation.

### 5. Quality

At the 18-window grid (1914×1155 → 312×188 px, 6.1×) the box filter (4×4 bilinear taps per output
pixel, ≈ 8×8 source pixels) gives visibly cleaner previews than either single-sample path: Slack's
sidebar labels ("Unreads", "Threads", "Huddles", "Drafts & sent") are legible with it, while the
compositor's sampling in the subsurface mode, and our own single bilinear tap, break letters apart
into aliased fragments (screenshots compared at 2×; not committed because they show the author's
Slack). At 2.3× (four windows) the box filter uses 2×2 taps and text was crisp. Mipmaps were not
needed: generating them would mean copying every capture into a mipmapped texture first, and a box
filter matched to the scale does the job in the one draw. The filter costs nothing measurable.

## AMD / Framework 16

Measured on 2026-12-14 on the Framework 16: Radeon 780M (Phoenix1, amdgpu, the only GPU), Mesa
26.2.8, Hyprland 0.57.2. eDP-1 2560×1600 at 165 Hz, scale 1.6; DP-2 3840×2160 at 60 Hz, scale 1.5.
The overlay opens on the focused monitor, DP-2 unless noted. GPU % on this machine comes from
amdgpu's fdinfo and is not directly comparable to i915's. The four capture modes ran from the main
build (c295390); the EGL runs used this branch.

### Capture modes

All four modes work at 60 fps per window, p50 latency 16.7 ms, no failed captures. dmabuf works on
amdgpu: the hyprland export gets the implicit modifier (`INVALID`), the ext protocol gets AMD DCC
(compressed) modifiers with 2–3 planes. Two animated windows (glxgears at 3834×2115, mpv at
1313×900):

| mode | Hyprland CPU | Hyprland GPU |
|---|---|---|
| idle (no overlay) | 5.2 % | 9.8 % |
| hyprland export, shm | 41.7 % | 32.5 % |
| hyprland export, dmabuf | 8.7 % | 42.3 % |
| ext, shm | 37.7 % | 44.3 % |
| ext, dmabuf | 8.7 % | 35.1 % |

As on Intel, shm costs CPU and dmabuf does not. Client RSS is 3 MB with shm and 49 MB with dmabuf.
Five windows with ext + dmabuf on DP-2: uncapped 249 captures/s (9.7 % CPU, 42 % GPU); `--fps 15`
about 13 fps each (4.2 % CPU, 14 % GPU).

### Captures follow the repaints of the window's monitor

**A window's capture advanced at the rate of the monitor that owns its workspace**, not the monitor
the overlay is on:

- overlay on DP-2: the DP-2 windows ran at 60 fps, the eDP-1 window (workspace 1) at 9 fps,
  p50 latency 122 ms;
- overlay on eDP-1: the eDP-1 window ran at 164 fps, the four DP-2 windows at about 1 fps,
  p50 latency 640–830 ms.

Capture rate therefore follows refresh rate (165 Hz gives 164 captures/s per window), so a per-tile
cap matters more on high-refresh panels.

The same effect appears on one monitor once captures are capped. With `--fps 15` and nothing
else moving on DP-2, four hidden windows on DP-2 captured at 1.8–2.3 fps each (p95 latency
1–2 s), in subsurface and EGL mode alike. Uncapped, they ran at 60 fps. The earlier `--fps 15`
run above (13 fps, p50 52 ms) had terminals updating on screen. On the Framework 12, one capped
window got 13.4 fps at p50 48 ms with a busy terminal on screen. So
Hyprland evidently serves a pending capture of a hidden window at the next repaint of its monitor and
does not schedule one for it. Uncapped capture keeps itself going because each overlay commit is
the repaint that serves the next request. A capped request waits for whatever repaints next. That
is inferred from behaviour; Hyprland's source was not read. It may also be why the Intel
`--commit-fps 10` row reached only 81–83 of the 90 captures/s asked for.

**Fix, tested on the overlay's own monitor:** `--kick` commits the overlay with 1 px of damage
alongside each capture request. Four windows on a static DP-2, EGL mode, one buffer per window:

| | per window | capture latency p50 | Hyprland CPU | Hyprland GPU |
|---|---|---|---|---|
| `--fps 15` | 2.3 fps | 21 ms (p95 943 ms) | 1.8 % | 3.0 % |
| `--fps 15 --kick` | 15.1 fps | 8–21 ms | 5.5 % | 28.3 % |
| `--fps 15 --kick --commit-fps 20` | 14.9 fps | 31 ms | 4.9 % | 12.8 % |
| `--fps 5 --kick --commit-fps 20` | 5.0 fps | 11 ms | 3.0 % | 6.8 % |

The kick is issued when a capture is actually submitted, including one handed a buffer from the
shared pool's queue: with `--pool 1` and three windows, `--fps 15` gave 12 fps per window without
it and 15.0 with it. Under `--commit-fps` kicks are coalesced and rate-limited, not free: they can
add commits in intervals where no tile changed, up to the cap. A kick only repaints the overlay's
monitor. Windows owned by another monitor presumably need that monitor to repaint too (e.g. one
overlay surface per output); that, and the mechanism itself, remain hypotheses until tested.

### EGL downscale on amdgpu

- **Modifiers.** Hyprland offers XR24/AR24 with six AMD tiled modifiers (GFX11 64K_R_X with DCC in
  three variants, 64K_R_X without DCC, 64K_D_T and 64K_D), `LINEAR` and `INVALID`. EGL imports all
  seven explicit ones for sampling, none external-only. gbm picks DCC: `0x0200000010437b04` (3 planes)
  for the 3834×2115 window, `0x020000001046bb04` (2 planes) for the 1313×900 ones. Four tiles
  rendered correctly (checked by screenshot), all at 60 fps.
- **A smaller view of a pooled buffer did not import.** A 1313×900 view of a 3834×2115 slot
  failed with `EGL_BAD_ALLOC` on every capture. That held for the DCC modifiers and for all three
  tiled modifiers without DCC (`--mod`). Only `LINEAR` views imported (4 windows at 60 fps from
  one pool). Presumably Mesa recomputes the tiled layout from the width and height and rejects a
  pitch that doesn't match it. Imports at the buffer's own size always worked. Only that one size pair
  was tried, so other smaller views may or may not import; the pool cannot count on them. So on
  amdgpu the shared pool, as built, can only rely on windows of exactly the slot's size. ext_image_copy_capture
  requires an exact size match, so the options are: slots keyed by exact size, one buffer per
  window, or a `LINEAR` pool. A `LINEAR` pool works, but its cost was not measured. One buffer per
  window for these four windows took 51 MB.
- **Synchronisation: same outcome, but not proven.** A write fence was pending at `ready` in 0 of
  several thousand captures. Straight after our read was flushed, the dmabuf had an unsignalled
  fence in 100 % of them (`poll(POLLOUT)`). That is consistent with amdgpu attaching our read as an
  implicit fence, though the probe cannot tell whose fence it is. Slow-read test: three same-size mpv
  windows, so no views, `--pool 1`. `--read-load 300` makes our read take 18–21 ms here:
  - `--reuse fence`: capture latency 6.1 ms;
  - `--reuse flush`: capture latency 24 ms, and **0 of 324** captures were ready before our read
    finished;
  - GPU-load control (`--busy-load 1000`, same flags, GPU 85 % busy): capture latency 31 ms, our
    read done in 1.7 ms, 0 of 252 early.

  Unlike on Intel, the control delays captures as much as the slow read: GPU load alone holds
  back Hyprland's copy on this GPU. So the test cannot tell a wait on our fence from Hyprland's
  copy queueing behind our work. Nothing was ever early or visibly torn, but implicit sync is not
  demonstrated on AMD. Waiting on our own fence before reusing a buffer (`--reuse fence`) remains
  the rule.
- **No one-refresh downscale delay.** From `ready` to our downscale's fence signalling took
  p50 4.8–5.6 ms with four windows at 60 commits/s. That is short of a refresh, though more than the
  Intel 4-window figure (1.7 ms) on larger buffers. The 18-window scene was not repeated here.
- **Cost.** The subsurface vs EGL comparison was not repeated: on a static desktop both stall when
  capped (above), and subsurface mode has no kick. Uncapped, four windows in EGL mode with one buffer
  each cost Hyprland 8.4 % CPU and 35 % GPU (238 captures/s). The client used 3.8 % CPU and 7 % GPU,
  with 74–78 MB RSS.

## Design constraints for the real overview

- **Protocol:** ext_image_copy_capture + dmabuf with a compositor-advertised modifier as primary, mapped
  via `stableId`. hyprland_toplevel_export + dmabuf as fallback. Never shm.
- **Throttle per tile, and repaint less:** e.g. 5–15 fps for all tiles and full rate for the hovered
  one. Capture one frame per window immediately (`ignore_damage` on the hyprland export) so every tile
  has content on the first frame.
- **Draw the previews yourself, into one surface (tested, see "Client-side downscale (EGL)"):**
  capture into a small shared pool of full-size dmabufs (allocated with the compositor's offer ∩
  EGL's importable modifiers; a `wl_buffer`/`EGLImage` view per capture size on the same memory),
  import, box-filter-downscale into a per-tile texture, and reuse the buffer. That fixes memory
  (42–84 MB instead of 260–390 MB for 18 windows), fixes the aliasing, and enables client-drawn
  animations (zoom-from-window). Size the pool for throughput, at roughly 25–30 captures/s per slot.
  On amdgpu a smaller view of a tiled buffer did not import (one size pair tried). Check that each view imports, and fall
  back to slots keyed by exact size or one buffer per window.
- **Make the right monitors repaint:** captures advanced only while the monitor owning the
  window's workspace repainted, and Hyprland did not appear to schedule that repaint itself.
  Commit a frame with minimal damage whenever captures are submitted (`--kick`, tested on the
  overlay's own monitor; under a commit cap it is rate-limited, not free). For windows on other
  monitors, an overlay surface per output that does the same is the obvious candidate (untested);
  without something like it, previews from another monitor ran at about 1 fps.
- **Cap the overview's own commit rate** (10–20/s while browsing, more only while animating) and
  damage only the tiles that changed. Hyprland's cost follows the overlay's commits: a pooled
  overview that commits on every tile change costs twice as much as subsurfaces. Capped at 10–20/s,
  it costs between 25 % more and somewhat less.
- **Synchronisation:** on i915 + Hyprland 0.57 no explicit sync was needed: no write fence was
  pending at `ready`, and Hyprland's next write into a buffer waited for our read (a deliberately
  slow read, with a GPU-load control). On amdgpu nothing went wrong either, but there the test could
  not tell a wait on our fence from GPU queueing. Still wait on an EGL fence before reusing a buffer unless the
  target is known to honour implicit sync: it is free on the CPU and costs only pool throughput. Do the
  downscale off the presentation path (its own context), flip a tile only when its fence signals,
  and don't rewrite a tile texture before the frame that sampled it has finished.
- **Never unkillable:** keep Esc, the layer surface's `closed`, and a hard timeout. The overlay has
  exclusive keyboard focus.

## Not tested

On the Framework 16: the 18-window scene, the cost of a `LINEAR` pool, and kicking a monitor other
than the overlay's (one overlay surface per output); an inactive group tab; a fullscreen window on
another workspace; mixed scales beyond the Framework 16's two monitors;
why our downscale finishes one refresh late while the overlay presents; the EGL mode on the hyprland
export (only the ext protocol is wired up); end-to-end (source to screen) latency;
behaviour across a Hyprland version bump (both protocols are stable/staging protocols, not a plugin ABI,
so a bump should not break them the way it would break hyprexpo).
