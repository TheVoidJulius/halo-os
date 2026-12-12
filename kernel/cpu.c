/* Halo Mini Kernel: CPU set-up. Segments (GDT), interrupt table (IDT), the 8259 interrupt
   controller, the 8253 timer, the PS/2 keyboard, CPU exceptions and the real-time clock. */
#include "kernel.h"

/* ---- GDT: flat 4 GB code and data segments for ring 0 ---- */
struct gdte { u16 lim, base_lo; u8 base_mid, access, gran, base_hi; } __attribute__((packed));
static struct gdte gdt[3];
static struct { u16 limit; u32 base; } __attribute__((packed)) gdtp, idtp;
extern void gdt_flush(void *);

/* ---- IDT: 32 exceptions, 16 hardware interrupts and the yield call (0x81) ---- */
struct idte { u16 lo, sel; u8 zero, flags; u16 hi; } __attribute__((packed));
static struct idte idt[256];
extern u32 isr_table[48], isr_yield;
static void iset(int n, u32 a) { idt[n] = (struct idte){ a & 0xFFFF, 0x08, 0, 0x8E, a >> 16 }; }

volatile u32 ticks;

/* ---- keyboard: scan code set 1 into a ring buffer ---- */
static const char km[64] = { 0, 27, '1', '2', '3', '4', '5', '6', '7', '8', '9', '0', '-', '=', '\b', '\t',
  'q', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p', '[', ']', '\n', 0, 'a', 's', 'd', 'f', 'g', 'h', 'j', 'k', 'l',
  ';', '\'', '`', 0, '\\', 'z', 'x', 'c', 'v', 'b', 'n', 'm', ',', '.', '/', 0, '*', 0, ' ' };
static const char ks[64] = { 0, 27, '!', '@', '#', '$', '%', '^', '&', '*', '(', ')', '_', '+', '\b', '\t',
  'Q', 'W', 'E', 'R', 'T', 'Y', 'U', 'I', 'O', 'P', '{', '}', '\n', 0, 'A', 'S', 'D', 'F', 'G', 'H', 'J', 'K', 'L',
  ':', '"', '~', 0, '|', 'Z', 'X', 'C', 'V', 'B', 'N', 'M', '<', '>', '?', 0, '*', 0, ' ' };
static int kbuf[64]; static volatile int khead, ktail;
static int shift, ctrl, caps, e0;

static void kpush(int c) {
  int n = (khead + 1) % 64;
  if (n != ktail) { kbuf[khead] = c; khead = n; }
  wake_key_waiters();
}
static void kbd_irq(void) {
  u8 sc = inb(0x60), k = sc & 0x7F; int rel = sc & 0x80;
  if (sc == 0xE0) { e0 = 1; return; }
  if (e0) {
    e0 = 0;
    if (k == 0x1D) { ctrl = !rel; return; }
    if (rel) return;
    int c = k == 0x48 ? K_UP : k == 0x50 ? K_DOWN : k == 0x4B ? K_LEFT : k == 0x4D ? K_RIGHT : k == 0x1C ? '\n' : k == 0x35 ? '/' : 0;
    if (c) kpush(c);
    return;
  }
  if (k == 0x2A || k == 0x36) { shift = !rel; return; }
  if (k == 0x1D) { ctrl = !rel; return; }
  if (rel) return;
  if (k == 0x3A) { caps = !caps; return; }
  if (k >= 64) return;
  int c = shift ? ks[k] : km[k];
  if (!c) return;
  if (caps && c >= 'a' && c <= 'z') c -= 32; else if (caps && c >= 'A' && c <= 'Z') c += 32;
  if (ctrl && (c | 32) >= 'a' && (c | 32) <= 'z') c = (c | 32) - 'a' + 1;
  kpush(c);
}
/* Wait for a key. The task sleeps (state T_KEY) until the keyboard interrupt wakes it. */
int kbd_getc(void) {
  for (;;) {
    u32 f = irq_save();
    if (khead != ktail) { int c = kbuf[ktail]; ktail = (ktail + 1) % 64; irq_restore(f); return c; }
    tasks[cur].state = T_KEY;
    irq_restore(f);
    yield();
  }
}

/* ---- exceptions ---- */
static const char *exn[32] = { "Divide by zero", "Debug", "Non-maskable interrupt", "Breakpoint", "Overflow",
  "Bound range exceeded", "Invalid opcode", "No coprocessor", "Double fault", "Coprocessor segment overrun",
  "Invalid TSS", "Segment not present", "Stack-segment fault", "General protection fault", "Page fault", "Reserved",
  "x87 floating-point error", "Alignment check", "Machine check", "SIMD floating-point error", "Virtualization",
  "Control protection", "Reserved", "Reserved", "Reserved", "Reserved", "Reserved", "Reserved", "Hypervisor injection",
  "VMM communication", "Security", "Reserved" };

void panic(const char *what, struct regs *r) {
  __asm__ volatile("cli");
  con_panic();
  kprintf("\n  KERNEL PANIC\n\n  %s\n\n", what);
  if (r) {
    kprintf("  Task      %s (pid %d)\n", tasks[cur].name, tasks[cur].id);
    kprintf("  EIP %08x   CS %04x   EFLAGS %08x   error %08x\n", r->eip, r->cs, r->eflags, r->err);
    kprintf("  EAX %08x   EBX %08x   ECX %08x   EDX %08x\n", r->eax, r->ebx, r->ecx, r->edx);
    kprintf("  ESI %08x   EDI %08x   EBP %08x   ESP %08x\n", r->esi, r->edi, r->ebp, (u32)r + sizeof *r);
  }
  kprintf("\n  The kernel stopped to protect your data. Press any key to restart.\n");
  while (inb(0x64) & 1) inb(0x60);
  for (;;) if ((inb(0x64) & 1) && !(inb(0x60) & 0x80)) reboot();
}
static void exception(struct regs *r) {
  char m[200];
  if (r->int_no == 14) {
    u32 cr2; __asm__ volatile("mov %%cr2,%0" : "=r"(cr2));
    snprintf(m, sizeof m, "Page fault: %s address %08x, which is not mapped%s.", r->err & 2 ? "wrote to" : "read from",
             cr2, cr2 < 4096 ? " (a null pointer: page 0 is left unmapped to catch these)" : "");
  } else snprintf(m, sizeof m, "%s (CPU exception %d).", exn[r->int_no], r->int_no);
  panic(m, r);
}

/* Every interrupt arrives here. The return value is the stack to resume, so the timer and
   yield() can hand the CPU to another task. */
struct regs *isr_handler(struct regs *r) {
  if (r->int_no < 32) exception(r);
  if (r->int_no == 0x81) return schedule(r);
  if (r->int_no >= 32 && r->int_no < 48) {
    int irq = r->int_no - 32;
    if (irq == 1) kbd_irq();
    if (irq >= 8) outb(0xA0, 0x20);
    outb(0x20, 0x20);
    if (irq == 0) { ticks++; tasks[cur].ticks++; return schedule(r); }
  }
  return r;
}

void cpu_init(void) {
  gdt[1] = (struct gdte){ 0xFFFF, 0, 0, 0x9A, 0xCF, 0 };       /* code: base 0, limit 4 GB, ring 0 */
  gdt[2] = (struct gdte){ 0xFFFF, 0, 0, 0x92, 0xCF, 0 };       /* data */
  gdtp.limit = sizeof gdt - 1; gdtp.base = (u32)gdt;
  gdt_flush(&gdtp);

  for (int i = 0; i < 48; i++) iset(i, isr_table[i]);
  iset(0x81, isr_yield);
  idtp.limit = sizeof idt - 1; idtp.base = (u32)idt;
  __asm__ volatile("lidt %0" ::"m"(idtp));

  /* 8259 PIC: move IRQ 0-15 to vectors 32-47 (0-31 belong to CPU exceptions), allow timer + keyboard */
  outb(0x20, 0x11); outb(0xA0, 0x11); outb(0x21, 0x20); outb(0xA1, 0x28);
  outb(0x21, 4); outb(0xA1, 2); outb(0x21, 1); outb(0xA1, 1);
  outb(0x21, 0xFC); outb(0xA1, 0xFF);

  /* 8253 PIT channel 0: 1193182 Hz / 11932 = 100 interrupts a second */
  u32 div = 1193182 / HZ;
  outb(0x43, 0x36); outb(0x40, div & 0xFF); outb(0x40, div >> 8);

  while (inb(0x64) & 1) inb(0x60);                              /* empty the keyboard controller */
}

void reboot(void) {
  __asm__ volatile("cli");
  for (int i = 0; i < 100000 && (inb(0x64) & 2); i++);
  outb(0x64, 0xFE);                                             /* pulse the CPU reset line */
  outb(0xCF9, 0x02); outb(0xCF9, 0x06);                         /* PCI reset */
  static struct { u16 l; u32 b; } __attribute__((packed)) none;
  __asm__ volatile("lidt %0; int3" ::"m"(none));                /* last resort: triple fault */
  for (;;) __asm__ volatile("hlt");
}
void poweroff(void) {
  outw(0x604, 0x2000); outw(0xB004, 0x2000); outw(0x4004, 0x3400);   /* QEMU, Bochs, VirtualBox */
}

static u8 cmos(u8 r) { outb(0x70, r); return inb(0x71); }
void rtc_time(int *h, int *m, int *s) {
  while (cmos(0x0A) & 0x80);
  u8 S = cmos(0), M = cmos(2), Hr = cmos(4), B = cmos(0x0B);
  int pm = Hr & 0x80; Hr &= 0x7F;
  if (!(B & 4)) { S = (S >> 4) * 10 + (S & 15); M = (M >> 4) * 10 + (M & 15); Hr = (Hr >> 4) * 10 + (Hr & 15); }
  if (!(B & 2)) { Hr %= 12; if (pm) Hr += 12; }
  *h = Hr; *m = M; *s = S;
}
static void cpuid(u32 l, u32 *r) { __asm__ volatile("cpuid" : "=a"(r[0]), "=b"(r[1]), "=c"(r[2]), "=d"(r[3]) : "a"(l), "c"(0)); }
void cpu_name(char *vendor, char *brand) {
  u32 r[4]; cpuid(0, r);
  memcpy(vendor, &r[1], 4); memcpy(vendor + 4, &r[3], 4); memcpy(vendor + 8, &r[2], 4); vendor[12] = 0;
  brand[0] = 0; cpuid(0x80000000, r);
  if (r[0] >= 0x80000004) { for (u32 i = 0; i < 3; i++) { cpuid(0x80000002 + i, r); memcpy(brand + i * 16, r, 16); } brand[48] = 0; }
  while (*brand == ' ') memmove(brand, brand + 1, strlen(brand));
}
