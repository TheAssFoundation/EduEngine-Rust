#!/bin/bash
# vm-test.sh OUTPUT_FOLDER [FSR_FOLDER] : builds and tests the committed state in a fresh Arch Linux virtual machine, with
# a software GPU and a desktop without a screen. FSR_FOLDER holds libffx_vk_linux.so and AMD's DLLs, for the FSR tests.
# Needs qemu, mtools, dosfstools, curl. The machine gets no port on this computer.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd)
out=$(mkdir -p "$1" && cd "$1" && pwd)
fsr=${2:-}
cache=${XDG_CACHE_HOME:-$HOME/.cache}/eduengine-vm
image=Arch-Linux-x86_64-cloudimg.qcow2
site=https://geo.mirror.pkgbuild.com/images/latest
mkdir -p "$cache"
[ -f "$cache/$image" ] || {
    curl -fL --no-progress-meter -o "$cache/$image.part" "$site/$image"
    want=$(curl -fsSL "$site/$image.SHA256" | cut -d' ' -f1)
    [ "$(sha256sum "$cache/$image.part" | cut -d' ' -f1)" = "$want" ] || { echo "the image is damaged" >&2; exit 1; }
    mv "$cache/$image.part" "$cache/$image"
}
work=$(mktemp -d "$cache/run.XXXX"); trap 'rm -rf -- "$work"' EXIT

mkdir "$work/in"
git -C "$repo" archive --prefix=eduengine/ HEAD | gzip > "$work/in/source.tgz"
[ -z "$fsr" ] || tar -C "$fsr" -chzf "$work/in/fsr.tgz" .
cp "$repo/tools/vm-guest.sh" "$work/in/guest.sh"
truncate -s 256M "$work/in.img"; mkfs.vfat -n EDUIN "$work/in.img" > /dev/null; mcopy -i "$work/in.img" "$work"/in/* ::
truncate -s 128M "$work/out.img"; mkfs.vfat -n EDUOUT "$work/out.img" > /dev/null
printf 'instance-id: eduengine\nlocal-hostname: eduengine-test\n' > "$work/meta-data"
cat > "$work/user-data" <<'Y'
#cloud-config
ssh_pwauth: false
runcmd:
  - [bash, -c, "mkdir -p /in /out && mount LABEL=EDUIN /in && mount LABEL=EDUOUT /out && bash /in/guest.sh > /out/log.txt 2>&1; echo $? > /out/result.txt; umount /out; poweroff"]
Y
truncate -s 4M "$work/seed.img"; mkfs.vfat -n CIDATA "$work/seed.img" > /dev/null; mcopy -i "$work/seed.img" "$work/meta-data" "$work/user-data" ::

# snapshot=on: what the machine writes goes to a temporary file, never into the image. That file is made larger before the
# machine starts (-S), and the machine then grows its partition by itself.
printf 'block_resize system 24G\ncont\n' > "$work/monitor"
TMPDIR=$work nice timeout 1500 qemu-system-x86_64 -enable-kvm -cpu host -smp "${VM_CPUS:-8}" -m "${VM_MEMORY:-8G}" -display none -monitor stdio -S \
    -serial "file:$out/console.txt" -nic user,model=virtio-net-pci \
    -drive "id=system,file=$cache/$image,if=virtio,format=qcow2,snapshot=on" -drive "file=$work/seed.img,if=virtio,format=raw" \
    -drive "file=$work/in.img,if=virtio,format=raw" -drive "file=$work/out.img,if=virtio,format=raw" < "$work/monitor" > "$out/qemu.txt"
mcopy -n -o -i "$work/out.img" '::*' "$out/"
echo "result $(cat "$out/result.txt")"
grep -E '^(==|PASS|FAIL)' "$out/log.txt"
[ "$(cat "$out/result.txt")" = 0 ]
