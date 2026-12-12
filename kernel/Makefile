# Halo Mini Kernel. Needs gcc, GNU ld (binutils) and, for the test ISO, grub-mkrescue + xorriso.
CC      = gcc
CFLAGS  = -m32 -std=gnu11 -O2 -Wall -Wextra -ffreestanding -fno-pie -fno-stack-protector -fno-builtin \
          -fno-tree-loop-distribute-patterns -fno-asynchronous-unwind-tables -mgeneral-regs-only
OBJ     = boot.o main.o console.o cpu.o mm.o task.o shell.o lib.o

halo-mini.elf: $(OBJ) linker.ld
	ld -m elf_i386 -T linker.ld -o $@ $(OBJ)
	grub-file --is-x86-multiboot2 $@ && echo "$@ is a Multiboot2 kernel"

%.o: %.c kernel.h font.h
	$(CC) $(CFLAGS) -c $< -o $@
boot.o: boot.S
	$(CC) -m32 -c $< -o $@

# One UEFI program holding GRUB and the kernel, so boot managers that cannot load Multiboot2
# kernels themselves (like systemd-boot on an installed Halo) can still start it.
halo-mini.efi: halo-mini.elf
	printf 'set timeout=0\ninsmod all_video\nmultiboot2 /boot/halo-mini.elf\nboot\n' > efi-grub.cfg
	grub-mkstandalone -O x86_64-efi -o $@ --modules="multiboot2 all_video" --locales= --themes= --fonts= \
	  "boot/grub/grub.cfg=efi-grub.cfg" "boot/halo-mini.elf=halo-mini.elf"
	rm -f efi-grub.cfg

# A bootable ISO with only the mini kernel, for testing:  qemu-system-x86_64 -cdrom halo-mini.iso
iso: halo-mini.elf
	rm -rf isodir && mkdir -p isodir/boot/grub && cp halo-mini.elf isodir/boot/
	printf 'set timeout=0\ninsmod all_video\nmenuentry "Halo Mini Kernel" {\n  multiboot2 /boot/halo-mini.elf\n  boot\n}\n' > isodir/boot/grub/grub.cfg
	grub-mkrescue -o halo-mini.iso isodir 2>/dev/null

clean:
	rm -rf *.o halo-mini.elf halo-mini.efi isodir halo-mini.iso
.PHONY: iso clean
