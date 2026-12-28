#!/bin/bash
# Runs as root inside the virtual machine of vm-test.sh.
set -uo pipefail
bad=0
check() { local name=$1; shift; if "$@"; then echo "PASS $name"; else echo "FAIL $name"; bad=1; fi; }
. /etc/os-release; echo "== $PRETTY_NAME, $(uname -r), $(nproc) processors, $(df -h --output=size / | tail -1 | tr -d " ") disk"
pacman-key --init > /dev/null 2>&1; pacman-key --populate > /dev/null 2>&1
pacman -Syu --noconfirm --needed rust gcc pkgconf vulkan-swrast vulkan-icd-loader sway grim python ttf-dejavu openssl libdrm spirv-tools > /out/pacman.txt 2>&1 \
    || { tail -5 /out/pacman.txt; echo "FAIL packages"; exit 1; }
useradd -m player; tar -C /home/player -xzf /in/source.tgz
if [ -f /in/fsr.tgz ]; then mkdir /home/player/fsr; tar -C /home/player/fsr -xzf /in/fsr.tgz; echo "export EDU_FSR_DIR=/home/player/fsr" >> /home/player/env; fi
echo 'export XDG_RUNTIME_DIR=/tmp/run-player; mkdir -p -m 700 $XDG_RUNTIME_DIR; cd ~/eduengine' >> /home/player/env
chown -R player: /home/player
as() { runuser -u player -- env HOME=/home/player bash -c ". ~/env; $1"; }
echo "== $(rustc --version), $(pacman -Q mesa vulkan-swrast glibc | tr '\n' ' ')"
check "build from source" as "cargo build --release --locked 2>&1 | tail -3; exit \${PIPESTATUS[0]}"
check "tests" as "cargo test --release --locked --workspace -- --nocapture 2>&1 | grep -E '^test |^error|panicked|NOT CHECKED|dB'; exit \${PIPESTATUS[0]}"
check "own project, picture before" as "target/release/eduengine new /tmp/mine && target/release/eduengine shot /tmp/mine /tmp/before.png --size 960x540 --pictures 2"
check "picture after five seconds" as "target/release/eduengine shot /tmp/mine /tmp/after.png --size 960x540 --after 5 --pictures 2"
[ ! -d /home/player/fsr ] || check "FSR picture" as "target/release/eduengine shot /tmp/mine /tmp/fsr.png --size 960x540 --after 5 --pictures 12 --fsr quality"
check "MCP builds a level" as "python3 tools/mcp-demo.py target/release/eduengine-mcp /tmp /tmp/mcp.png"
cat > /tmp/window.sh <<'W'
. ~/env
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
echo 'output HEADLESS-1 resolution 1280x720' > /tmp/sway.conf
sway -c /tmp/sway.conf > /tmp/sway.txt 2>&1 & sway=$!
sleep 4; export WAYLAND_DISPLAY=$(basename "$(ls $XDG_RUNTIME_DIR/wayland-? | head -1)")
target/release/eduengine /tmp/mine > /tmp/window.txt 2>&1 & game=$!
sleep 12; grim /tmp/window.png; swaymsg -s "$(ls $XDG_RUNTIME_DIR/sway-ipc.* | head -1)" -t get_tree | grep -m1 -o 'EduEngine: [^"]*'
kill -0 $game || { cat /tmp/window.txt /tmp/sway.txt | tail -20; exit 1; }
sed 's/"X": -14[0-9.]*/"X": -11.0/' -i /tmp/mine/Assets/Scenes/MainScene.scene; sleep 4; grep -c 'bodies' /tmp/window.txt
[ "$(grep -c bodies /tmp/window.txt)" -ge 2 ] || { echo "the window did not follow the file"; exit 1; }
kill $game; sleep 1
# The software GPU has no spare queues for frame generation: the engine has to say so and go on drawing.
target/release/eduengine /tmp/mine --frame-gen fsr3 > /tmp/window2.txt 2>&1 & game=$!
sleep 6; title=$(swaymsg -s "$(ls $XDG_RUNTIME_DIR/sway-ipc.* | head -1)" -t get_tree | grep -m1 -o 'EduEngine: [^"]*'); echo "$title"
kill -0 $game && grep -q 'pictures a second, no frame generation: ' <<<"$title" || { cat /tmp/window2.txt | tail; exit 1; }
kill $game $sway
W
check "window on a Wayland desktop" runuser -u player -- env HOME=/home/player bash /tmp/window.sh
cp /tmp/*.png /out/ 2>/dev/null
exit $bad
