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
the whole window as changed on every repaint. It will also have to watch GPU memory (see "Design
constraints").

Measured on 2026-12-14 on the Framework 12 (Intel Raptor Lake-P UHD, i915), eDP-1 1920×1200 at
scale 1.5, 60 Hz, inside the author's live session, Hyprland 0.57.2 (lionheartp). Not yet run on the
Framework 16 (AMD).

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
to allocate dmabufs. About 1,500 lines.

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
4. **GPU memory, not time, is the real scaling problem.** One full-resolution capture buffer is
   1914×1155×4 = 8.8 MB, and zero-copy display needs 2–3 per window (one presented, one being filled):
   15 windows ≈ **265–400 MB** of buffer memory, on an iGPU that shares system RAM. Neither protocol
   can ask the compositor for a smaller image.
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
fixing memory (next section). Only one monitor at one scale was tested. Mixed-scale multi-monitor is
untested but needs nothing special: each capture reports its own buffer size.

## Design constraints for the real overview

- **Protocol:** ext_image_copy_capture + dmabuf with a compositor-advertised modifier as primary, mapped
  via `stableId`. hyprland_toplevel_export + dmabuf as fallback. Never shm.
- **Throttle per tile, and repaint less:** e.g. 5–15 fps for all tiles and full rate for the hovered
  one. Commit tile updates together, once per frame, since recompositing is a large part of the cost.
  Capture one frame per window immediately (`ignore_damage` on the hyprland export) so every tile has
  content on the first frame.
- **Memory:** for many windows, don't present capture buffers directly. Capture into a small shared pool
  of full-size dmabufs, import each one as an EGL image and draw it downscaled into the client's own
  per-tile texture (or one window-sized surface), then reuse the buffer. That cuts buffer memory from
  ~2–3 × 8.8 MB per window to a fixed handful, adds proper filtering, and enables animations
  (zoom-from-window) drawn by the client. It is the "dmabuf imported as GPU texture" path. This prototype
  stopped at compositor-side import (zero-copy subsurfaces), which already proved the capture side. The
  client-side import (EGL + `EGL_EXT_image_dma_buf_import` + GLES, or wgpu) uses no new Wayland protocol,
  but it is **untested**. Open questions: whether Mesa can import every modifier the compositor offers
  for client sampling (if not, allocate a modifier both sides support), and synchronisation, i.e. not
  sampling a buffer before the compositor has finished writing it after `ready`, or rewriting it while
  the GPU still reads it.
- **Never unkillable:** keep Esc, the layer surface's `closed`, and a hard timeout. The overlay has
  exclusive keyboard focus.

## Not tested

The Framework 16 (AMD: other modifiers, gbm path is generic); an inactive group tab; a fullscreen window
on another workspace; multiple monitors or mixed scales; the client-side EGL import described above;
end-to-end (source to screen) latency;
behaviour across a Hyprland version bump (both protocols are stable/staging protocols, not a plugin ABI,
so a bump should not break them the way it would break hyprexpo).
