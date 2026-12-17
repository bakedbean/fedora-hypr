# Both FROMs are pinned by digest (tools/bump-base.sh, run weekly by CI, or `make bump-base`):
# CI's registry layer cache keys on the parent image, and base-main:44 rebuilds daily, so
# an unpinned base would miss the cache on nearly every push. The tag stays for `TAG`.

# --- Stage 1: Rust binaries not packaged in Fedora (wsx, waybar-docker, and this repo's
# own window overview, overview/, and screensaver scene, screensaver/), plus Mousehop.
# Only the final stage ships; this one is dropped. wsx is pinned to a release of workspacex:
# WSX_VERSION is its tag (minus the v), WSX_REF the commit that tag pointed at when pinned, and
# the clone fails if the tag has since moved (checked whenever this layer is rebuilt; the weekly
# build is uncached). tools/bump-wsx.sh (weekly CI, `make bump-wsx`)
# moves both to the newest release.
FROM registry.fedoraproject.org/fedora:44@sha256:d381f14286f97db2acefefdd60722eb7b9080f07aaf6a16ea4d495e4bb31a5d7 AS rust-build
ARG WSX_VERSION=0.2.0
ARG WSX_REF=835a7d7419fc361a508a3da880b2eb8a312ba814
RUN dnf install -y cargo rust gcc git && dnf clean all && rustc --version
# wsx needs rust >= 1.88 (its rust-version); rusqlite "bundled" compiles SQLite with gcc.
RUN git clone https://github.com/bakedbean/workspacex /src/wsx \
    && git -C /src/wsx checkout "$WSX_REF" \
    && test "$(git -C /src/wsx rev-parse "v$WSX_VERSION^{commit}")" = "$WSX_REF"
WORKDIR /src/wsx
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/wsx/target \
    cargo build --release --locked \
    && install -Dm755 target/release/wsx /out/bin/wsx \
    && cargo install waybar-docker --version 0.1.2 --locked --root /out
# The window overview (fh-window-overview) is a crate in this repo: its own layer after wsx's, so
# an edit to it rebuilds only this. Its unit tests (layout, parsing) run here, before it ships.
COPY overview/ /src/overview/
WORKDIR /src/overview
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/overview/target \
    cargo test --release --locked \
    && cargo build --release --locked \
    && install -Dm755 target/release/fedora-hypr-overview /out/bin/fedora-hypr-overview
# The screensaver's wallpaper scene (fh-screensaver), likewise.
COPY screensaver/ /src/screensaver/
WORKDIR /src/screensaver
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/screensaver/target \
    cargo test --release --locked \
    && cargo build --release --locked \
    && install -Dm755 target/release/fedora-hypr-screensaver /out/bin/fedora-hypr-screensaver
# Mousehop (shares a Mac's keyboard and pointer): pinned and patched by mousehop/, which the Mac
# installer builds from too. Its tests cover both patches.
RUN dnf install -y libadwaita-devel libXtst-devel libX11-devel dbus-devel && dnf clean all
COPY mousehop/ /src/mousehop-pin/
RUN /src/mousehop-pin/fetch.sh /src/mousehop
WORKDIR /src/mousehop
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/mousehop/target \
    cargo test --release --locked -p mousehop-input-emulation -p mousehop \
    && cargo build --release --locked \
    && install -Dm755 target/release/mousehop /out/bin/mousehop
# The receiver for the Mac's trackpad gestures (trackpad-bridge/; its other binary is macOS only).
COPY trackpad-bridge/ /src/trackpad-bridge/
WORKDIR /src/trackpad-bridge
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/trackpad-bridge/target \
    cargo test --release --locked \
    && cargo build --release --locked --bin fedora-hypr-trackpad \
    && install -Dm755 target/release/fedora-hypr-trackpad /out/bin/fedora-hypr-trackpad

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
COPY --from=rust-build /out/bin/fedora-hypr-overview /usr/bin/fedora-hypr-overview
COPY --from=rust-build /out/bin/fedora-hypr-screensaver /usr/bin/fedora-hypr-screensaver
COPY --from=rust-build /out/bin/mousehop /usr/bin/mousehop
COPY --from=rust-build /out/bin/fedora-hypr-trackpad /usr/bin/fedora-hypr-trackpad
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
