# Live window capture on Hyprland 0.57: prototype findings

Gate question: can our own client, outside the compositor (no plugin), show **live** previews of
**every** window, including those on other workspaces, cheaply enough to build a Mission-Control-style
overview on? This decides whether a from-scratch overview, a single Rust binary like wsx and waybar-docker,
is worth building. hyprshell was dropped for lacking live previews (AGENTS.md, "Tried and dropped").

**Verdict: GO.** Both capture protocols work, deliver live content from windows that are not on
screen (other workspaces, special/scratchpad workspaces, XWayland), and do it at 60 fps with ~1 frame of
latency. Capture is cheap per frame with dmabuf buffers. The overview will have to cap its own
frame rate, because the compositor sends a full new frame on every repaint whether or not the window
changed. It will also have to watch GPU memory (see "Design constraints").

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
surface is closed, and on `--timeout` (default 30 s, clamped to 1–120 s). Esc was exercised for real:
one run ended when it was pressed mid-test. On exit it prints per-window frame rate,
request→ready latency, frame age, and damage fraction, plus its own CPU/GPU and Hyprland's over the run
after a 2 s warm-up. Hyprland's GPU figure is i915 render-engine busy time from
`/proc/<pid>/fdinfo`, since `intel_gpu_top` isn't installed. It also prints the binary's RSS.

Stack: `wayland-client` 0.31, `wayland-protocols` (staging) for the ext protocols,
`wayland-protocols-wlr` for layer-shell, and `wayland-scanner` for `hyprland-toplevel-export-v1.xml`
(vendored from hyprland-protocols). libgbm is `dlopen`ed (the host has `libgbm.so.1` but no gbm-devel)
to allocate dmabufs. About 1,100 lines.

## Which protocols worked

All of them, with both buffer types:

| protocol | addressing | shm | dmabuf |
|---|---|---|---|
| `hyprland_toplevel_export_manager_v1` v2 | `capture_toplevel(handle)`, where handle = **low 32 bits** of the `hyprctl clients` address | ✅ | ✅ (no modifiers advertised; we allocate) |
| `ext_image_copy_capture_manager_v1` + `ext_foreign_toplevel_image_capture_source_manager_v1` + `ext_foreign_toplevel_list_v1` | ext toplevel handle; its `identifier` **equals `stableId` in `hyprctl clients -j`** (e.g. `18000009`), an exact mapping | ✅ | ✅ (advertises AR24/XR24 with 6 modifiers each, incl. Intel CCS) |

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
120 captures/s, 6 s measured. Idle baseline: Hyprland 2.2–2.5 % CPU, 0.6–1.1 % GPU. The overlay alone,
with no capture, costs nothing measurable (2.2 % / 0.5 %).

| run | Hyprland CPU | Hyprland GPU | latency p50 / p95 | frame age p50 |
|---|---|---|---|---|
| hyprland export, shm | 24.7 % | 44.2 % | 16.7 / 17.4 ms | 4–12 ms |
| hyprland export, dmabuf (gbm implicit = Y-tiled) | 9.7 % | 21.3 % | 16.7 / 19.5 ms | 3–5 ms |
| hyprland export, dmabuf, `--mod` CCS `0x0100000000000008` | 9.4 % | 15.6 % | 16.7 / 18.5 ms | 2.5 ms |
| ext, shm | 23.3 % | 45.4 % | 16.7 / 17.6 ms | 5–13 ms |
| **ext, dmabuf (CCS, compositor-advertised)** | **9.0 %** | **11.6 %** | 16.7 / 18.9 ms | **2 ms** |

The client itself: 0.7–1.0 % CPU and 0 % GPU (it renders nothing). RSS is **3 MB** with shm and
**40 MB** with dmabuf. The difference is libgbm plus Mesa's iris driver mapped in; the dmabufs
themselves are GPU memory, see below.

- **shm is out.** Every frame is a GPU→CPU readback in the compositor: 3–4× the GPU cost, 2.5× the CPU,
  and it collapses at scale (below).
- **dmabuf with the right modifier halves GPU cost again.** The hyprland export doesn't say which
  modifiers it accepts. It took CCS when we forced it, but a real client would be guessing.
- **Latency is one refresh (16.7 ms).** "Frame age" is the compositor's capture timestamp (CLOCK_MONOTONIC)
  to the client receiving `ready`: 2 ms with dmabuf.
- **Pacing matters.** Requesting the next capture from `wl_surface.frame` (after the previous preview was
  presented) halves the rate to 30 fps, because capture and present each take a vblank. Requesting it
  the moment a frame is ready, with 2–3 buffers per window, gives 60 fps.
- **Capture only advances when the output repaints.** With `--no-display` (capture, never present),
  the rate fell to ~21 fps with 36–90 ms latency: nothing was redrawing the monitor. An overview keeps
  the output repainting with its own commits, so this is a non-issue there. But a "warm the cache in the
  background before the overview opens" design would be slow.

## Scale: 18 windows

15 animated mpv windows (each alone on hidden workspaces 9, 11–23) + glxgears + Slack/Firefox/Alacritty
(static, hidden), all captured unthrottled, 8 s measured. Idle baseline during this run was 6.2 % CPU.

| run | captures/s total | per window | latency p50 | Hyprland CPU | Hyprland GPU |
|---|---|---|---|---|---|
| ext, dmabuf | 686 | ~38 fps | 30 ms | 34.8 % | 28.7 % |
| hyprland export, dmabuf (CCS) | 667 | ~37 fps | 30 ms | 40.5 % | 34.1 % |
| ext, shm | 219 | ~12 fps | 80 ms | 44.3 % | 31.0 % |

Unthrottled, the compositor tops out around 690 captures/s here, i.e. every window at ~38 fps, and the
overview stayed smooth. The marginal cost is **~0.4 ms of Hyprland CPU and ~0.4 ms of GPU time per
capture** (ext + dmabuf). Hyprland is single-threaded, so this is main-loop time.

Extrapolation for a 15-window overview:

| per-window cap | captures/s | Hyprland CPU above idle | GPU |
|---|---|---|---|
| 60 fps (unreachable, saturates ~38) | 900 | — | — |
| 30 fps | 450 | ~19 % of a core | ~19 % |
| 15 fps | 225 | ~9 % | ~9 % |
| 10 fps, focused/hovered tile at 60 | ~200 | ~8 % | ~8 % |

All of that is only while the overview is open, which for this UI is a few seconds at a time.

## Surprises

1. **Damage is not honoured.** Both protocols report ~99 % of the buffer damaged on *every* frame,
   even for an idle Slack on a hidden workspace or an idle terminal. Waiting for damage (`ignore_damage=0`,
   or the ext protocol's damage-driven frames) does not save anything: a static window is re-copied
   every repaint. **Cost scales with windows × fps, not with activity**, so the client must throttle.
2. **The ext identifier is `stableId`.** It is not the address, but `hyprctl clients -j` exposes it, so
   the mapping is exact. Matching by title would break on duplicates and on title changes.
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
- **Throttle per tile:** e.g. 10–15 fps for all tiles and full rate for the hovered one, staggered so
  captures don't bunch on one vblank. Capture one `ignore_damage` frame per window immediately so every
  tile has content on the first frame.
- **Memory:** for many windows, don't present capture buffers directly. Capture into a small shared pool
  of full-size dmabufs, import each one as an EGL image and draw it downscaled into the client's own
  per-tile texture (or one window-sized surface), then reuse the buffer. That cuts buffer memory from
  ~2–3 × 8.8 MB per window to a fixed handful, adds proper filtering, and enables animations
  (zoom-from-window) drawn by the client. It is the "dmabuf imported as GPU texture" path. This prototype
  stopped at compositor-side import (zero-copy subsurfaces), which already proved the capture side. The
  client-side EGL import is plumbing (EGL + `EGL_EXT_image_dma_buf_import` + GLES, or wgpu) with no
  protocol risk.
- **Never unkillable:** keep Esc, the layer surface's `closed`, and a hard timeout. The overlay has
  exclusive keyboard focus.

## Not tested

The Framework 16 (AMD: other modifiers, gbm path is generic); an inactive group tab; a fullscreen window
on another workspace; multiple monitors or mixed scales; the client-side EGL import described above;
behaviour across a Hyprland version bump (both protocols are stable/staging protocols, not a plugin ABI,
so a bump should not break them the way it would break hyprexpo).
