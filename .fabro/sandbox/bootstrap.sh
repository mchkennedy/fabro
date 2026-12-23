#!/usr/bin/env bash
# Prepares a Boat sandbox machine to build and test this repository.
#
# Fabro runs this file with bash, in the workspace after the checkout, on
# every Boat machine a run starts that has not run this version of it. Every
# step checks before it installs, so a machine started from a snapshot that
# already has the tools finishes in a few seconds, and any line is safe to
# run twice.
#
# It prepares the machine: system packages and toolchains. The project's own
# dependencies are installed by the setup node of each workflow.
#
# Fabro runs commands over SSH with `bash --noprofile --norc`, so every tool
# must be on the machine's default PATH: binaries go in /usr/local/bin, not
# in ~/.cargo/bin or ~/.bun/bin.
set -euo pipefail

# Versions: keep in step with .github/workflows and CLAUDE.md.
RUST_STABLE=1.97.1
RUST_NIGHTLY=nightly-2026-04-14
BUN_VERSION=1.4.4
ZIG_VERSION=0.13.0
CARGO_ZIGBUILD_VERSION=0.25.1
ACP_ADAPTER=@agentclientprotocol/claude-agent-acp

BIN=/usr/local/bin

# Run as root through sudo when there is one.
s=$(command -v sudo || true)

case "$(uname -m)" in
  x86_64)        rust_arch=x86_64;  bun_arch=x64 ;;
  aarch64|arm64) rust_arch=aarch64; bun_arch=aarch64 ;;
  *) echo "bootstrap: unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# System packages. musl-tools is for the x86_64-unknown-linux-musl tests of
# fabro-proc.
packages=(build-essential pkg-config libssl-dev unzip xz-utils curl git ca-certificates musl-tools)
missing=()
for package in "${packages[@]}"; do
  dpkg -s "$package" >/dev/null 2>&1 || missing+=("$package")
done
if [ "${#missing[@]}" -gt 0 ]; then
  $s apt-get update -qq
  DEBIAN_FRONTEND=noninteractive $s apt-get install -y -qq --no-install-recommends "${missing[@]}"
fi

# Rust: the pinned stable as the default toolchain, with the musl target, and
# the pinned nightly that rustfmt.toml and CI's clippy need.
if ! command -v rustup >/dev/null 2>&1; then
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --no-modify-path --profile minimal --default-toolchain none
  $s ln -sf "$HOME"/.cargo/bin/* "$BIN"/
fi
rustup toolchain install "$RUST_STABLE" --profile minimal --component clippy,rustfmt \
  --target "$rust_arch-unknown-linux-musl" --no-self-update
rustup toolchain install "$RUST_NIGHTLY" --profile minimal --component clippy,rustfmt \
  --no-self-update
rustup default "$RUST_STABLE"

# cargo-nextest, as a prebuilt binary.
if ! cargo nextest --version >/dev/null 2>&1; then
  nextest_platform=linux
  [ "$rust_arch" = aarch64 ] && nextest_platform=linux-arm
  curl -LsSf "https://get.nexte.st/latest/$nextest_platform" | tar -xzf - -C "$tmp"
  $s install -m 0755 "$tmp/cargo-nextest" "$BIN/cargo-nextest"
fi

# Bun, at the version CI uses.
if [ "$(bun --version 2>/dev/null || true)" != "$BUN_VERSION" ]; then
  curl -fsSL -o "$tmp/bun.zip" \
    "https://github.com/oven-sh/bun/releases/download/bun-v$BUN_VERSION/bun-linux-$bun_arch.zip"
  unzip -q -o "$tmp/bun.zip" -d "$tmp"
  $s install -m 0755 "$tmp/bun-linux-$bun_arch/bun" "$BIN/bun"
  $s ln -sf bun "$BIN/bunx"
fi

# zig and cargo-zigbuild, for the musl release build (`cargo dev docker-build`).
# zig comes from the Zig Software Foundation's PyPI wheel: ziglang.org serves
# the tarball at about 40 KB/s, which alone would pass the bootstrap timeout.
if [ "$(zig version 2>/dev/null || true)" != "$ZIG_VERSION" ]; then
  python3 -m pip download -q --no-deps --only-binary=:all: --dest "$tmp/zig" "ziglang==$ZIG_VERSION"
  $s rm -rf /opt/zig
  $s mkdir -p /opt/zig
  $s unzip -q -o "$tmp"/zig/ziglang-*.whl 'ziglang/*' -d /opt/zig
  $s chmod 0755 /opt/zig/ziglang/zig
  $s ln -sf /opt/zig/ziglang/zig "$BIN/zig"
fi
if [ "$(cargo-zigbuild --version 2>/dev/null | cut -d' ' -f2)" != "$CARGO_ZIGBUILD_VERSION" ]; then
  mkdir -p "$tmp/zigbuild"
  curl -fsSL "https://github.com/rust-cross/cargo-zigbuild/releases/download/v$CARGO_ZIGBUILD_VERSION/cargo-zigbuild-$rust_arch-unknown-linux-gnu.tar.xz" \
    | tar -xJf - -C "$tmp/zigbuild"
  $s install -m 0755 "$(find "$tmp/zigbuild" -name cargo-zigbuild -type f | head -n 1)" "$BIN/cargo-zigbuild"
fi

# ACP agent adapter: the command the server's `[run.agent.acp]` names.
if ! command -v claude-agent-acp >/dev/null 2>&1; then
  npm install -g --no-fund --no-audit "$ACP_ADAPTER"
  adapter=$(npm prefix -g)/bin/claude-agent-acp
  [ "$adapter" -ef "$BIN/claude-agent-acp" ] || $s ln -sf "$adapter" "$BIN/claude-agent-acp"
fi

echo "bootstrap: $(rustc --version), $(cargo nextest --version | head -n 1), bun $(bun --version), zig $(zig version)"
