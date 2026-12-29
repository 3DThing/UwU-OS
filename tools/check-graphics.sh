#!/bin/bash
set -euo pipefail
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export XDG_RUNTIME_DIR="$scratch/run" XDG_CONFIG_HOME="$scratch/config" XDG_DATA_HOME="$scratch/data" XDG_CACHE_HOME="$scratch/cache" XDG_STATE_HOME="$scratch/state" GSETTINGS_BACKEND=memory
mkdir -m 700 "$XDG_RUNTIME_DIR"
unset WAYLAND_DISPLAY DISPLAY DBUS_SESSION_BUS_ADDRESS UWU_THEME UWU_BASE_THEME
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 LIBGL_ALWAYS_SOFTWARE=1 GDK_BACKEND=wayland GTK_USE_PORTAL=0
for test in window_modes confirm_close model_window; do
    dbus-run-session -- cage -- cargo test -p uwu-viewer --locked -- --ignored --exact "tests::$test" --nocapture
done
dbus-run-session -- cage -- sh apps/polkit-agent/test.sh
for theme in "$PWD"/Design/Packages/*.uwutheme; do
    UWU_THEME_FIXTURE="$theme" cargo test --locked -p uwu-settings -- --exact themes::tests::roundtrip
done
