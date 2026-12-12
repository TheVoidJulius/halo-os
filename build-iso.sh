#!/bin/bash
# Builds halo-os.iso: Debian 12 that boots straight into Halo, full screen.
# Run as root in WSL/Linux:  sudo bash build-iso.sh <out-dir> [timezone]
# The work happens inside an ext4 image file in <out-dir>, so the Linux disk stays small.
set -euo pipefail
KIT="$(cd "$(dirname "$0")" && pwd)"
OUT="${1:?usage: build-iso.sh <out-dir> [timezone]}"
TZONE="${2:-UTC}"
MNT=/srv/halo-build
R=$MNT/chroot
mkdir -p "$OUT"
log(){ echo -e "\n=== $* ==="; }

log "Host tools"
command -v mksquashfs grub-mkrescue debootstrap gcc make >/dev/null || { apt-get update -qq
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
  debootstrap debian-archive-keyring squashfs-tools xorriso mtools grub-common grub-pc-bin grub-efi-amd64-bin dosfstools gcc make >/dev/null && apt-get clean; }

log "Work disk"
if ! mountpoint -q $MNT; then
  [ -f "$OUT/work.img" ] || { truncate -s 10G "$OUT/work.img"; mkfs.ext4 -q -F "$OUT/work.img"; }
  mkdir -p $MNT && mount -o loop "$OUT/work.img" $MNT
fi
cleanup(){ for m in dev/pts dev proc sys; do umount -l "$R/$m" 2>/dev/null || true; done; }
trap cleanup EXIT
# keep temp files on the D: work image, not the small Linux system disk
mkdir -p $MNT/tmp && export TMPDIR=$MNT/tmp

if [ ! -f "$R/.base-done" ]; then
  log "Debian base (debootstrap)"
  rm -rf "$R"
  debootstrap --variant=minbase --keyring=/usr/share/keyrings/debian-archive-keyring.gpg bookworm "$R" http://deb.debian.org/debian
  touch "$R/.base-done"
fi

mount --bind /dev "$R/dev"; mount --bind /dev/pts "$R/dev/pts"; mount -t proc proc "$R/proc"; mount -t sysfs sys "$R/sys"
echo "deb http://deb.debian.org/debian bookworm main contrib non-free-firmware" > "$R/etc/apt/sources.list"
echo halo > "$R/etc/hostname"
printf '127.0.0.1 localhost\n127.0.1.1 halo\n' > "$R/etc/hosts"

log "Packages (kernel, live boot, kiosk, Chromium)"
TMPDIR=/tmp chroot "$R" bash -c "
export DEBIAN_FRONTEND=noninteractive
dpkg --configure -a >/dev/null 2>&1 || true
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  linux-image-amd64 live-boot systemd-sysv udev dbus libpam-systemd kbd \
  cage chromium python3 fonts-inter fonts-noto-core mesa-utils libgl1-mesa-dri libegl1 \
  sudo fdisk dosfstools efibootmgr systemd-boot-efi network-manager wpasupplicant wireless-regdb alsa-utils \
  xserver-xorg-core xserver-xorg-input-libinput xserver-xorg-video-fbdev xinit x11-xserver-utils \
  firmware-linux-free firmware-iwlwifi firmware-realtek firmware-atheros >/dev/null
systemctl enable NetworkManager >/dev/null 2>&1 || true
ln -sf /usr/share/zoneinfo/$TZONE /etc/localtime; echo $TZONE > /etc/timezone
id halo >/dev/null 2>&1 || useradd -m -s /bin/bash -G video,render,input,audio halo
passwd -d halo >/dev/null
usermod -aG sudo halo   # the first account is an administrator
apt-get clean
"

log "Halo files"
mkdir -p "$R/opt/halo"
cp "$KIT/index.html" "$R/opt/halo/index.html"
rm -rf "$R/opt/halo/wallpapers" "$R/opt/halo/vendor"; cp -r "$KIT/wallpapers" "$KIT/vendor" "$R/opt/halo/"
# Figtree, the font Halo is designed in, for offline use (falls back to Inter if the download fails)
mkdir -p "$R/usr/share/fonts/truetype/figtree"
curl -fsSL -o "$R/usr/share/fonts/truetype/figtree/Figtree.ttf" \
  "https://github.com/google/fonts/raw/main/ofl/figtree/Figtree%5Bwght%5D.ttf" || echo "(Figtree download skipped)"

log "halod (Rust system service)"
# Compiled inside the image with Debian's own Rust, then the compiler is removed again.
rm -f "$R/opt/halo/halod.py"
rm -rf "$R/tmp/halod" && cp -r "$KIT/halod" "$R/tmp/halod" && rm -rf "$R/tmp/halod/target"
TMPDIR=/tmp chroot "$R" bash -ec "
export DEBIAN_FRONTEND=noninteractive
apt-get install -y -qq --no-install-recommends rustc cargo libcrypt-dev >/dev/null
cd /tmp/halod && CARGO_HOME=/tmp/cargo cargo build --release --offline
install -m 755 target/release/halod /usr/local/bin/halod
apt-get purge -y -qq rustc cargo libcrypt-dev >/dev/null && apt-get autoremove -y -qq --purge >/dev/null && apt-get clean
rm -rf /tmp/halod /tmp/cargo
"
ls -lh "$R/usr/local/bin/halod"

cat > "$R/etc/systemd/system/halod.service" <<'EOF'
[Unit]
Description=Halo system service (desktop, Wi-Fi, sound, display, files, storage, power)
After=NetworkManager.service
[Service]
ExecStart=/usr/local/bin/halod
Restart=always
[Install]
WantedBy=multi-user.target
EOF
ln -sf /etc/systemd/system/halod.service "$R/etc/systemd/system/multi-user.target.wants/halod.service"

cat > "$R/opt/halo/chromium-flags" <<'EOF'
# Chromium options shared by both display paths
FLAGS=(--kiosk --no-first-run --noerrdialogs --disable-infobars --no-default-browser-check
  --disable-session-crashed-bubble --disable-features=Translate,MediaRouter --password-store=basic
  --user-data-dir="$HOME/.halo" --autoplay-policy=no-user-gesture-required --use-fake-ui-for-media-stream)
URL=http://127.0.0.1:7777/
EOF

cat > "$R/opt/halo/session.sh" <<'EOF'
#!/bin/bash
# Runs on tty1 after autologin and shows Halo full screen in Chromium.
# With a GPU render device it uses a Wayland kiosk (cage); without one, or if cage keeps failing,
# it uses plain X11, which works on basic graphics (VMs, safe-graphics mode, old PCs).
until (echo > /dev/tcp/127.0.0.1/7777) 2>/dev/null; do sleep 0.2; done
source /opt/halo/chromium-flags
MODE=x11; [ -e /dev/dri/renderD128 ] && MODE=wayland
fails=0
while true; do
  start=$SECONDS
  echo "== $(date '+%T') starting $MODE" >>"$HOME/.halo-session.log"
  if [ $MODE = wayland ]; then
    WLR_NO_HARDWARE_CURSORS=1 cage -d -- chromium --ozone-platform=wayland "${FLAGS[@]}" "$URL" >>"$HOME/.halo-session.log" 2>&1
  else
    xinit /opt/halo/xsession -- /usr/bin/Xorg :0 "vt${XDG_VTNR:-1}" -keeptty -nolisten tcp -s 0 -dpms >>"$HOME/.halo-session.log" 2>&1
  fi
  if (( SECONDS - start < 10 )); then fails=$((fails + 1)); else fails=0; fi
  if [ $MODE = wayland ] && [ $fails -ge 2 ]; then MODE=x11; fails=0; fi
  sleep 1
done
EOF

cat > "$R/opt/halo/xsession" <<'EOF'
#!/bin/bash
# X11 path: no window manager, so size Chromium to the screen ourselves.
source /opt/halo/chromium-flags
xset s off s noblank -dpms 2>/dev/null
SIZE=$(xrandr 2>/dev/null | awk '/\*/ {print $1; exit}' | tr x ,)
exec chromium --ozone-platform=x11 --window-position=0,0 --window-size="${SIZE:-1280,800}" "${FLAGS[@]}" "$URL"
EOF
chmod +x "$R/opt/halo/session.sh" "$R/opt/halo/xsession"
echo '[ "$(tty)" = /dev/tty1 ] && exec /opt/halo/session.sh' > "$R/home/halo/.bash_profile"
touch "$R/home/halo/.hushlogin"
TMPDIR=/tmp chroot "$R" chown -R halo:halo /home/halo

mkdir -p "$R/etc/systemd/system/getty@tty1.service.d"
cat > "$R/etc/systemd/system/getty@tty1.service.d/autologin.conf" <<'EOF'
[Service]
ExecStart=
ExecStart=-/sbin/agetty --autologin halo --noclear --nohints --noissue %I $TERM
Type=idle
EOF
: > "$R/etc/issue"; : > "$R/etc/motd"

log "Fresh user state"
# The image must start like a new computer: no saved Halo settings, shell history or app
# caches left by earlier runs or by testing halod inside this folder.
rm -rf "$R/var/lib/halo/"* "$R/home/halo/.bash_history" "$R/home/halo/.config" "$R/home/halo/.cache" \
  "$R/home/halo/.halo" "$R/home/halo/.halo-session.log" "$R/home/halo/nohup.out" "$R/root/.bash_history"
# Accounts made while testing go too: the image ships with just "halo", an administrator with no password.
for u in $(awk -F: '$3>=1000 && $3<60000 && $1!="halo" {print $1}' "$R/etc/passwd"); do
  chroot "$R" userdel -r "$u" 2>/dev/null || chroot "$R" userdel "$u"
done
chroot "$R" passwd -d halo >/dev/null; chroot "$R" usermod -c "" halo; chroot "$R" usermod -aG sudo halo

log "Initramfs"
TMPDIR=/tmp chroot "$R" update-initramfs -u >/dev/null
cleanup; trap - EXIT

log "Squashfs + ISO"
ISO=$MNT/iso
rm -rf $ISO; mkdir -p $ISO/live $ISO/boot/grub
cp "$(ls -1 $R/boot/vmlinuz-* | tail -1)" $ISO/live/vmlinuz
cp "$(ls -1 $R/boot/initrd.img-* | tail -1)" $ISO/live/initrd.img
sync; echo 3 > /proc/sys/vm/drop_caches
mksquashfs "$R" $ISO/live/filesystem.squashfs -comp xz -mem 512M -processors 4 -e boot -e .base-done -noappend -quiet
make -s -C "$KIT/kernel" halo-mini.elf halo-mini.efi   # the from-scratch mini kernel, an extra boot menu entry
cp "$KIT/kernel/halo-mini.elf" $ISO/boot/halo-mini.elf
cp "$KIT/kernel/halo-mini.efi" $ISO/live/halo-mini.efi   # for installed systems (systemd-boot starts this)
cat > $ISO/boot/grub/grub.cfg <<'EOF'
set timeout=2
set default=0
insmod all_video
menuentry "Halo OS" {
  linux /live/vmlinuz boot=live quiet splash loglevel=3 vt.global_cursor_default=0 hostname=halo
  initrd /live/initrd.img
}
menuentry "Halo OS (safe graphics)" {
  linux /live/vmlinuz boot=live nomodeset loglevel=3 hostname=halo
  initrd /live/initrd.img
}
menuentry "Halo Mini Kernel (written from scratch)" {
  multiboot2 /boot/halo-mini.elf
  boot
}
EOF
grub-mkrescue -o $MNT/halo-os.iso $ISO -- -volid HALO_OS 2>/dev/null
cp $MNT/halo-os.iso "$OUT/halo-os.iso"
ls -lh "$OUT/halo-os.iso"
echo "Done."
