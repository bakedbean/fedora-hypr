# AGENTS.md — working on fedora-hypr

Read this before touching anything. It is the operating manual for agents (and humans)
continuing this project. README.md is the user-facing doc; this file is the one that
explains *how the project is built, why it is shaped this way, and what has already
bitten us*.

## What this is

A Fedora **bootc** (image-mode) desktop that boots into an opinionated **Hyprland**
session (branded HYPEDORA). The whole OS is defined by this repo: `Containerfile` → OCI image →
`ghcr.io/bakedbean/fedora-hypr:44` → installed with `bootc install`, updated with
`bootc upgrade`, rolled back with `bootc rollback`. Target hardware is the author's two
laptops, a Framework 12 (Intel) and a Framework 16 (AMD), both running the same image; proving ground
is an external USB drive and a QEMU VM. Hardware support must not be specific to either one.

Design authority, in order: `docs/superpowers/specs/2026-09-20-fedora-hypr-design.md`
(the spec) → `docs/superpowers/plans/2026-09-20-fedora-hypr.md` (the plan; parts of it
were overridden during implementation — the code and this file win where they differ).

## Layout (what lives where and why)

```
Containerfile              stage rust-build (wsx, waybar-docker, fedora-hypr-overview, fedora-hypr-screensaver) → FROM ghcr.io/ublue-os/base-main:44@sha256:…; COPY build/ /ctx → packages → COPY --from=rust-build → COPY plymouth → initramfs → COPY system/ → services → lint
                           both FROMs are digest-pinned (see "Updates"); tools/bump-base.sh / `make bump-base` re-pins
build/10-packages.sh       dnf install from build/packages/{fedora,copr}.txt; COPRs from build/repos/*.repo
build/12-tether.sh         dnf install of the pinned tether RPM from the tether-fetch stage (own layer)
build/15-initramfs.sh      dracut rebuild so the Plymouth theme is in the initramfs; own layer so it caches across system/ edits
build/20-services.sh       systemctl enable/disable, authselect, cleanup; COPR repo files removed here; gschema compile
system/                    copied verbatim onto / in the image
  usr/bin/fh-*             ~100 helper scripts (menu, theme, capture, toggles, launchers, first-boot, update-check, screensaver)
  usr/bin/{wsx,waybar-docker}  Rust binaries from the rust-build stage (author's Waybar modules)
  usr/bin/fedora-hypr-overview  the window overview, built from overview/ (see "Window overview")
  usr/bin/fedora-hypr-screensaver  the screensaver's wallpaper scene, built from screensaver/ (see "Screensaver")
  etc/environment.d/50-fedora-hypr.conf  FH_PATH only (environment.d cannot expand $HOME/${XDG_RUNTIME_DIR})
  usr/share/uwsm/env       session env sourced by uwsm's sh preloader: ~/.local/bin on PATH, DOCKER_HOST (podman socket)
  usr/share/fedora-hypr/
    default/hypr/          canonical Hyprland config, Lua (defaults.lua → autostart, bindings/, apps/, envs, looknfeel…;
                           toggles.lua + toggles/; bootstrap/paths/helpers/require_*); see "Hyprland config (Lua)"
    default/{waybar,mako,swayosd,alacritty}/  canonical app configs (alacritty/ only has screensaver.toml so far)
    themed/*.tpl           theme templates rendered by fh-theme-set-templates (*.lua.tpl get Lua-escaped values)
    themes/<name>/         19 themes: colors.toml, backgrounds/, btop.theme, [light.mode]
    flatpaks.txt           installed by fh-first-boot-flatpaks
    logo.txt               HYPEDORA half-block wordmark tte animates for the screensaver (see "Screensaver")
    icons/                 PNGs for the stock TUI launcher entries (Icon= needs an absolute path; skel can't know $HOME)
  etc/skel/                per-user seed; .config/hypr/hyprland.lua loads the defaults, then the user's override
                           modules (monitors/input/bindings/envs/looknfeel/autostart.lua), then the toggles;
                           .local/share/applications/{Docker,Disk Usage}.desktop = Omarchy's stock TUI launcher
                           entries (its tuis.sh wrote them at install time); fh-tui-install/-remove add more
  etc/greetd/config.toml   fh-greeter → tuigreet → uwsm start -e -D Hyprland hyprland.desktop (RPM-owned session); see "Login screen"
  usr/lib/systemd/system/  fh-first-boot-user.service, fh-first-boot-flatpaks.service, boot.automount -> /dev/null (see "Things that already bit us")
  usr/lib/systemd/user/    fh-migrate-hypr-lua.service (one-time .conf → Lua move, before the compositor; static .wants symlink)
  usr/libexec/fedora-hypr/hypr-conf2lua   Python: .conf → Lua converter + verified migration (see "Hyprland config (Lua)")
  usr/lib/systemd/system-preset/05-fedora-hypr.preset   disable sshd + getty@tty1 (survives first-boot preset-all)
  usr/lib/systemd/user-preset/05-fedora-hypr.preset     disable grub-boot-success.timer (beats 90-default-user's enable)
  usr/lib/systemd/logind.conf.d/10-fedora-hypr.conf   HandlePowerKey=ignore so Hyprland's XF86PowerOff bind opens fh-menu system; HandleLidSwitch=sleep
  usr/lib/systemd/sleep.conf.d/10-fedora-hypr.conf, system/var-swap-swapfile.swap   suspend-then-hibernate; see "Sleep and hibernation"
  usr/share/plymouth/themes/hypedora/   boot splash (script-module Plymouth theme, HYPEDORA wordmark); selected by etc/plymouth/plymouthd.conf
  usr/lib/bootc/kargs.d/10-fedora-hypr.toml   kernel args "quiet splash" (bootc applies at install, reconciles on upgrade)
  usr/share/glib-2.0/schemas/10-fedora-hypr.gschema.override   system-wide GSettings defaults (Nautilus/GTK show hidden files); compiled in 20-services.sh
overview/                  Rust crate: the live window overview (fedora-hypr-overview); unit tests run in the build
screensaver/               Rust crate: the wallpaper as an animated terminal scene; assets/ come from gen-hypedora-wallpaper.py --layers
mousehop/                  pinned upstream ref + patches + fetch.sh for Mousehop (Mac input sharing); the image and the Mac build from it
mac/{install,uninstall}.sh  the Mac side: builds mousehop/ and trackpad-bridge/, LaunchAgents, pairing (tests/mac_install_test.sh, HOST-side)
trackpad-bridge/           Rust crate, two binaries: fedora-hypr-trackpad (the laptop's receiver) and trackpad-bridge (macOS only)
tools/overview-proto/      the throwaway capture prototype it grew from (not built; docs/overview-capture-prototype.md)
tests/check.sh             in-image self-check (~360 checks); runs theme_test.sh, workspace_bg_test.sh, scripts_test.sh, binds_test.sh, hypr_lua_test.sh
tests/hypr_lua_test.sh     loads the Lua config with Hyprland's verifier (every theme, every toggle), rollback guard, and
                           migrates tests/fixtures/legacy-hypr (an old .conf account) end to end
tests/screensaver_pty_test.py  the screensaver scene in a fake Alacritty: cell sizing, key exit, cleanup (check.sh)
tests/greeter_pty_test.py  fh-greeter in a pty with a stub tuigreet: palette, deferred takeover, wordmark box width, battery, fallback (check.sh)
tests/hypr_binds.lua       evaluates hyprland.lua against a recording `hl` stub; binds_test.sh reads its output
tests/fixtures/update-stubs/  stub sudo/skopeo for fh-update-available's behavioural checks in check.sh
tests/hypr_autostart.lua   same stub idea for hl.exec_cmd: prints each command as load- or hyprland.start-time (check.sh)
tests/hibernation_test.sh  fh-setup-hibernation against stub disk tools, plus the shipped lid/delay/swap-unit config (check.sh)
tests/migrate_test.sh      HOST-side test of tools/migrate-home.sh on a fabricated home (make test-migrate)
tests/bump_tether_test.sh  HOST-side test of tools/bump-tether.sh with stub curl/dnf/engine (tests/fixtures/bump-tether-stubs; make test-tools)
tests/bump_wsx_test.sh     HOST-side test of tools/bump-wsx.sh with a stub curl (tests/fixtures/bump-wsx-stubs; make test-tools)
tools/migrate-home.sh      copies the author's old home onto a target drive (see "Migrating a home")
tools/bump-base.sh         re-pins the Containerfile FROM digests (weekly CI run commits the result; `make bump-base` locally)
tools/bump-tether.sh       re-pins tether to the newest release that installs on the image's Fedora (weekly CI; `make bump-tether`)
tools/bump-wsx.sh          re-pins wsx to workspacex's newest release (weekly CI; `make bump-wsx`)
tools/gen-plymouth-logo.py regenerates the HYPEDORA logo.png from the upstream wordmark (see "Boot splash")
tools/gen-screensaver-logo.py  regenerates logo.txt (half-block ASCII) reusing gen-plymouth-logo.py's glyph code (see "Screensaver")
tools/gen-hypedora-wallpaper.py  regenerates themes/tokyo-night/backgrounds/6-hypedora.png (pixel-art landscape + wordmark);
                           --layers screensaver/assets writes the same scene as layers for the screensaver
vm.sh / make vm            QEMU smoke test (see Debugging)
.github/workflows/build.yml  test-migrate + test-tools (host) → buildx build (BuildKit, registry layer cache) → push :ci-staging → check → retag :44 and :44-YYYYMMDD, on push to main + weekly (weekly also re-pins bases, tether + wsx and commits)
```

Three layers, keep them separate:
- **Image layer** (`Containerfile`, `build/`): what is installed. Change = rebuild + `bootc upgrade`.
- **System layer** (`system/usr/…`): config/scripts owned by the image, read-only at runtime.
- **User layer** (`/etc/skel` → `~/.config`): the user's overrides; survives upgrades; the image never edits it after first login.

Rule of thumb: if a file must be reachable by a *relative path from `~/.config`*
(GTK CSS `@import`, hypridle/hyprlock config discovery), it belongs in skel. Everything
else image-owned goes under `/usr/share/fedora-hypr`. Keep `/etc` small (bootc 3-way merges it).

## Daily workflow

```
make build      # rebuild localhost/fedora-hypr:44 (config-only changes are fast; package layer is cached)
make check      # REQUIRED before commit: runs tests/check.sh inside the image; must be all PASS, lint 0 warnings
make vm         # boot the image in QEMU; FRESH=1 make vm reinstalls the disk (needed after image changes)
make push       # manual push to ghcr (normally CI does this)
make bump-base  # re-pin the FROM digests to today's base-main/fedora (CI does this weekly and commits it)
make bump-tether  # re-pin tether to its newest release that installs on F44 (CI does this weekly too)
make bump-wsx     # re-pin wsx to workspacex's newest release (CI does this weekly too)
```

To try a change on the machine itself without waiting for CI (~5 min cached, ~15 min cold):
`sudo podman build -t localhost/fedora-hypr:44 .` (root storage — bootc only sees root's) then
`sudo bootc switch --transport containers-storage localhost/fedora-hypr:44` and reboot;
`sudo bootc switch ghcr.io/bakedbean/fedora-hypr:44` returns to the published image. If you ever
add a `--mount=type=bind` to the Containerfile, give it `,z`: SELinux on the machine denies a container
reading bind sources under `$HOME` (`user_home_t`) unless relabelled (`build/` is `COPY`ed now, see "Updates").

Quick loop without a rebuild (scripts/config only; cannot delete files):
```
podman run --rm -v ./system:/overlay:ro,z -v ./tests:/tests:ro,z localhost/fedora-hypr:44 \
  bash -c 'cp -r /overlay/. / && bash /tests/check.sh'
```

Every change that adds a script, unit, config path, or package **adds a check** to
`tests/check.sh` (or one of the test scripts). Existence checks are the floor; prefer a
behavioral probe (`Hyprland --verify-config`, running the script with a temp `HOME`).
The plan-originated bugs that reached the VM all passed 79/79 existence checks.

Commits: conventional (`feat:`, `fix:`, `build:`, `ci:`, `docs:`, `test:`). Push to `main`
triggers CI; the machine picks it up with `fh-update` (= `bootc upgrade` + flatpak update).
Fedora release bump = change the `FROM` tag (`TAG` is derived from it everywhere) and run
`make bump-base` so the digest matches. **`git pull` before pushing**: the weekly CI run commits a
`build: re-pin base images, tether and wsx to current versions` to `main` on your behalf.

## Conventions

- Login shell is **zsh** (the author's shell); `FH_PATH` reaches it via `/etc/profile.d` → `/etc/zprofile`.
- Helper scripts are `fh-*` in `system/usr/bin`, `#!/usr/bin/env bash`, executable,
  `shellcheck -S error` clean. Ported ones carry
  `# Adapted from third-party MIT-licensed code; see LICENSE-THIRD-PARTY in the source repo` as line 2
  (that file holds the upstream copyright + MIT notice, the only place the upstream project is named).
  **No `omarchy` strings anywhere in `system/`** (case-insensitive; filenames too); `tests/check.sh` and
  `tests/scripts_test.sh` enforce both.
- `$FH_PATH=/usr/share/fedora-hypr`; every script defaults it: `: "${FH_PATH:=/usr/share/fedora-hypr}"`.
  User state: `~/.config/fedora-hypr/{current/{theme,theme.name,background},themes,themed,hooks}`,
  toggles in `~/.local/state/fedora-hypr/toggles/hypr/`.
- Binary names in this image: `chromium-browser`, `swayosd-server`/`swayosd-client`, `hyprshot`, `satty`,
  `gpu-screen-recorder`, `impala`, `bluetui`, `wiremix`, `alacritty`, `uwsm-app`, `gum`, `walker`/`elephant`,
  polkit = `systemctl --user start hyprpolkitagent.service`. No compatibility symlinks in `/usr/bin`.
- App-launcher entries for terminal apps (Walker's "Docker" = lazydocker) are plain `.desktop` files,
  `Exec=xdg-terminal-exec --app-id=TUI.{tile,float} -e <cmd>` (`TUI.float` is in the floating-window rule).
  Stock ones ship in skel; users add their own with `fh-tui-install`. An existing account that predates
  them gets Docker with `fh-tui-install Docker lazydocker tile /usr/share/fedora-hypr/icons/Docker.png`.
- App launchers are bound on **SUPER SHIFT** (SUPER+letter collides with tiling binds in
  `default/hypr/bindings/tiling-v2.lua`; `tests/binds_test.sh` fails on duplicates and on a new skel
  app bind on plain SUPER + letter).
- Ported Lua files carry `-- Adapted from third-party MIT-licensed code; see LICENSE-THIRD-PARTY in the source repo`
  on line 2 (line 1 says what the file is). Binds go through `fh.bind(keys, description, cmd-or-dispatcher[, opts])`
  (a string is a shell command); keys are `"SUPER + SHIFT + B"`; the comma key is `comma` (lower case).
- Scripts talking to Hyprland use the Lua form first and the legacy one as fallback, e.g.
  `hyprctl dispatch 'hl.dsp.focus({ workspace = "1" })' >/dev/null 2>&1 || hyprctl dispatch workspace 1`,
  and `hyprctl eval 'hl.config(...)'` before `hyprctl keyword`: under a Lua config the legacy forms are
  rejected, the fallback covers a legacy session (rollback). Interpolate only names you control or quote them
  as a Lua string (`lua_quote` in `fh-toggle-touchpad`).
- Toggles: `fh-hyprland-toggle <name>` copies `default/hypr/toggles/<name>.lua` into
  `~/.local/state/fedora-hypr/toggles/hypr/`. A toggle that carries a hardware name (touchpad, internal
  monitor, mirroring) writes it as plain text to `<toggle>.name`, which `default/hypr/toggles.lua` reads:
  device/monitor names never become Lua code.
- Nothing is written under `/var` or `/usr/local` at build time (lint must stay at 0 warnings).
  Runtime state dirs come from `tmpfiles.d`, `StateDirectory=`, or the first-boot scripts.
- Anything the image can't do at build time (users, `/var/home`, Flatpaks) happens in the
  first-boot units. `fh-first-boot-user` is a fast `oneshot` ordered `Before=greetd.service`;
  `fh-first-boot-flatpaks` is `Type=simple` so it **never** gates `graphical.target`.

## Hyprland config (Lua)

Hyprland 0.56 deprecates hyprlang and shows a 15 s ".conf config format … removed in 0.57" notice on
every login whenever the config is legacy (`CCompositor::performUserChecks`, unconditional on
`CONFIG_LEGACY`; no option silences it); 0.57 drops the format. The config is Lua, re-ported from
upstream v4.0.4's layout with fedora-hypr's own content (our binds, rules, opacities, blur, autostart).
The image ships **0.57.x** (lionheartp/Hyprland, see "Package sourcing"), which reads only Lua. It stayed
pinned to 0.56.x — the release that reads both formats — until the author's machine had been through the
migration below (2026-12); the migration machinery stays, because an account that never logged in on a
0.56 Lua build still arrives with only `hyprland.conf`, and 0.57 would otherwise start it with no config.
A `bootc rollback` to a 0.56 image keeps working (0.56 reads the Lua config too).

Loading: `~/.config/hypr/hyprland.lua` (skel) `dofile`s `$FH_PATH/default/hypr/bootstrap.lua`, which puts
`~/.config/?.lua` and `$FH_PATH/?.lua` on `package.path` and drops cached modules so `hyprctl reload`
re-reads them; then `require("default.hypr.defaults")` (helpers → autostart → bindings → envs →
looknfeel → input → windows → apps/* → the theme's `fedora-hypr.current.theme.hyprland`), the user's
modules (`user("hypr.bindings")` …), and `default.hypr.toggles`. Two guards in skel's hyprland.lua:
- each user module loads through `pcall`, so a Lua error in one is reported (Hyprland's notification,
  and `hyprctl configerrors`, which names it even under pcall) and the defaults' binds survive.
  `FH_VERIFY_STRICT=1` turns the pcall off so verification sees every error;
- **rollback guard**: if `$FH_PATH/default/hypr/bootstrap.lua` is missing (a `bootc rollback` to an image
  from before this), hyprland.lua renames itself to `hyprland.lua.rolled-back`, binds SUPER+RETURN /
  SUPER+ESCAPE and says to log out; the next login loads the untouched old `hyprland.conf`. After
  upgrading again, delete the `.rolled-back` file (or rename it back).

Verification: `Hyprland --verify-config -c ~/.config/hypr/hyprland.lua` loads the whole thing headless
(not as root; `XDG_RUNTIME_DIR` must be set), prints `file:line: message` per problem and exits 1. It
runs top-level `hl.exec_cmd()` and `config.reloaded` handlers, so anything that launches a program goes
in `hl.on("hyprland.start", …)` (what `fh.exec_on_start` does). To see a real session, nest one in the
running desktop (a small window appears for a few seconds):
`podman run --rm --userns=keep-id --user 1000 --device /dev/dri -v $XDG_RUNTIME_DIR/$WAYLAND_DISPLAY:/wl/wayland-1
--security-opt label=disable localhost/fedora-hypr:44 bash -c 'export XDG_RUNTIME_DIR=/tmp/rt WAYLAND_DISPLAY=/wl/wayland-1; mkdir -m700 $XDG_RUNTIME_DIR; HOME=… Hyprland'`
then `hyprctl binds`, `hyprctl configerrors`, `hyprctl eval '…'` against it.

Migration of existing accounts (`fh-migrate-hypr-lua`, run by `fh-migrate-hypr-lua.service` ordered
`Before=graphical-session-pre.target` — uwsm's `wayland-wm@` starts after that target — when
`~/.config/hypr/hyprland.conf` exists and `hyprland.lua` doesn't; safe to run by hand):
1. toggles: `<flag>.conf` → its `.lua` twin; touchpad/monitor ones → `.name` data files;
2. the current theme gets `hyprland.lua`/`gum-env.lua` rendered from its `colors.toml`;
3. `hypr-conf2lua migrate` walks `hyprland.conf` in order (variables carry across files, as in hyprlang),
   converts each sourced `~/.config/hypr/*.conf` into a module of the same name; statements written
   straight in hyprland.conf become `hyprland-inline[-N].lua` modules placed where they stood (names
   never collide with a user file), so precedence is unchanged. Values are typed from
   `/usr/share/hypr/stubs/hl.meta.lua`. It verifies in a staging HOME (the theme is a *copy* there);
   each line Hyprland rejects becomes a `-- FIXME(conf2lua): …` comment and it verifies again until the
   config loads. Untranslatable lines (unknown dispatchers, `exec =`, and everything inside a `submap`
   until `submap = reset`, so no submap bind turns global) are FIXME comments from the start. Old-syntax
   rules (`windowrulev2`, and `windowrule` without `match:`) are translated only when every effect and
   prop has a known Lua twin (`V2_EFFECTS`/`V2_MATCH_PROPS`), else the whole line is a FIXME: `convert`
   (fh-theme-set, migrate-home) never verifies, so it must not emit a guess. Old plain `center` centred
   on the whole monitor, Lua's `center` uses the work area; it is translated with a trailing comment.
   The report and the modules are written first, `hyprland.lua` last, and an install error before that
   switch undoes the rest;
4. the `.conf` files stay where they are (Hyprland ignores them once hyprland.lua exists) and are
   copied, with the old toggles, to `~/.config/hypr/legacy-conf-<stamp>/`; the report
   (`~/.local/state/fedora-hypr/hypr-lua-migration.report`) lists what to review and `fh-first-run`
   shows it once as a notification.
If the conversion fails (e.g. the defaults themselves don't verify), staying on `hyprland.conf` is no
option — it sources the image's `.conf` defaults, which are gone — so the wrapper removes what it
created and installs the skel Lua config instead (defaults + empty overrides), leaving every existing
file byte-for-byte unchanged and saying so in the report. `tools/migrate-home.sh` uses the same
converter (`hypr-conf2lua convert`) without verification (it runs on the old host).

## Updates

CI builds and publishes `:44`/`:44-YYYYMMDD` on every push to `main` outside
`paths-ignore: ['**/*.md', 'docs/**']` — that is, any Markdown anywhere, plus everything under
`docs/` whatever its extension — weekly (Sunday 05:30 UTC, after ublue's `base-main` rebuild),
and on manual dispatch (`gh workflow run build`).

The build runs on **BuildKit** (`docker buildx build -f Containerfile`), not podman. The runner
ships Ubuntu 24.04's **podman 4.9.3**, whose `--cache-to` re-commits the whole ~10 GB image after
every step: in the last podman build (run 35721796071) six trivial `COPY`s cost 48–72 s each
(~62 s on average), and its 17m06s build step was ~7m20s of layer commits plus ~3m15s of cache
pushes wrapped around ~6 minutes of actual `dnf` + `dracut`. BuildKit snapshots instead and
exports layers once. Build step, same package-layer rebuild: **17m06s → 5m57s**; fully cached:
**3m23s → 26 s**. Whole run, created→updated: **18m33s → 8m38s** and **4m43s → 3m22s** (runs
35721796071 and 35676828839 under podman, 35730389096 and 35728725250 under BuildKit). The
BuildKit job totals carry a cost the podman ones did not: the self-check now pulls the image
back (below).
The `Containerfile` is plain Dockerfile syntax and is **not**
BuildKit-specific — `make build` still uses podman locally and the two must stay interchangeable,
so nothing buildx-only may go in it.

Three things on that command are load-bearing, all for the same reason: **the published manifest
must stay a plain manifest, not an index.** `fh-update-available` compares `skopeo inspect`'s
`.Digest` against the digest bootc recorded for the booted image, and an index digest never
matches one, so the indicator would claim an update on every poll forever.

- `-f Containerfile` — buildx only looks for `Dockerfile`.
- `--provenance=false --sbom=false` on the build — either attestation makes buildx push an index.
- `--prefer-index=false` on the **retag** — `imagetools create` given a single plain-manifest
  source defaults to wrapping it in an index, which silently undoes the two flags above. Measured
  in run 35741154439: the same image retagged without the flag went from `sha256:35cae665` to
  `sha256:ff3f3666`, `mediaType application/vnd.oci.image.index.v1+json`.

Because that is easy to reintroduce, the Publish step asserts it — but on a tag unique to the
run (`:ci-promote-<run id>-<attempt>`), not on a release tag. It retags the digest there, reads
that back, and only writes `:44-YYYYMMDD` and `:44` once the operation has proved
digest-preserving. Reading a release tag back would be racy: a concurrent run writing the same
destination between our write and our read would fail us on *its* digest, not ours. The release
writes are the identical operation on the identical source and are not read back, so no
concurrent writer can make them fail spuriously. Those `ci-promote-*` tags accumulate; prune the
*tags* if they bother you, never the package versions — each shares a digest with a real tag.

The image is pushed once, to `:ci-staging`, and **everything after the build refers to it by the
digest buildx reported** (`--metadata-file`), never by that tag: the self-check runs
`$IMAGE@$DIGEST` and the retag promotes `$IMAGE@$DIGEST`. So what gets published is by
construction the exact bytes that passed `tests/check.sh`, even if a concurrent run overwrites
`:ci-staging` in between — the tag exists only to name the push and keep the manifest from being
garbage-collected. `:44-YYYYMMDD` is written and verified first and `:44` last, so the tag the
machine follows moves only after the dated tag has proved the retag preserves the digest. An
image that fails the check is never promoted, though it does remain reachable via `:ci-staging`
and the layer cache until something overwrites them.

There is deliberately **no `concurrency:` group**. Serialising builds sounds right, but GitHub
keeps only one *pending* run per group, so a branch dispatch arriving behind a queued push to
`main` would replace it and main's build would simply never happen — and a queued weekly fresh
build could be displaced by an ordinary push, losing that week's package refresh. Digest pinning
is what makes the serialisation unnecessary for *correctness of what is published*.

It does not make it unnecessary for **ordering**, and never was: two builds can write `:44` out
of order, so a slow build of an older commit can land after a fast build of a newer one and roll
`:44` back to older code. Both images passed their own self-check, so "never publish an image
that failed" holds; freshness does not. This is inherited behaviour rather than anything the
BuildKit switch introduced — if it ever bites, the fix is a queue that retains pending work, not
a plain `concurrency:` group.

The self-check runs under **`sudo podman run`**, not `docker run`: see "Things that already bit
us". It pulls the 4.5 GB back from ghcr and is now the largest line item in a cached run (~2 min
of a 3m22s job) — the obvious next thing to attack if this needs to get faster.

Publishing is gated on `github.ref == 'refs/heads/main'`, so **`gh workflow run build --ref
<branch>` builds, self-checks and retags without moving any release tag** — that is how to measure
or debug a change to this workflow before it can reach an installed machine. It is not a security
boundary: a branch runs with the same write token and could edit the workflow. Note the Publish
step is *not* skipped on a branch, it just retags onto `:ci-verify-<ref>`; promotion is the one
place a release tag's digest can change, so it must not be the one path CI never exercises —
skipping it on branches is exactly how the `--prefer-index` default above survived four green
trial runs. A branch run does write `:ci-staging`, a `:ci-promote-*` tag and a cache tag, so
"publishes nothing" is too strong; it moves no tag anyone follows. `workflow_dispatch` also takes a `fresh` input (default
true) choosing between the weekly cold build and a cache-using one.

The layer cache is `ghcr.io/bakedbean/fedora-hypr-cache`, `--cache-from/--cache-to
type=registry,…,mode=max`, **one tag per ref**; a branch reads main's tag and its own, main reads
and writes only its own. A registry cache tag holds the layer chain of the build that last wrote
it, so a shared tag would leave main's next build holding a cache for content it is not building.
The tag is `<sanitised ref>-<12 hex of sha256(full ref)>` (`refs/heads/main` →
`refs-heads-main-f921bd05e68b`) rather than the branch name: a branch name can contain characters
a tag may not (`fix+cache`) or that `--cache-to`'s CSV would read as option separators
(`feature/cache,mode=min`), and simply replacing `/` with `-` collides `feature/cache` with
`feature-cache`. Hashing the whole ref also keeps a *tag* named `main` off the main *branch*'s
cache. BuildKit cannot
read the buildah-format cache that lived in that repo before, so its old key-named tags are dead
weight and can be pruned. `build/` is `COPY`ed to `/ctx` (removed again in the last RUN) rather
than bind-mounted **because podman's registry cache did not key on bind-mount sources**: a
`build/packages/fedora.txt` edit was silently built on the old package layer (3-min build,
self-check failed on the missing binary). A COPY's content is part of the layer key under either
engine, so a `build/` change re-runs `dnf`. For the cache to hit, the bases must not move under
us: `base-main:44` is rebuilt daily, so both `FROM`s are **pinned by digest**. The weekly/dispatch
run (`FRESH=true`) re-pins them to the current digests (`tools/bump-base.sh`) and tether to its newest
usable release (`tools/bump-tether.sh`) and wsx to its newest release (`tools/bump-wsx.sh`; both in
"Package sourcing"), builds without
`--cache-from`, and — only after check + publish succeed — commits the new pins to `main` as
`github-actions[bot]` (a `GITHUB_TOKEN` push does not re-trigger the workflow). So base/package
updates arrive weekly; a push in between builds on last week's base by design.

Nothing on the machine polls or applies updates automatically: `fh-update-available` (Waybar `custom/update`,
signal 7, hourly `interval`) is an indicator only — it prints `staged`/`available` and exits 0 when
`bootc status --format json`'s `.status.staged` is non-null or the booted image's digest differs
from the registry's (via `skopeo inspect`), else prints nothing and exits 1 so Waybar hides the
module; results are cached under `${XDG_RUNTIME_DIR:-/tmp}/fh-update-available` for 10 minutes.
Clicking it runs `fh-update` (= `bootc upgrade` + flatpak update) in a floating terminal, which
clears the cache and signals Waybar to refresh. `bootc status` requires root, so
`system/etc/sudoers.d/zz-fh-update-available` grants `%wheel` passwordless sudo for exactly one
command line — `/usr/sbin/bootc status --format json`, no arguments allowed to vary — and
`fh-update-available` calls `sudo -n` that exact command (`-n` so it never hangs on a password
prompt if the rule is somehow missing). It's scoped this tightly (one absolute binary path, one
fixed argument list, read-only subcommand) so the access granted is exactly "read bootc status
unprivileged", nothing else `bootc`/`sudo` can do. Any failure (rule missing, offline, skopeo
digest mismatch check failing) is treated as "up to date" — the indicator never shows a false
positive — but only for that poll: failures, including a `bootc status` without a booted
ref/digest, are **not cached** (only staged/available/none from a successful comparison are), and
an unreachable registry is retried every 5 s within a hard 90 s budget, each `skopeo` attempt
capped to what is left of it (`FH_UPDATE_NET_WAIT`/`FH_UPDATE_RETRY_DELAY`; invalid values fall
back to the defaults), because Waybar polls right after resume, before Wi-Fi is back (see "Things
that already bit us"). A booted image whose transport isn't `registry` (the local-build detour
below) answers "none" at once. The `zz-` prefix is load-bearing: see
"Things that already bit us".

If CI is ever still too slow for a one-package turnaround, the machine can build it itself: a
cached `make build` here is ~4 s and a full package-layer rebuild ~2m54s. `sudo podman build`
(root storage — bootc only sees root's) plus `sudo bootc switch --transport containers-storage
localhost/fedora-hypr:44` makes `bootc upgrade` track local storage instead of ghcr. That leaves
the registry as install media only, and `fh-update-available` stops predicting updates — its
`skopeo inspect docker://localhost/…` cannot resolve, which it treats as "up to date". It still
reports `staged`, since that comes from `bootc status` before the registry is consulted, so the
indicator appears after a local `bootc upgrade` has staged something but never before. A
deliberate detour, not the default.

## Boot splash

`system/usr/share/plymouth/themes/hypedora/` is the upstream Plymouth theme (`ModuleName=script`: centred
logo, fake-then-real progress bar, LUKS password dialog) with `hypedora.script` verbatim apart from the
attribution line, and the same asset PNGs. `logo.png` (869×188) reads **HYPEDORA** in the identical
pixel style: `tools/gen-plymouth-logo.py` recovers the 81×19 cell grid of the upstream `logo.png` (pitch 79/8 px),
cuts the letters, derives P (R minus its leg), E (C plus a middle bar) and D (O with a straight left stem),
recomposes with the original 2-cell spacing and colour, and self-checks by regenerating the source wordmark against the
source (mean alpha diff 1/255). Run it in a container if Pillow/numpy are missing on the host (usage in
its docstring); `docs/hypedora-logo-preview.png` is the 2× preview on the splash background.
Three pieces make it show up: `system/etc/plymouth/plymouthd.conf` (`Theme=hypedora`, the file
`plymouth-set-default-theme` would write), `plymouth-plugin-script` in `build/packages/fedora.txt`
(base-main ships only the two-step/text plugins), and an **initramfs rebuild** in `build/15-initramfs.sh` —
base-main ships a prebuilt `/usr/lib/modules/$KVER/initramfs.img`, and Plymouth loads the theme from the
initramfs, so it is regenerated with `dracut --no-hostonly --reproducible --add ostree` (dracut's `plymouth`
module copies the default theme + plugin; `/var/roothome` is created for the `/root` symlink and removed
again; ~1 min of build time, in its own layer right after a COPY of just the Plymouth files so other
`system/` edits don't repeat it). It leaves out the NVIDIA drivers (`--omit-drivers`), whose firmware is ~106 MB:
`/boot` must hold the old and the new kernel + initramfs during an update, and when it can't,
`ostree-finalize-staged` fails at shutdown with `No space left on device` and the machine boots the old image.
`tests/check.sh` caps the pair at 200 MB. `system/usr/lib/bootc/kargs.d/10-fedora-hypr.toml` adds `quiet splash`
(plymouthd shows the splash only with `splash`/`rhgb` on the cmdline). bootc honours `kargs.d` at
install **and** on `bootc upgrade`/`switch` — the diff between the booted and the new image's kargs.d is
applied to the bootloader entries (bootc docs, "Kernel arguments": "changes to kargs.d files included in
a container build are honored post-install") — so an existing install picks the args up on its next
update; `rpm-ostree kargs` (present in the image) shows the result and is only a fallback for adding
them by hand. Verified so far only inside the image (`tests/check.sh`: theme selected, inside the
initramfs, kargs parse); not yet seen on a real boot — if the splash does not appear, look at
`journalctl -b -u plymouth-start` and `cat /proc/cmdline` (needs `splash`) first.

## Sleep and hibernation

Closing the lid runs logind's `sleep` action: the first of suspend-then-hibernate and suspend that the machine
supports. Hibernation needs a disk swap (zram doesn't count). The image and `bootc install` create none, so it
normally starts with `fh-setup-hibernation`, but that is not a gate: a swap partition or file the user already
has makes the lid hibernate too, and `--remove` then says so.
- The swap file is `/var/swap/swapfile`, in a btrfs subvolume of its own. Its unit ships in the image with a
  `ConditionPathExists`, so nothing is added to `/etc` and a rollback to an older image just has no swap.
- It must be labelled `swapfile_t` (directory too): Fedora's policy gives `systemd_logind_t` and
  `systemd_sleep_t` access to that type and not to `var_t`, the path's default. `restorecon -R /var` undoes it;
  running the script again repairs it.
- No `resume=` argument: systemd-sleep writes the device and offset to the EFI variable `HibernateLocation`, and
  `systemd-hibernate-resume-generator` in the initramfs reads it, after the LUKS device is unlocked. base-main's
  dracut config already includes it; `tests/hibernation_test.sh` checks that it stays.
- An EC wake-up (the Framework 12 makes many below 10 %) ends the cycle, and logind starts a new one with a new
  two hours while the lid is shut. What ends that is systemd hibernating at once below 5 %.
- Tested end to end in QEMU with SELinux enforcing (2026-12-19): setup, hibernate, suspend-then-hibernate, resume
  into the same session, removal. The same day on the Framework 12 (BIOS 03.04, LUKS + TPM): hibernate and resume,
  and lid closed on battery with a 2 min delay, which woke itself on time, hibernated and resumed. Not yet: the full
  2 h, the low-battery case, the Framework 16. Two traps of the VM: unless `iTCO_wdt` is blacklisted on its command line, the emulated watchdog resets it 0.3 s
  after a good resume (the laptop loads that driver too: suspect it first if resume ends in a reboot), and no RTC
  alarm wakes it from suspend, so send `system_powerdown` on the monitor once the delay has passed.
- To measure drain, read UPower's history (`GetHistory` on `battery_BAT1`) across the gaps between
  `PM: suspend entry` and `PM: suspend exit`.

## Login screen

greetd runs `fh-greeter`, which sets the Linux console's 16 colours to Rosé Pine's dark palette (`ESC ]P`) and
execs tuigreet with the wordmark (`logo.txt`) as its greeting. The colours are in the script: it runs before
login, so it can't follow the user's theme, and the shipped `rose-pine` theme is the light Dawn variant.
- **stty says 80x25 at first.** Fedora's kernel (`FRAMEBUFFER_CONSOLE_DEFERRED_TAKEOVER`) keeps a dummy console
  after a quiet boot until something visible is printed. The script prints an invisible-coloured `.` and waits up
  to 1 s for the real size; without that the wordmark would never show.
- tuigreet wraps the greeting at `width - 2 * (container-padding + 1)`, and trims trailing spaces, so the
  wordmark is aligned left in a box of exactly its width. Below 94x26 it is left out.
- The battery level is a snapshot put in `--time-format` (tuigreet has no battery display): it is read when the
  greeter starts, at boot and after each logout, and doesn't change while the screen is up.
- Nothing in it may keep tuigreet from starting: no `set -e`, decoration only where it fits.
- To see it, use a real console (a terminal emulator has neither the palette nor the deferred takeover):
  `make vm`, or boot the image's kernel with a small initramfs holding tuigreet and a fake `GREETD_SOCK`.

## Screensaver

Ported from the upstream launch-screensaver/screensaver pair: `fh-launch-screensaver`
opens a fullscreen Alacritty (`--class=org.fedorahypr.screensaver`, `--config-file
/usr/share/fedora-hypr/default/alacritty/screensaver.toml`) on every monitor running
`fh-screensaver`, which loops `tte -i ~/.config/fedora-hypr/branding/screensaver.txt --random-effect
...` until a keypress, click, or focus loss (`hyprctl activewindow`'s class no longer matches).
Only the Alacritty branch was ported (ghostty/foot/kitty are not shipped). `tte` is
`terminaltexteffects`, pulled from the `agaspar/omedora-4` COPR (`build/repos/agaspar-omedora-4.repo`
`includepkgs`, `build/packages/copr.txt`). `fh-toggle-screensaver` flips the
`screensaver-off` state toggle `fh-launch-screensaver` checks; `fh-branding-screensaver text|reset`
edits or restores the wordmark (upstream's third mode, `image`, needs a transcode-ascii helper
that was never ported as `fh-transcode-ascii`, so it was dropped). `fh-system-lock` kills any
running screensaver (`pkill -f org.fedorahypr.screensaver`) so it never fights the lock screen, and
hypridle's skel config starts the screensaver at the upstream 150s timeout before locking at 152s
(screensaver activity resets hypridle's own idle timer, hence "half + 2s margin" rather than
150+300). The window rule lives in its own `default/hypr/apps/screensaver.lua` (fullscreen, float,
slide animation), loaded with the rest of `apps/` by `apps.lua`.

One round in `SCENE_ODDS` (6, in `fh-screensaver`) plays the **wallpaper scene** instead of `tte`:
`fedora-hypr-screensaver` (the `screensaver/` crate, 45 s) draws 6-hypedora.png's 640x400 grid with its
reflection shimmering, its stars taking off as meteors and smoke rising from the cabin. It runs in the same Alacritty window, so input,
focus loss, locking and multi-monitor need nothing of their own.
- `scene.rs` composes sky, stars/meteors, scenery, water, chimney smoke and banks; the water is recomputed from the rows
  above it (the generator's `water()`, with time), so meteors are mirrored. `assets/` are the generator's
  layers (the smoke is left out of them and drawn by `smoke()` in both): after changing the drawing in `tools/gen-hypedora-wallpaper.py`, run it again **with `--layers
  screensaver/assets`** too, or wallpaper and screensaver drift apart.
- `term.rs` sends half blocks, changed cells only. That needs cells of 1x2 scene pixels (3x6 screen pixels at
  1920x1200), which no font size gives: `main.rs` sets `font.size=1` and corrects `font.offset` for this one
  window with `alacritty msg config -w`, reading the result from the tty's pixel size, and `--reset`s it
  afterwards for the next `tte`. It must wait for the size to settle first: the window starts out
  non-fullscreen, and a resize mistaken for the font change sends the correction astray.
- Alacritty redraws all 128,000 cells per frame however few changed, so the CPU cost follows the frame rate, not
  the water: ~65 % of a core plus ~23 % for the renderer at 24 fps on the Framework 12 (`tte`'s matrix effect
  took ~80 % in all). Slowing only the water saved nothing.
- Run by hand it reads the keyboard itself, Ctrl-C included (a signal would skip the cleanup and leave the
  window at 1 pt); in the rotation stdin is /dev/null and `fh-screensaver` ends it by closing the window.
  `tests/screensaver_pty_test.py` runs it in a pty whose stub `alacritty` resizes the cells.
- Where it can't run (no Alacritty, cells not sizeable) it exits 2 and `fh-screensaver` plays a `tte` effect.
`--dump FILE.ppm --at S --seed N` writes one frame. To watch it for real in a nested session, give that a
1920x1200 output (`hyprctl output create headless`) and capture just it (`grim -o`): plain `grim` hangs if the
nested window isn't visible.

`system/usr/share/fedora-hypr/logo.txt` is the HYPEDORA wordmark `tte` animates — half-block ASCII
(`█`/`▀`/`▄`/` `, two pixel-grid rows per text line), generated by `tools/gen-screensaver-logo.py`,
which imports `tools/gen-plymouth-logo.py` by file path (its glyph recovery/derivation/composition
code, name has a dash so a plain `import` won't do it) instead of duplicating it, then renders the
composed H Y P E D O R A boolean cell grid as text instead of a PNG. Deterministic (same source PNG
alpha channel in, same text out); run it the same way as `gen-plymouth-logo.py` if Pillow/numpy are
missing on the host. `fh-first-run` seeds `~/.config/fedora-hypr/branding/screensaver.txt` from
`$FH_PATH/logo.txt` if the user doesn't have one yet (mirrors its theme-seeding step); `/etc/skel`
also carries a pre-seeded copy so a freshly created account has it before first login.
`tools/migrate-home.sh` only copies the old home's `~/.config/omarchy/branding/screensaver.txt`
across if it differs from that install's stock `~/.local/share/omarchy/logo.txt` — i.e. they
customised it — otherwise it leaves fedora-hypr's HYPEDORA default in place.

## Window overview

`fh-window-overview` (three-finger swipe up, `SUPER + CTRL + UP`) runs `fedora-hypr-overview`, built from
the `overview/` crate: every window on every workspace with **live** previews, Mission-Control style. Each
monitor gets a full-screen layer surface (OVERLAY, namespace `fedora-hypr-overview`, `no_anim` layer rule in
`default/hypr/apps/overview.lua`) showing that monitor's workspaces as labelled panels (numbered, then
named, then special), each window a tile. Click/Enter/Space focuses the window (Hyprland switches to its
workspace); arrows, `hjkl` and Tab move the selection, across monitors too; middle click, the close button
on the hovered tile, `q` or Delete close a window; Esc or a click outside closes. Running it again closes it
(a unix socket per Hyprland instance in `$XDG_RUNTIME_DIR`, owned by whoever holds the flock on its `.lock` file, so racing starts never give two overlays), so both bindings toggle. The three-finger swipe
down runs `--workspace`: only the focused monitor's active workspace (plus a special workspace open over
it), on that monitor alone (`State::retain_current_workspace`, applied right after the hyprctl query so
everything downstream sees the smaller state); an empty workspace exits 0 without an overlay. Either swipe
closes whichever mode is open. `--close` still exists (only ever closes) but nothing binds it. The Walker
fallback (exit 2) lists every window even for `--workspace`, deliberately: a degraded swipe beats a dead one. If it cannot start at all (exit 2: no Wayland/EGL/layer shell) the wrapper falls back to
`walker -m windows`.

Modules: `hypr.rs` (hyprctl JSON → monitors/workspaces/windows; focus and close via the Lua dispatcher with
the legacy fallback), `scene.rs` + `layout.rs` (pure: sections per monitor, one tile height for all, found by
binary search; `--dump-layout DIR` prints it for hyprctl JSON fixtures), `capture.rs` (ext_image_copy_capture
→ dmabuf → EGL downscale), `render.rs` (one frame per overlay), `app.rs` (Wayland state, input, animation),
`egl.rs`/`gbm.rs` (dlopen'd bindings lifted from the prototype), `text.rs` (fontdue + `fc-match`'s bold sans;
theme colours from `~/.config/fedora-hypr/current/theme/colors.toml`).

Every capture rule comes from the prototype report; don't relax one without re-measuring:
- ext_image_copy_capture of the ext_foreign_toplevel whose identifier is the client's `stableId` (exact), into
  dmabufs whose modifier is in the compositor's offer **and** EGL's sampling list, never INVALID. Never shm.
  They are allocated (gbm) on the render node EGL reports (EGL_EXT_device_query), so a multi-GPU machine
  allocates on the GPU that imports them; `renderD128` only if EGL can't say.
- **One buffer per window at its exact capture size**, not the prototype's shared pool of views: on amdgpu a
  smaller view of a tiled buffer fails to import (`EGL_BAD_ALLOC`). Costs ~10–17 MB of GPU memory per window
  while open (130 MB for 18 windows on the Framework 12); a pool keyed by exact size is the next step if that
  matters.
- A buffer is captured into again only after **our own fence** on its read signals (implicit sync was shown on
  i915, not on amdgpu); a tile flips to its new texture when its downscale's fence signals, and a texture is
  rewritten only after the frame that sampled it finished.
- **Kick**: every capture request commits the overlay of the window's monitor (1 px damage). Hyprland serves a
  pending capture at that monitor's next repaint and schedules none itself; this is why there is an overlay
  on every monitor. A monitor that is DPMS-off never repaints, so its windows get no previews.
- **A window outside every monitor gets no preview**: Hyprland does not render it, and neither capture
  protocol ever completes (tested with both on a `scrolling`-layout workspace, whose off-screen columns sit
  beside the monitor). Such windows (their rect doesn't touch their monitor's) are not captured at all and
  show a placeholder with the app name and title, like any tile before its first capture.
- Unselected tiles capture at 8/s, the selected one as fast as it comes; without animation an overlay commits
  at most every 40 ms and damages only changed tiles (Hyprland's cost follows our commits). Measured on the
  Framework 12, three windows: Hyprland ~5 % of a core while open.

Focus is dispatched twice on a pick: at once (so Hyprland switches workspace behind the closing
animation), and again after the overlay surfaces are destroyed and a roundtrip has confirmed it. While
the overlay holds the keyboard, Hyprland hands focus back on unmap to the window that had it before,
undoing the first dispatch; `--pick ADDR` (testing) reproduces a click without a mouse.

Safety, because the overlay takes the keyboard exclusively: Esc, a click outside, the toggle, layer `closed`,
a 120 s idle timeout (`--idle`), and a watchdog thread that exits if the main loop stalls for 4 s. Test runs
on a live desktop: always `--timeout N`. `-v` logs buffers and per-window capture rates at exit.
Not handled in v1: windows opened while it is open (they appear next time), title changes, the
hyprland_toplevel_export fallback protocol (Hyprland 0.57 has the ext ones), key repeat.

## Mac input sharing

Spec: `docs/superpowers/specs/2026-12-17-mac-input-sharing-design.md`. Mousehop carries pointer, keys and
scrolling; `trackpad-bridge` on the Mac sends contacts of three or more fingers over SSH to
`fedora-hypr-trackpad`, a uinput touchpad, so Hyprland's own gestures apply.

- `mousehop.service` takes keyboard input from the network, so it is **off by default** (user preset) and each
  user opts in. The receiver opens no port: it is the forced command of the Mac's own SSH key.
- Bumping Mousehop: change `mousehop/REF`, re-apply or drop each patch (their headers say when), run the
  checks, and confirm `mousehop/src/macos_power.rs` still names its assertion "Mousehop: controlling a peer",
  which is how the Mac companion knows the laptop is active. Both machines must run the same build.
- Without `0002-verify-peer.patch` the Mac sends keystrokes to whatever answers at the laptop's address.
  Mousehop has one list of trusted peers, so a laptop authorized for this check could also control the Mac.
- Without `0003-end-scroll.patch` Firefox stops scrolling after a tab switch: Mousehop never sends `axis_stop`.
- `mac/install.sh` pins cargo-bundle 0.11.0: 0.12 rejects this Mousehop's bundle settings. Re-check on a bump.
  It never edits a Mousehop config that has anything in it (Mousehop itself creates an empty one).
- The receiver's touchpad says it is on USB: libinput mutes a "built-in" touchpad while the lid is closed.
- The companion's event tap froze all Mac input when its Accessibility permission was removed (2026-12-17): it
  re-enabled a tap macOS had disabled. So the tap exists only while the laptop is controlled, a disabled tap means
  exit, and the permission is re-checked by a new process, because a running one keeps getting its old answer.
  After touching `mac/tap.rs`: `cargo test -- --include-ignored` on a Mac, and test removal with a timed kill.
- Waybar's `custom/mousehop` uses signal 11. `fedora-hypr-trackpad` keeps its PID in
  `$XDG_RUNTIME_DIR/fedora-hypr-trackpad.active` while the laptop is being controlled.
- Hyprland needs a moment to open a new touchpad: contacts sent right after it appears are lost.

## Wallpapers

`awww-daemon` (swww's successor) draws the wallpaper; `fh-workspace-bg` decides which one. Neither Hyprland nor
the old `swaybg` can do it per workspace, so `fh-workspace-bg watch` (autostart.lua) follows Hyprland's event
socket and runs `apply` on every switch: for each monitor, the active workspace's own image if it has one
(`~/.config/fedora-hypr/workspace-backgrounds/ws-<URI-encoded name>`, a copy, independent of the theme), else
`current/background`. `apply` is stateless (compares with `awww query`), serialised by a per-session flock (every `awww` call under it has a timeout), and starts the
daemon when it isn't running, so it is the only thing that does. `--force` re-sends an image whose path is
unchanged: two themes can have the same `current/theme/backgrounds/<file>`. The daemon runs with `--no-cache`, or
it would first show what it remembers for an output. The wallpaper is per monitor, so it fades in place while the
windows slide. `watch` takes socat's own "starting data transfer loop" notice as the cue to apply, reconnects if the
socket drops, and ends when Hyprland stops answering. `tests/workspace_bg_test.sh` covers the logic with stub `hyprctl`/`awww`. When testing the real
thing in a nested session, unset `WAYLAND_DISPLAY` until the nested compositor is up: `fh-theme-set` with the
host's socket starts an `awww-daemon` on the real desktop.

The picker (`fh-workspace-bg menu`) is an elephant menu, because Walker's dmenu mode has no images: the script
makes thumbnails (`~/.cache/fedora-hypr/background-thumbnails`, keyed by inode + mtime + size; warmed at login, dropped a month after last use),
writes the entries to `$XDG_RUNTIME_DIR/fedora-hypr-backgrounds-$WAYLAND_DISPLAY.json` and opens `menus:fhbackgrounds`
(`/etc/xdg/elephant/menus/fhbackgrounds.lua` just hands that file on; elephant runs
`fh-workspace-bg pick` with the entry's Value on stdin). Never put a file name in an elephant action: it replaces
`%VALUE%`/`%CLIPBOARD%`/`%ARGS%` in the finished command, so no quoting holds. Its Walker theme is image-owned (`default/walker/themes/fh-backgrounds`) but symlinked into
`~/.config/walker/themes` (skel, and autostart.lua for older accounts): its CSS imports the user's `fh-default`
relative to the link. Walker and elephant read themes and menus only at start. Keep it at one column: Walker 2.17
decides "grid or list" from one global flag left by the window closed last, so a grid layout in a theme gets the
wrong item layout on first open and then breaks other menus (wsx's). To see it nested, add `dbus-daemon` to a
throwaway image, run under `dbus-run-session`, and set a UTF-8 locale.

## Package sourcing

Hyprland is **not in Fedora repos** (retired since F43 after a hyprutils SONAME break).
Sources, all pinned in `build/repos/*.repo` with `includepkgs`:
- `lionheartp/Hyprland` (capital H) — hyprland, hyprlock, hypridle, hyprpicker, hyprsunset, hyprpolkitagent, hyprshot,
  hyprland-guiutils, xdg-desktop-portal-hyprland, uwsm, awww, **and** the libs they link (hyprutils, hyprlang, hyprgraphics,
  aquamarine, hyprcursor, hyprwire, hyprtoolkit) (F44 + F45 chroots). The whole stack comes from one COPR:
  hyprland/hyprlock/hypridle must agree on the lib versions, so never mix in another Hyprland COPR. Its `includepkgs`
  matters: the COPR also ships kitty, gpu-screen-recorder, wayland-protocols, qt6ct, quickshell… that would shadow
  Fedora's or agaspar's. A new Hyprland release that needs another lib from it either fails the build with a
  dependency error or, if Fedora or another repo happens to provide that lib, silently takes it from there —
  `tests/check.sh` catches the second case: it asserts the version (≥ 0.57), that every installed hypr-stack
  package's vendor is lionheartp, and the same for each `libhypr*`/`libaquamarine*` that `ldd` shows Hyprland,
  hyprlock and hypridle loading. Either way, add the lib to `includepkgs`. The version is unpinned on purpose:
  the weekly fresh build takes whatever lionheartp has built, so a 0.58 with config/API changes arrives that way
  and has to get past `make check` (every theme/toggle verified, the menu fixture) before it is published. Until 2026-12 the source was `dtutila/hyprland`, which stopped at 0.56.2.
- `washkinazy/wayland-wm-extras` — walker, elephant, swayosd, nerd-fonts-{jetbrainsmono,firacode}
- `mineiro/utility-belt` — impala, bluetui
- `agaspar/omedora-4` — satty, starship, lazygit, lazydocker, mise, gpu-screen-recorder
- `whelanh/omarchy` — hyprland-preview-share-picker
- `scottames/ghostty` — ghostty (the COPR Ghostty's own install docs point to; gtk4-layer-shell comes from Fedora)
- `pkgs.tailscale.com` (Tailscale's own stable repo, not a COPR) — tailscale; `tailscaled.service` is enabled, log in with `sudo tailscale up`
The window overview is this repo's own crate (`overview/`), built and unit-tested in the same stage in a
layer of its own (see "Window overview"). Rust binaries not packaged anywhere (`wsx`, `waybar-docker`) are built in the `rust-build` stage of the
Containerfile (`registry.fedoraproject.org/fedora:44` + cargo; rustc 1.98 there, wsx needs ≥1.88). wsx is
pinned to a release of github.com/bakedbean/workspacex: `ARG WSX_VERSION` (the tag minus `v`) and `ARG WSX_REF`
(the commit it pointed at), pinned rather than tracking main so the layer cache keys on it and each image holds
a known wsx. The weekly CI run moves both with `tools/bump-wsx.sh` (`make bump-wsx`) to the newest
non-draft, non-prerelease `v<numeric>` release (of the newest 100) that has its `x86_64-unknown-linux-gnu`
tarball attached, provided the commit its tag resolves to has a successful run of workspacex's `release.yml`
(which tests before it builds) — the tarball alone would not prove that, since a tag can be moved after its
assets were published. Never backwards; a moved tag (the current one included) or any API failure leaves the
pin and CI only warns. The clone also fails if the tag no longer points at `WSX_REF`, but only when that layer
is rebuilt: the weekly build is uncached, a cached push build does not revalidate it. Nothing
probes the build beforehand: a release that doesn't compile with Fedora's rustc fails that week's build
(nothing published, base refresh lost too) — pin it back by hand and re-run. waybar-docker
is `cargo install`ed by version. Cargo registry and target dirs are `--mount=type=cache`d, so a rebuild
after a bump is incremental (~2 min cold). The stage does not ship; only the two binaries are copied.
`ngrok` (no RPM or COPR) comes from the `ngrok-fetch` stage: the `.deb` from ngrok's apt repo, pinned by
`ARG NGROK_VERSION`/`NGROK_SHA256` and hash-checked, with only its static binary copied to `/usr/bin/ngrok`.
`tether` (iPhone bridge, github.com/zackb/tether; no COPR) comes from the `tether-fetch` stage: upstream's
release RPM pinned by `ARG TETHER_VERSION`/`TETHER_SHA256`, copied into `/ctx` and installed by
`build/12-tether.sh` in its own layer (dnf pulls `bluez-obexd` etc.), so a bump doesn't re-run the package
layer. The weekly CI run bumps it with `tools/bump-tether.sh` (`make bump-tether`), which takes the newest
release whose RPM **installs** — downloaded, hash-checked and `dnf install`ed in the tether-fetch stage's
pinned `fedora:44` — not simply the latest: upstream builds on the newest Fedora, and from 0.3.3 links
OpenSSL 4 and FFmpeg 8 (`libssl.so.4`, `libavcodec.so.63`), which F44 lacks, so the pin holds at 0.3.2
until the image moves to F45 (the tether-fetch `FROM` moves with the release bump), when the next weekly
run should pick up the newest release that installs there. Only dnf's "Failed to resolve the
transaction" counts as "does not fit"; any other failure (API, download, digest, dnf repos) aborts with
the pin untouched rather than settling for an older release, and CI turns that into a warning so tether
never blocks the weekly base refresh. Never moves backwards; drafts, prereleases, non-`v<numeric>` tags
and releases without an x86_64 RPM are ignored; it reads the newest 100 releases (one API page).
The probe runs on plain Fedora, not base-main, so a release could still fail the real build; that build
then fails and nothing is published, but that week's base refresh is lost too — pin it by hand
(`ARG TETHER_VERSION`/`TETHER_SHA256`) and re-run. **Trust trade-off:** this promotes upstream releases
without a human looking at them. The digest proves the bytes are what GitHub recorded for the upload,
not who uploaded them, and the RPM's scriptlets run as root in the image build; `tests/check.sh` only
checks binaries, units and system setup, not tether's behaviour. Accepted deliberately (weekly updates of
a single-maintainer app); to go back to reviewed bumps, drop the CI step and run `make bump-tether` by hand. Its setup is image-owned: `tetherd.service` is `--global` enabled (it finds the compositor itself
when started before it) with a `ConditionUser=!@system` drop-in: otherwise the greeter's user manager (`greetd`)
starts a tetherd too, which takes 5134/tcp first and makes the login user's exit with "Address already in use", `tether-btclass@hci0` enabled, a `bluetooth.service.d` drop-in adds `--experimental`
(must be active before pairing or the bond lacks the LE half ANCS needs), the firewalld `public` zone gets the
`tether` service via `firewall-offline-cmd` (writes `/etc/firewalld/zones/public.xml`; a locally edited
copy on a machine wins the `/etc` merge and would need `sudo firewall-cmd --permanent --add-service=tether`),
and a WirePlumber drop-in sets `bluez5.roles` so the phone's audio stays on the phone (upstream's
recommendation; exactly one file may set that key, `tests/check.sh` checks).
If a COPR dies, alternatives with F44 builds: `sachesi/hyprland` (no uwsm). Check with
`curl -s 'https://copr.fedorainfracloud.org/api_3/project?ownername=X&projectname=Y' | jq .chroot_repos`.
A failed CI build is safe: the machine keeps its last good image.

## Debugging a boot (learned the hard way)

- `make vm` → QEMU window. Once Hyprland runs, the guest owns the keyboard and the host's
  Hyprland eats SUPER, so inject keys through the monitor socket:
  `echo 'sendkey meta_l-spc' | socat - UNIX-CONNECT:vm/monitor.sock`
- Serial console (login shell in the guest, from the host):
  `socat -,raw,echo=0 UNIX-CONNECT:vm/serial.sock` — log in `user`/`changeme`. If the shell
  seems to swallow input, run `exec bash --norc` (interactive shells that probe terminal
  capabilities can stall over a dumb serial line). `vm/serial.log` keeps the kernel/systemd boot log.
- Scripted probes from the host: `{ printf 'CMD\n'; sleep 6; } | socat - UNIX-CONNECT:vm/serial.sock`.
- First things to look at in the guest:
  `systemctl list-jobs` (anything "waiting" on `graphical.target`?), `systemctl status greetd fh-first-boot-user`,
  `journalctl --user -b | grep -v xdg-desktop-portal | grep -iE 'uwsm|wayland-wm|Hyprland|Failed'`,
  `hyprctl -i 0 monitors`, `ls ~/.config/fedora-hypr/current/`.

## Things that already bit us (don't repeat)

- Fedora's greetd user is `greetd`, not Arch's `greeter`.
- `chage --lastday 0` (forced password change) breaks tuigreet: PAM returns `NEW_AUTHTOK_REQD`
  and tuigreet can't run the change dialog. We ship `changeme` and prompt in-session (`fh-setup-password`).
- systemd runs `preset-all` on first boot (image ships an empty `/etc/machine-id`), which
  re-enables anything `systemctl disable`d at build time. Use a preset file.
- A `Type=oneshot` unit `WantedBy=multi-user.target` blocks `graphical.target` until it exits;
  uwsm waits 60 s for `graphical.target` before starting the compositor.
- GTK CSS `@import` does not expand `~`; theme CSS for Walker/SwayOSD/Waybar must sit in
  `~/.config` and import the theme with a relative path (`../fedora-hypr/current/theme/x.css`).
- hypridle/hyprlock only look in `~/.config/hypr` (and XDG dirs), not our `default/` tree.
- QEMU adds a default VGA device unless `-vga none`; with two GPUs Hyprland renders on the one
  the window doesn't show. Black screen + captured keyboard = compositor running, look at outputs.
- Walker 2.x needs the `elephant` daemon; both are started from `autostart.lua`.
- Walker hides its "Waiting for elephant..." label only on the window of the theme in use when it
  first connects (on its first non-dmenu open), so a theme layout that leaves `ElephantHint` visible
  shows it beside real results all session whenever another theme (e.g. wsx's `-t wsx` menu) opened
  first. Every theme's `ElephantHint` needs `visible=false`, as upstream's default does; check.sh asserts it for fh-default.
- `xdg-terminal-exec` needs `X-TerminalArg*` keys in the terminal's `.desktop` (shipped in skel).
- `pkill <name>` can match the calling `fh-restart-<name>` script; use `pkill -x`.
- The theme engine builds a sed script from `colors.toml`; values are escaped for `\ | &`
  and theme names are whitelisted (`^[a-z0-9-]+$`) — keep both.
- The Containerfile copies `system/` **after** the package layer on purpose; don't move it.
- Starting `Hyprland` directly (not via `start-hyprland` / `uwsm start … hyprland.desktop`) triggers a startup banner in 0.56+.
- Removing a package an existing account depends on is a *migration*: dropping `fish` left the installed
  user with a login shell that no longer existed, so every terminal AND every `login` bounced. Recovery
  needs to be done from outside; see below. When removing something users may reference from
  `~`/`/etc/passwd`, add a README note and a fallback in the image where cheap.
- **Each bootc deployment has its own `/etc`.** `usermod`/`chsh` in deployment B does nothing for
  deployment A. To fix an unbootable-login state, mount the disk on another machine and edit
  `ostree/deploy/default/deploy/*/etc/passwd` in **every** deployment (a shell present in each, e.g. `/bin/bash`).
- **Editing a bootc disk's `/etc` from a non-SELinux host strips the SELinux label** (`sed -i` writes a new
  file); Fedora's login stack then refuses `/etc/passwd`. After editing, restore it:
  `setfattr -n security.selinux -v 'system_u:object_r:passwd_file_t:s0' .../etc/passwd` (check a sibling
  file with `getfattr -n security.selinux` for the right value). Prefer in-place edits from a running
  deployment whenever one still logs in.
- `chsh` is missing from base-main (lost hardlink of `chfn`); `10-packages.sh` restores it.
- **A staged `bootc upgrade` can be silently dropped at reboot.** `systemd-gpt-auto-generator` emits a
  `boot.automount` ("EFI System Partition Automount", `TimeoutIdleSec=120`) that wraps ostree's `/boot` bind
  mount. Once it idles out and is re-triggered, the mount instance belongs to the automount and is torn down at
  shutdown *before* `ostree-finalize-staged` runs, which then fails with `Remounting /boot read-write: Invalid
  argument` and the machine boots the old image again — `fh-update` looks like it did nothing. Symptom check:
  `journalctl -b -1 -u ostree-finalize-staged`. The image masks the unit (`system/usr/lib/systemd/system/boot.automount
  -> /dev/null`; `/usr/lib` beats `generator.late`); nothing needs the automount (root is `root=UUID=` on the cmdline,
  bootupd mounts the ESP itself). The same automount has a second symptom on a machine still running an image
  without the mask: once `/boot` has idled out to a bare autofs trigger, `bootc upgrade`/`bootc status` fail with
  `Initializing storage: opendir(boot): Operation not permitted` (bootc enters its own mount namespace and can't
  trigger the automount from there; an `ls /boot` from a plain shell can). Fix for that one upgrade:
  `sudo systemctl stop boot.automount && sudo systemctl start boot.mount` (plain mount, no automount), then
  `bootc upgrade` and reboot promptly.
- Building **from a terminal inside the Hyprland session** leaks `NOTIFY_SOCKET` (uwsm's compositor unit
  is `Type=notify`, Hyprland passes it on) into `podman build`; crun bind-mounts the socket's directory
  into the build container, so the package layer ends up with an empty `/run/user/1000/systemd/notify`
  and `bootc container lint` warns `nonempty-run-tmp`. `make build` runs podman under `env -u NOTIFY_SOCKET`;
  do the same for any hand-run `podman build`. CI (no session) is unaffected.
- **environment.d cannot reference the manager's own variables** (`$HOME`, `${XDG_RUNTIME_DIR}`): the
  generator only expands what earlier environment.d files defined, so `DOCKER_HOST=unix://${XDG_RUNTIME_DIR}/…`
  reached the session as that literal string (a check that pre-set `XDG_RUNTIME_DIR` for the generator hid
  it). And Fedora's `/etc/profile` does not add `~/.local/bin` (Arch's does), so under uwsm — which builds
  the session env by sourcing `/etc/profile` + `~/.profile` with `sh`, not zsh — Waybar could not find
  user-installed tools (RadioBar). Session-wide env that needs expansion goes in `/usr/share/uwsm/env`
  (uwsm looks in `XDG_CONFIG_HOME`, `XDG_CONFIG_DIRS`, `XDG_DATA_DIRS` for `uwsm/env`); `PATH` is on
  uwsm's `always_export` list. Verify with `systemctl --user show-environment` on a booted system.
- **`docker buildx imagetools create` rewraps a single manifest into an index by default.**
  `--prefer-index` defaults to true, so retagging one plain-manifest source produces an *index*
  with a different digest — silently undoing `--provenance=false --sbom=false` on the build and
  breaking `fh-update-available`'s digest comparison. Pass `--prefer-index=false`, and note CI
  asserts the promoted tag's digest equals the self-checked one, so a regression fails the job
  rather than shipping. Found in review, not by four green CI runs, because those runs skipped
  the publish step entirely — which is why branch runs now exercise it onto a throwaway tag.
- **sudo applies the *last* matching sudoers rule, so a NOPASSWD drop-in must sort last.** The update
  indicator was shipped as `sudoers.d/fh-update-available`, which sorts before `sudoers.d/wheel`
  (`%wheel ALL=(ALL) ALL`); `wheel` won, `sudo -n` demanded a password, `fh-update-available` failed
  closed, and the Waybar module never appeared on the machine from the day it shipped, every check green,
  because the checks only ran `visudo -c` and grepped the file. Now `zz-fh-update-available`, and
  `tests/check.sh` runs the real command as a wheel user. Don't probe with `sudo -n -l`: sudo's
  `listpw=any` default skips the password whenever *any* entry is NOPASSWD, so it passes either way.
  On upgrade, bootc's `/etc` 3-way merge removes an unmodified old `fh-update-available` and adds the
  new file; a locally edited old copy survives beside it, harmlessly (it still sorts before `wheel`).
  But a local deletion or edit of the *old* name does not carry over to the new one, so anyone who
  deliberately disabled the grant has to disable `zz-fh-update-available` again.
- **The update indicator's checks all ran straight after resume, offline, and cached "none".** A laptop
  that suspends often never sees Waybar's `interval` elapse: the timer doesn't advance while suspended
  and fires the moment the machine wakes, ~1 s before iwd has even started reconnecting. `skopeo
  inspect` failed, `fh-update-available` cached `none` for 10 min, and the next poll was another
  resume — so `44.20261108` went unnoticed for days (2026-11-08 → 11-10) with every piece working when
  run by hand. Diagnose by lining up `journalctl -b _COMM=sudo | grep bootc` with
  `journalctl -b -g 'PM: suspend exit'`. Now failures aren't cached and the registry lookup retries
  for 90 s; `tests/check.sh` covers it with stub `sudo`/`skopeo` (`tests/fixtures/update-stubs`).
  The author's migrated Waybar config also polled every 6 h (Omarchy's stock value); `migrate-home.sh`
  now rewrites exactly that value to the default 3600 (any other is kept). That only affects future
  migrations: the image never edits an existing `~/.config/waybar`, so an installed account fixes it by hand.
- **dockerd cannot unpack this image: overlay2 caps a container at 127 layers.** `base-main` alone
  brings it to ~270, and `docker run` fails with `failed to register layer: max depth exceeded`.
  BuildKit builds and pushes it regardless and ostree does not stack layers at all, so this is a
  dockerd limit only — nothing to fix in the image. CI's self-check runs under `sudo podman run`
  for exactly this reason; don't "simplify" it to `docker run` because the build step uses docker.
- **`rpm-ostree install` is a dead end here: layering does not survive `bootc upgrade`.** A layered
  package makes the booted deployment locally modified and `bootc upgrade` then exits immediately
  without fetching; the way out is `rpm-ostree reset`, which throws the package away with the
  modification. So a package installed that way vanishes at the next update, silently — `strace`
  (layered 2026-09-21 with `--apply-live`, reset the same evening to unblock an upgrade) took
  magenta.nvim's Linux sandbox down with it. Anything that must stay goes in
  `build/packages/fedora.txt` and ships in the image; layering is only ever a throwaway experiment.
- **Fedora's `grub-boot-success.timer` fails on every login of a bootc system.** Symptom: a desktop
  warning about a failed grub boot service ~2 min after login; `systemctl --user status
  grub-boot-success.service` shows `grub2-set-bootflag: Creating tmpfile failed: Read-only file system`.
  Cause: `grub2-tools` ships the user timer, base-main enables it for every user
  (`/etc/systemd/user/timers.target.wants/` symlink, `enable` in `90-default-user.preset`), and
  `grub2-set-bootflag boot_success` writes the GRUB env under `/boot`, which ostree mounts read-only.
  The flag only feeds stock Fedora's GRUB menu auto-hide; bootc/ostree never read it, so nothing is lost.
  Fix: `build/20-services.sh` runs `systemctl --global disable grub-boot-success.timer` and
  `user-preset/05-fedora-hypr.preset` says `disable`, so a later `systemctl --global preset` can't
  bring it back (presets: first match by file name wins). An existing install loses it when it boots
  the deployment from its next `bootc upgrade`, *if* the symlink is still the unmodified one the old
  image shipped: it is absent from the new image, so the `/etc` 3-way merge deletes it. A locally
  modified/recreated link survives the merge, and a user's own enablement under
  `~/.config/systemd/user` is never touched; verified only in the container checks, not yet on a
  real upgrade. On an older image, clear it by hand with
  `sudo systemctl --global disable grub-boot-success.timer && systemctl --user stop grub-boot-success.timer`
  (then `systemctl --user reset-failed`). `systemctl --user disable` is not enough: it only removes links
  under `~/.config/systemd/user` and leaves the global one in `/etc/systemd/user` alone. Doing it by hand
  makes the merge see a local deletion, which also matches the new image, so nothing comes back.

- **The PAM-started keyring daemon quits after 120 s unless the session runs `--start`.**
  `pam_gnome_keyring` (greetd) starts `gnome-keyring-daemon --login` and unlocks the login keyring, but it
  exits if nothing calls `gnome-keyring-daemon --start` within `LOGIN_TIMEOUT` (120 s, `daemon/gkd-main.c`).
  GNOME does that from `/etc/xdg/autostart/gnome-keyring-secrets.desktop`, which is
  `OnlyShowIn=GNOME;Unity;MATE;`, so uwsm skips it. The first secret request after that D-Bus-activates a
  fresh, locked daemon and the user is asked for the keyring password; it looked like an update regression
  only because the first request after that reboot came 5 min after login (earlier boots happened to ask
  within 2 min). `autostart.lua` runs
  `--start --components=secrets`. Symptom check: `journalctl -b | grep discover_other_daemon` (`0` = the
  D-Bus-activated daemon found no daemon on the default control socket; correlate with `gkr-pam` log
  times and the daemon's PID to tell the timeout from a crash). `tests/hypr_autostart.lua` asserts the
  call runs once at Hyprland start and never at config load. It cannot help when there is no login
  password to unlock with (fingerprint login), or when the daemon crashes later.
- **`Hyprland --verify-config` executes config code.** Top-level `hl.exec_cmd()` and `config.reloaded`
  handlers run during verification (`hyprland.start` handlers don't). Launch things from
  `hl.on("hyprland.start", …)`, and never let a converted `exec =` become top-level code.
- **Under a Lua config, `hyprctl dispatch <legacy name>` and `hyprctl keyword` are rejected** ("dispatch in
  lua is a shorthand for hl.dispatch(...)", "keyword can't work with non-legacy parsers. Use eval.").
  Every fh-* call uses the Lua form with the legacy one as fallback (see Conventions).
- **`hyprctl binds` does not say what a Lua bind runs.** 0.56 reported dispatcher `__lua`; 0.57 reports
  `HL.Dispatcher(<name>)` (or `function: 0x…` for a Lua callback) with an opaque numeric arg — the switch
  silently broke running a bind from the SUPER+K menu until it was taught the new forms.
  `fh-menu-keybindings` recovers what each does by running hyprland.lua under the standalone `lua`
  interpreter against a recording stub (the `lua` package ships for this); `tests/check.sh` drives it
  against a captured 0.57.2 `hyprctl binds` (`tests/fixtures/menu-keybindings-stubs`). When Hyprland
  changes that output again, re-capture it from a nested session (`hyprctl -i 0 binds`). Binds whose action is
  a Lua function (universal copy/paste/cut, zoom) are listed but cannot be run from the menu: the recorder
  can't serialise a closure, so their record has no dispatcher (selecting one does nothing). True on 0.56 too.
- **0.57 segfaults on `Hyprland --verify-config` as root** (with `--i-am-really-stupid`): the instance path
  is empty when verifying, so root manages to bind the event socket at `/.socket2.sock` and then registers
  it with an event loop verify mode never created. An ordinary user cannot bind under `/` and is fine.
  Every verification in the tests runs as an unprivileged user (`nobody` in check.sh); if a later check
  as root "passes", it is probably because an earlier one left `/.socket2.sock` behind.
- **hyprlang `##` is a literal `#`**: the old gum template wrote `#{{ color }}` and hyprlang folded the
  doubled `#`. Lua strings don't; templates use `{{ color }}`. The converter applies the same rule.
- **Lua keysym names are case-sensitive where hyprlang wasn't**: `COMMA` doesn't match, `comma` does.
- **The rollback guard fires whenever the defaults are unreadable**, not only after a rollback: a test
  that copied the defaults into a `mktemp -d` (mode 700) made the staged hyprland.lua rename itself
  mid-verification, which then "passed". `hypr-conf2lua` refuses to migrate without readable defaults
  and checks the staged hyprland.lua is still there after verifying.

## Migrating a home

`tools/migrate-home.sh` copies the author's dotfiles from the old Omarchy machine onto a fedora-hypr drive
(`sudo tools/migrate-home.sh /dev/sdX3`, or `--dest DIR` for an already-mounted disk; `--dry-run` first).
It copies shell (`.zshrc` split so the secrets block lands in `~/.zshrc.local`, mode 600), `.ssh`, oh-my-zsh,
tmux/btop/lazygit/git/fastfetch/starship, `dotfiles` + the `.config/nvim` symlink (AstroNvim), RadioBar, fonts,
`.local/share/applications`, Waybar and the `~/.config/hypr/*.conf` overrides (converted to `*.lua` with
`hypr-conf2lua convert`, unverified — see "Hyprland config (Lua)") — rewriting `omarchy-`→`fh-`,
`$OMARCHY_PATH`→`/usr/share/fedora-hypr`, `~/.cargo/bin/waybar-docker`→`waybar-docker`, native apps→`flatpak run`,
dropping the voxtype module, and rewriting `custom/update`'s `exec`/`on-click`/`tooltip-format` to
`fh-update-available`/`fh-update` instead of dropping it; of `.local/share/applications` only `claude-code-url-handler.desktop`
(verbatim) and `userapp-Firefox-*.desktop` (Exec → `firefox`) are copied. User themes from `~/.config/omarchy/themes`
(old per-app format) go to `~/.config/fedora-hypr/themes/<name>/` with paths rewritten and `colors.toml` generated by
Omarchy's converter when present; backgrounds added only to the current theme go to `~/.config/fedora-hypr/backgrounds/<theme>/`;
`~/Wallpapers` is copied as-is. Rewritten Waybar JSON is validated with jq; `tests/migrate_test.sh` (`make test-migrate`, host-side,
no root) covers the rewrites on a fabricated home. **SELinux caveat**: a non-SELinux host writes unlabelled
files, so as root the script sets `security.selinux` (`user_home_t`, `ssh_home_t` for `.ssh`) on everything
it copied and chowns to 1000:1000; still run `sudo restorecon -Rv ~` after the first login. On a raw bootc
disk the home is under `ostree/deploy/default/var/home/<user>`; the script finds either layout.
This tool, its test, `tools/gen-*-logo.py` (source-image paths) and the historical docs under `docs/superpowers/`
are the only places the upstream project's name is allowed outside `LICENSE-THIRD-PARTY`; `system/` must not say it.

## Reference material on the host (read-only)

- Upstream source: the Hyprland Lua config was re-ported from the v4.0.4 tag
  (`git clone --depth 1 --branch v4.0.4 https://github.com/basecamp/omarchy` into a scratch dir;
  `default/hypr/`, `config/hypr/`, `bin/`); pre-Lua files came from 3.8.x. A host install may also exist at
  `~/.local/share/omarchy` (`bin/`, `default/`, `themes/`, `config/`).
  When porting a script: copy, apply the path sed used in the plan (Task 7), rename `omarchy-`→`fh-`,
  drop Arch/pacman/limine/snapper call sites, add the attribution line, and leave no other upstream
  strings behind (the tests fail on them).
- The author's current upstream config: `~/.config/hypr`, `~/.config/waybar`, `~/.config/walker`.
- Upstream is MIT; its notice is `LICENSE-THIRD-PARTY` (keep it — MIT requires the notice to travel with adapted code).

## Current state and open items

**Hyprland 0.57 (done, 2026-12-13):** the image moved from 0.56.2 (dtutila) to 0.57.2 (lionheartp, PR #17)
once the author's machine had migrated to the Lua config. Verified after a real `fh-update` + login on that
machine: `hyprctl version` 0.57.2, `hyprctl configerrors` empty, all 185 binds loaded, the whole hypr stack
from lionheartp, hypridle/Waybar/Walker/elephant/mako/SwayOSD and the Hyprland portal running, SUPER+K
listing and running binds, and the lock screen (new hyprlock 0.9.8) locking and unlocking.

Done and verified in the VM: first boot (user, theme render, Flatpaks in background), tuigreet login,
Hyprland session with Waybar/wallpaper/mako/Walker/SwayOSD/polkit, in-session password change,
theme switching, sshd off. CI publishes to ghcr.

Verified on the Framework 16 (2026-12-11): fingerprint. Goodix MOC sensor `27c6:609c` (firmware
`01000334`) works with the image's stock fprintd/libfprint, PAM `with-fingerprint` and hyprlock's
`fingerprint:enabled`; nothing beyond enrolling with `fh-setup-fingerprint` was needed. A sensor that
"does nothing" is almost always one with no finger enrolled (`fprintd-list $USER`).

Not yet verified on hardware: Wi-Fi via impala, brightness/volume keys, suspend/resume,
fingerprint on the Framework 12, touchpad gestures, Flatpak
app class names in `default/hypr/apps/*.lua` (1Password/LocalSend may differ under Flatpak),
`bootc upgrade` → `bootc rollback` round trip, the Plymouth splash on a real boot (see "Boot splash"). Record hardware findings under "Framework 12 notes" / "Framework 16 notes" in README.

Known deferred minors: `fh-brightness-display-apple` needs unpackaged `asdcontrol`; keybindings viewer
(`SUPER K`) sizing; Waybar weather polls wttr.in every 60 s; no headless parse check for
hypridle/hyprlock beyond config discovery; `bootc-fetch-apply-updates.timer` deliberately not enabled
(it reboots on its own — `fh-update` is manual).

Ideas parked, not started: Niri as a second session (one package + config dir + session file; theme
engine and menu are compositor-agnostic); LUKS + TPM2 for a primary-OS install (`bootc install to-filesystem`
after manual `cryptsetup`).

Tried and dropped (2026-12): **hyprshell** (github.com/h3rmt/hyprshell) as a Mission-Control-style window
overview; trial in PR #20 (closed unmerged, branch `bakedbean/hyprshell-overview-trial` kept for reference).
4.10.x needs Hyprland ≥ 0.57 (its workspace struct requires the address/type fields 0.57 added to
`hyprctl workspaces -j`; on 0.56 every open failed with "loading hyprland data failed"); 4.9.x and older use
`hyprctl keyword` plus a Hyprland plugin, so they can't work with a Lua config; 4.11 (alpha) moves to a new
TOML config. On 0.57 it ran (`cargo install` in the rust-build stage, ~3.5 min cold; opened and closed from a
script with `hyprshell socat '"OpenOverview"'`) but only behind a pile of workarounds: the overview always
brings its launcher bar (search + Terminal/Google/Wikipedia) with no option to drop it, and that layer is the
only thing handling Esc, so it had to be hidden at opacity 0.01 (at 0 GTK never maps the surface and Esc dies)
with every plugin disabled, and that CSS only pairs with the image config; it insists on owning a keybind
(registered at runtime); nothing supervises the daemon, so it needed session-aware detection (the socket is
per `HYPRLAND_INSTANCE_SIGNATURE`) and restart-on-use; after an in-place config/CSS reload the launcher stops
mapping and Esc is lost until the daemon restarts. The result — workspaces as small fixed tiles, each window
an icon + title, no live previews, no animation — was judged not worth it over Walker's list. Live previews
then turned out to be possible from a plain client, no compositor plugin (`tools/overview-proto/`,
docs/overview-capture-prototype.md), and that is what replaced Walker's list: see "Window overview".
