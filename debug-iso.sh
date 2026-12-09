#!/bin/bash
# Makes halo-debug.iso: the same system, with its boot line also sending the console to a serial port.
set -e
M=/srv/halo-build
mountpoint -q $M || mount -o loop /mnt/d/halo-os/work.img $M
rm -rf $M/isodbg
cp -a $M/iso $M/isodbg
sed -i '0,/hostname=halo/s//hostname=halo console=tty0 console=ttyS0,115200/' $M/isodbg/boot/grub/grub.cfg
grep -m1 console $M/isodbg/boot/grub/grub.cfg
grub-mkrescue -o $M/halo-debug.iso $M/isodbg -- -volid HALO_OS 2>/dev/null
rm -rf $M/isodbg
ls -lh $M/halo-debug.iso
