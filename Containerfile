# Both FROMs are pinned by digest (tools/bump-base.sh, run weekly by CI, or `make bump-base`):
# CI's registry layer cache keys on the parent image, and base-main:44 rebuilds daily, so
# an unpinned base would miss the cache on nearly every push. The tag stays for `TAG`.

# --- Stage 1: Rust binaries not packaged in Fedora (wsx, waybar-docker, hyprshell).
# Only the final stage ships; this one is dropped. Bump WSX_REF to update wsx,
# HYPRSHELL_VERSION to update hyprshell.
FROM registry.fedoraproject.org/fedora:44@sha256:d381f14286f97db2acefefdd60722eb7b9080f07aaf6a16ea4d495e4bb31a5d7 AS rust-build
ARG WSX_REF=2044830ee4fea6cc1e0d7df75d7a6f24dfef89c2
RUN dnf install -y cargo rust gcc git && dnf clean all && rustc --version
# wsx needs rust >= 1.85 (edition 2024); rusqlite "bundled" compiles SQLite with gcc.
RUN git clone https://github.com/bakedbean/workspacex /src/wsx \
    && git -C /src/wsx checkout "$WSX_REF"
WORKDIR /src/wsx
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/wsx/target \
    cargo build --release --locked \
    && install -Dm755 target/release/wsx /out/bin/wsx \
    && cargo install waybar-docker --version 0.1.2 --locked --root /out
# hyprshell: the window overview behind fh-window-overview (GTK4 + layer-shell; the runtime
# libs come with walker/ghostty in the package layer). 4.10.x needs Hyprland >= 0.57 and rust >= 1.92.
# Its own RUN so a hyprshell bump doesn't rebuild wsx and vice versa.
ARG HYPRSHELL_VERSION=4.10.11
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/hyprshell-target \
    dnf install -y gtk4-devel gtk4-layer-shell-devel libadwaita-devel && dnf clean all \
    && CARGO_TARGET_DIR=/src/hyprshell-target \
       cargo install hyprshell --version "$HYPRSHELL_VERSION" --locked --root /out

# --- Stage 2: ngrok, not packaged for Fedora. Pinned .deb from ngrok's apt repo (the
# tarball URL is unversioned); a static Go binary, so only /usr/local/bin/ngrok is kept.
# Bump: pick Version/SHA256 from https://ngrok-agent.s3.amazonaws.com/dists/buster/main/binary-amd64/Packages
FROM registry.fedoraproject.org/fedora:44@sha256:d381f14286f97db2acefefdd60722eb7b9080f07aaf6a16ea4d495e4bb31a5d7 AS ngrok-fetch
ARG NGROK_VERSION=3.39.11
ARG NGROK_SHA256=e51aa234283bcf20a777e21a624b2a3501b058b3d5a1faec59106311dbe30395
RUN dnf install -y binutils tar xz && dnf clean all \
    && curl -fsSLo /tmp/ngrok.deb "https://ngrok-agent.s3.amazonaws.com/pool/main/n/ngrok/ngrok_${NGROK_VERSION}-0_amd64.deb" \
    && echo "${NGROK_SHA256}  /tmp/ngrok.deb" | sha256sum -c - \
    && ar p /tmp/ngrok.deb data.tar.xz | tar -xJf - -C /tmp ./usr/local/bin/ngrok \
    && install -Dm755 /tmp/usr/local/bin/ngrok /out/bin/ngrok

# --- Stage 3: tether (iPhone bridge, github.com/zackb/tether), not packaged for Fedora.
# Pinned upstream release RPM, hash-checked; installed (with its deps) by build/12-tether.sh.
# Bumped weekly by CI (tools/bump-tether.sh, `make bump-tether`): newest release that installs on this Fedora.
FROM registry.fedoraproject.org/fedora:44@sha256:d381f14286f97db2acefefdd60722eb7b9080f07aaf6a16ea4d495e4bb31a5d7 AS tether-fetch
ARG TETHER_VERSION=0.3.2
ARG TETHER_SHA256=9d76da5f00449e4ccd6092fd63ce87404b1ab1a0e86a0ebc8b7d68663cfd19d9
RUN curl -fsSLo /tmp/tether.rpm "https://github.com/zackb/tether/releases/download/v${TETHER_VERSION}/tether-${TETHER_VERSION}-1.x86_64.rpm" \
    && echo "${TETHER_SHA256}  /tmp/tether.rpm" | sha256sum -c - \
    && install -Dm644 /tmp/tether.rpm /out/tether.rpm

# --- Stage 4: the image
FROM ghcr.io/ublue-os/base-main:44@sha256:cbc24b71350ac4fb91d44c8e27fc7dc71c16e4bd6265b085be034193d8f2e7be

# build/ is COPYed (not bind-mounted) so its content is part of the layer key: CI's
# registry cache (--cache-from) ignores bind-mount sources and reused a stale package
# layer after a packages.txt edit. Removed again in the last RUN.
COPY build/ /ctx/

# Packages first: this layer only changes when build/ changes, so config-only
# rebuilds (system/ changes) reuse it from cache instead of reinstalling.
RUN --mount=type=cache,dst=/var/cache/dnf /ctx/10-packages.sh

# Rust binaries from the build stage (right after packages: config-only rebuilds stay fast)
COPY --from=rust-build /out/bin/wsx /usr/bin/wsx
COPY --from=rust-build /out/bin/waybar-docker /usr/bin/waybar-docker
COPY --from=rust-build /out/bin/hyprshell /usr/bin/hyprshell
COPY --from=ngrok-fetch /out/bin/ngrok /usr/bin/ngrok

# tether in its own layer so a version bump does not re-run the package layer
COPY --from=tether-fetch /out/tether.rpm /ctx/tether.rpm
RUN --mount=type=cache,dst=/var/cache/dnf /ctx/12-tether.sh

# Initramfs rebuild (Plymouth theme must be inside it) needs only the theme + plymouthd.conf,
# so copy just those first: the ~1 min dracut layer then caches across all other system/ edits.
COPY system/etc/plymouth/ /etc/plymouth/
COPY system/usr/share/plymouth/ /usr/share/plymouth/
RUN /ctx/15-initramfs.sh

# Image-owned files: scripts, defaults, themes, units, skel
COPY system/ /

RUN /ctx/20-services.sh && rm -rf /ctx

RUN bootc container lint
