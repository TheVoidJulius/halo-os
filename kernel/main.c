/* Halo Mini Kernel: start-up. GRUB loads us (Multiboot2) in 32-bit protected mode with
   paging off; kmain sets up the machine step by step, then becomes the shell task. */
#include "kernel.h"

const char *boot_loader = "unknown";
struct tag { u32 type, size; };

static void ok(const char *f, ...) {
  char b[200]; va_list ap; va_start(ap, f); vsnprintf(b, sizeof b, f, ap); va_end(ap);
  con_fg(C_DIM); kputs(" ["); con_fg(C_OK); kputs(" ok "); con_fg(C_DIM); kputs("] "); con_fg(C_TEXT); kputs(b); kputc('\n');
}

void kmain(u32 magic, u32 mbi) {
  u32 addr = 0xB8000, pitch = 160, w = 80, h = 25, bpp = 16; int text = 1; u8 rp = 16, gp = 8, bp = 0;
  if (magic == 0x36D76289)
    for (struct tag *t = (struct tag *)(mbi + 8); t->type; t = (struct tag *)((u8 *)t + ((t->size + 7) & ~7u))) {
      u8 *p = (u8 *)t;
      if (t->type == 2) boot_loader = (const char *)(p + 8);
      if (t->type == 8) {
        u64 a = *(u64 *)(p + 8); u8 type = p[29];
        if (type == 1 && (p[28] == 32 || p[28] == 24) && a < 0xFFFFFFFFull) {
          addr = (u32)a; pitch = *(u32 *)(p + 16); w = *(u32 *)(p + 20); h = *(u32 *)(p + 24); bpp = p[28];
          rp = p[32]; gp = p[34]; bp = p[36]; text = 0;
        } else if (type == 2) { w = *(u32 *)(p + 20); h = *(u32 *)(p + 24); }
      }
    }
  con_init(addr, pitch, w, h, bpp, text, rp, gp, bp);
  if (magic != 0x36D76289) { con_at(0, 0, "Halo Mini Kernel must be started by a Multiboot2 boot loader such as GRUB.", C_ERR, C_BG); for (;;) __asm__ volatile("cli; hlt"); }

  con_fill(0, 0, con_cols(), C_ACCENT);
  con_at(1, 0, "Halo Mini Kernel", 0x1A0E08, C_ACCENT);
  for (int r = 1; r <= 4; r++) con_fill(0, r, con_cols(), C_PANEL);
  con_line(5);
  con_region(6);

  con_fg(C_ACCENT); kprintf("Halo Mini Kernel %s", VERSION);
  con_fg(C_DIM); kprintf("  -  a 32-bit x86 kernel written from scratch in C and assembly\n\n");
  if (text) ok("display: VGA text mode, %ux%u characters", w, h);
  else ok("display: %ux%u framebuffer, %u bits per pixel, %dx%d characters", w, h, bpp, con_cols(), con_rows());
  ok("started by %s", boot_loader);
  cpu_init();
  ok("GDT: flat 4 GB code and data segments");
  ok("IDT: 32 CPU exceptions, 16 hardware interrupts, 1 system call");
  ok("8259 interrupt controller remapped, 8253 timer at %d Hz", HZ);
  mm_init(mbi);
  struct mstat s; mm_stat(&s);
  ok("memory: %u MB usable, tracked in 4 KB frames", s.usable_kb / 1024);
  ok("paging on: 4 MB pages, page 0 unmapped to catch null pointers");
  ok("heap: %u KB", s.heap_kb);
  tasks_init();
  task_create("status", status_task, NULL);
  ok("scheduler: preemptive round robin, %d ms time slice", 1000 / HZ);
  __asm__ volatile("sti");
  ok("PS/2 keyboard");
  shell();
}
