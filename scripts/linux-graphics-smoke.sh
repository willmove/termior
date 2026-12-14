#!/usr/bin/env bash
# Invoke under xvfb-run. A nested Weston supplies a real Wayland seat.
# The desktop must launch without DISPLAY, and a stale Wayland socket must
# fall back to the X server without changing the caller's environment.
set -euo pipefail
binary=${1:-./target/release/termior}
: "${DISPLAY:?run under xvfb-run}"
export XDG_RUNTIME_DIR
XDG_RUNTIME_DIR=$(mktemp -d)
export TERMIOR_WORKSPACE="$XDG_RUNTIME_DIR/workspace"
export SMOKE_LOG_DIR=${SMOKE_LOG_DIR:-smoke-logs}
mkdir -p "$SMOKE_LOG_DIR" "$TERMIOR_WORKSPACE"
unset WAYLAND_SOCKET WAYLAND_DISPLAY ZED_HEADLESS
weston --backend=x11 --renderer=pixman --no-config --idle-time=0 \
  --socket=termior-wayland --width=1280 --height=840 >"$SMOKE_LOG_DIR/weston.log" 2>&1 &
weston_pid=$!
cleanup() {
  kill "$weston_pid" 2>/dev/null || true
  wait "$weston_pid" || true
  rm -rf -- "$XDG_RUNTIME_DIR"
}
trap cleanup EXIT
for i in {1..100}; do
  if [[ -S "$XDG_RUNTIME_DIR/termior-wayland" ]]; then break; fi
  sleep .05
done
[[ -S "$XDG_RUNTIME_DIR/termior-wayland" ]] || { cat "$SMOKE_LOG_DIR/weston.log"; exit 1; }
smoke() {
  local name=$1
  shift
  TERMIOR_DATA_DIR="$XDG_RUNTIME_DIR/$name" \
    bash scripts/ci-smoke.sh TERMIOR_SMOKE_TEST TERMIOR_SMOKE_OK "$name" -- "$@" "$binary"
}
smoke wayland-gl env -u DISPLAY WAYLAND_DISPLAY=termior-wayland WGPU_BACKEND=gl
smoke stale-wayland env WAYLAND_DISPLAY=missing-wayland RUST_LOG=warn
grep -q 'trying X11' "$SMOKE_LOG_DIR/stale-wayland.log"
# Test Vulkan only when the runner has Mesa's software ICD.
for driver in /usr/share/vulkan/icd.d/lvp_icd*.json; do
  [[ -f "$driver" ]] || continue
  smoke wayland-vk env -u DISPLAY WAYLAND_DISPLAY=termior-wayland WGPU_BACKEND=vulkan VK_DRIVER_FILES="$driver"
  smoke x11-vk env WGPU_BACKEND=vulkan VK_DRIVER_FILES="$driver"
  break
done
