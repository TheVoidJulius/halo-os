#!/bin/bash
# Boots halo-os.iso in QEMU (headless) and saves screenshots: sudo bash test-vm.sh <out-dir> [bios|uefi] [seconds]
set -eu
OUT="$1"; MODE="${2:-bios}"; WAIT="${3:-70}"
command -v qemu-system-x86_64 >/dev/null || DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends qemu-system-x86 qemu-utils ovmf >/dev/null && apt-get clean
SOCK=/tmp/halo-qm.sock; rm -f $SOCK
FW=(); [ "$MODE" = uefi ] && FW=(-bios /usr/share/ovmf/OVMF.fd)
pkill -f halo-os.iso 2>/dev/null || true
qemu-system-x86_64 -enable-kvm -cpu host -m 3072 -smp 2 "${FW[@]}" -cdrom "$OUT/halo-os.iso" -boot d \
  -vga ${VGA:-std} -display none -monitor unix:$SOCK,server,nowait -daemonize
mon(){ python3 -c "import socket,sys,time;s=socket.socket(socket.AF_UNIX);s.connect('$SOCK');time.sleep(.3);s.recv(4096);s.send((sys.argv[1]+'\n').encode());time.sleep(1.5)" "$1"; }
for t in 25 $WAIT; do sleep $((t - ${prev:-0})); prev=$t; mon "screendump $OUT/shot-$MODE-$t.png -f png"; echo "shot-$MODE-$t.png"; done
