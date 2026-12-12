/* Halo Mini Kernel: the shell, the status bar, demo tasks and a small in-memory file store. */
#include "kernel.h"

#define PANEL_FIRST 1
#define PANEL_LAST 4

/* ---- panel rows (1-4) where background tasks draw themselves ---- */
static int claim_row(void) {
  u32 f = irq_save();
  for (int r = PANEL_FIRST; r <= PANEL_LAST; r++) {
    int taken = 0;
    for (int i = 0; i < MAXT; i++) if (tasks[i].row == r && (tasks[i].state != T_FREE && tasks[i].state != T_DEAD)) taken = 1;
    if (!taken) { tasks[cur].row = r; irq_restore(f); con_fill(0, r, con_cols(), C_PANEL); return r; }
  }
  irq_restore(f); return -1;
}
static int live(int i) { return tasks[i].state != T_FREE && tasks[i].state != T_DEAD; }

static const u32 colors[] = { C_ACCENT, C_BLUE, C_OK, C_WARN };
static void worker(void *arg) {
  int delay = (int)arg, row = claim_row(), p = 0, barw = con_cols() >= 100 ? 50 : 28;
  if (row < 0) return;
  u32 col = colors[row % 4]; char b[80];
  snprintf(b, sizeof b, "%-9s pid %-3d", tasks[cur].name, tasks[cur].id);
  con_at(2, row, b, C_TEXT, C_PANEL);
  for (;;) {
    con_bar(20, row, barw, p, col);
    snprintf(b, sizeof b, "%3d%%   sleeps %d ms a step ", p, delay);
    con_at(22 + barw, row, b, C_DIM, C_PANEL);
    p = p >= 100 ? 0 : p + 1;
    sleep_ms(delay);
  }
}
static void primes(void *arg) {
  (void)arg;
  int row = claim_row(); u32 found = 0, last = 0; char b[120];
  for (u32 n = 2;; n++) {
    int prime = 1;
    for (u32 d = 2; d * d <= n; d++) if (n % d == 0) { prime = 0; break; }
    if (prime) { found++; last = n; }
    if (row >= 0 && !(n & 4095)) {
      snprintf(b, sizeof b, "%-9s pid %-3d %u primes found, largest %u  (never sleeps: the timer takes the CPU back)",
               tasks[cur].name, tasks[cur].id, found, last);
      con_at(2, row, b, C_TEXT, C_PANEL);
    }
  }
}

/* ---- status bar and CPU accounting, once a second ---- */
void status_task(void *arg) {
  (void)arg;
  int mask_drawn = -1; char b[160];
  for (;;) {
    task_reap();
    int n = 0, mask = 0;
    u32 f = irq_save();
    for (int i = 0; i < MAXT; i++) {
      if (tasks[i].state == T_FREE) continue;
      u32 d = tasks[i].ticks - tasks[i].last; tasks[i].last = tasks[i].ticks;
      tasks[i].pct = d > 100 ? 100 : d;
      if (live(i)) { n++; if (tasks[i].row > 0) mask |= 1 << tasks[i].row; }
    }
    irq_restore(f);
    struct mstat s; mm_stat(&s);
    int hh, mm, ss; rtc_time(&hh, &mm, &ss);
    u32 up = ticks / HZ;
    int len = snprintf(b, sizeof b, "up %02u:%02u:%02u    %d tasks    %u MB free    clock %02d:%02d:%02d ",
                       up / 3600, up / 60 % 60, up % 60, n, s.free_kb / 1024, hh, mm, ss);
    con_at(con_cols() - len, 0, b, 0x1A0E08, C_ACCENT);
    if (mask != mask_drawn) {
      for (int r = PANEL_FIRST; r <= PANEL_LAST; r++) if (!(mask & 1 << r)) con_fill(0, r, con_cols(), C_PANEL);
      if (!mask) con_at(2, PANEL_FIRST, "Background tasks draw here. Try: demo, primes, ps", C_DIM, C_PANEL);
      mask_drawn = mask;
    }
    sleep_ms(1000);
  }
}

/* ---- files kept in memory ---- */
struct file { char name[24]; char *data; u32 len; };
static struct file files[16];
static struct file *find(const char *name) { for (int i = 0; i < 16; i++) if (files[i].data && !strcmp(files[i].name, name)) return &files[i]; return NULL; }
static int fs_write(const char *name, const char *text) {
  struct file *f = find(name);
  if (!f) for (int i = 0; i < 16 && !f; i++) if (!files[i].data) f = &files[i];
  if (!f) return -1;
  u32 n = strlen(text);
  char *d = kmalloc(n + 1);
  if (!d) return -1;
  memcpy(d, text, n + 1);
  kfree(f->data);
  strlcpy(f->name, name, sizeof f->name); f->data = d; f->len = n;
  return 0;
}

/* ---- commands ---- */
static void help(void) {
  static const char *h[][2] = {
    { "help", "this list" }, { "about", "what this kernel is" }, { "clear", "clear the screen" },
    { "ps", "list tasks and their CPU use" }, { "demo", "start three tasks that share the CPU" },
    { "primes", "start a task that never sleeps" }, { "kill <pid>", "stop a task" },
    { "mem", "memory map, free memory and the heap" }, { "cpu", "processor name" },
    { "uptime, date", "time since boot, clock time" }, { "ls, cat <file>", "list files, show one (kept in memory)" },
    { "write <file> <text>", "create a file" }, { "rm <file>", "delete a file" }, { "echo <text>", "print text" },
    { "crash", "use a null pointer (shows the page fault screen)" }, { "divzero", "divide by zero (CPU exception)" },
    { "reboot", "restart; pick Halo OS in the boot menu to go back" }, { "halt", "turn the computer off" } };
  for (u32 i = 0; i < sizeof h / sizeof h[0]; i++) { con_fg(C_BLUE); kprintf("  %-22s", h[i][0]); con_fg(C_TEXT); kprintf("%s\n", h[i][1]); }
}
static void about(void) {
  kputs("Halo Mini Kernel " VERSION " is a small operating system kernel written from scratch for\n"
        "Halo OS, to show how an OS works underneath. It uses no code from Linux.\n\n");
  con_fg(C_DIM);
  kputs("  boot       GRUB loads it with Multiboot2 in 32-bit protected mode (BIOS or UEFI)\n"
        "  cpu        its own GDT, IDT, exception handlers and interrupt stubs\n"
        "  devices    8259 interrupt controller, 8253 timer, PS/2 keyboard, CMOS clock, framebuffer\n"
        "  memory     bitmap of 4 KB frames, paging with a null-pointer guard, a first-fit heap\n"
        "  tasks      kernel threads, preemptive round-robin scheduler, sleep, kill\n"
        "  shell      line editing, history (up/down arrows), an in-memory file store\n");
  con_fg(C_TEXT);
}
static const char *state_name(int s) { return s == T_READY ? "ready" : s == T_SLEEP ? "sleeping" : s == T_KEY ? "waiting for key" : s == T_DEAD ? "ended" : "-"; }
static void ps(void) {
  con_fg(C_DIM); kprintf("  %-5s %-10s %-17s %5s  %s\n", "PID", "NAME", "STATE", "CPU", "STACK"); con_fg(C_TEXT);
  for (int i = 0; i < MAXT; i++) {
    if (!live(i)) continue;
    const char *st = i == cur ? "running" : state_name(tasks[i].state);
    kprintf("  %-5d %-10s %-17s %4u%%  %s\n", tasks[i].id, tasks[i].name, st, tasks[i].pct, i == 0 ? "boot stack" : "8 KB");
  }
  con_fg(C_DIM); kputs("  CPU is the share of the last second. idle runs only when no other task can.\n"); con_fg(C_TEXT);
}
static void region(u64 base, u64 len, u32 type) {
  static const char *t[] = { "?", "usable", "reserved", "ACPI tables", "ACPI NVS", "bad memory" };
  u32 kb = len >> 10 > 0xFFFFFFFFull ? 0xFFFFFFFF : (u32)(len >> 10);
  if ((u32)(base >> 32)) kprintf("  %x%08x", (u32)(base >> 32), (u32)base); else kprintf("  %08x", (u32)base);
  if (kb >= 10240) kprintf("  %8u MB  ", kb / 1024); else kprintf("  %8u KB  ", kb);
  con_fg(type == 1 ? C_OK : C_DIM); kprintf("%s\n", type <= 5 ? t[type] : "other"); con_fg(C_TEXT);
}
static void mem(void) {
  con_fg(C_DIM); kputs("  Memory map from the boot loader:\n"); con_fg(C_TEXT);
  mm_map(region);
  struct mstat s; mm_stat(&s);
  kprintf("\n  Usable RAM     %u MB (%u frames of 4 KB)\n", s.usable_kb / 1024, s.usable_kb / 4);
  kprintf("  Free           %u MB\n", s.free_kb / 1024);
  kprintf("  Kernel         %u KB at 1 MB\n", s.kernel_kb);
  kprintf("  Heap           %u KB used in %u blocks, of %u KB\n", s.heap_used / 1024 + (s.heap_used % 1024 != 0), s.heap_blocks, s.heap_kb);
  kputs("  Paging         on; addresses map to themselves, page 0 is unmapped\n");
}
static void kill_cmd(const char *a) {
  int id = atoi(a);
  if (!*a) { kputs("Usage: kill <pid>   (see ps)\n"); return; }
  if (id == 0 || id == 1) { kputs("The shell and idle tasks cannot be stopped.\n"); return; }
  for (int i = 0; i < MAXT; i++) if (tasks[i].id == id && live(i) && !strcmp(tasks[i].name, "status")) { kputs("The status task keeps the clock running; it stays.\n"); return; }
  if (task_kill(id) < 0) kprintf("No task with pid %d.\n", id); else kprintf("Stopped task %d.\n", id);
}
static void spawn(const char *name, void (*fn)(void *), void *arg) {
  int id = task_create(name, fn, arg);
  if (id < 0) kputs("No room for another task: stop one with kill.\n"); else kprintf("Started %s, pid %d.\n", name, id);
}
static void demo(void) {
  int freerows = 0;
  for (int r = PANEL_FIRST; r <= PANEL_LAST; r++) { int t = 0; for (int i = 0; i < MAXT; i++) if (live(i) && tasks[i].row == r) t = 1; freerows += !t; }
  if (freerows < 3) { kputs("The panel is full: stop a task first (ps, then kill <pid>).\n"); return; }
  spawn("worker-a", worker, (void *)20); spawn("worker-b", worker, (void *)50); spawn("worker-c", worker, (void *)120);
  con_fg(C_DIM); kputs("Three tasks now share the CPU with this shell. Type ps to see them.\n"); con_fg(C_TEXT);
}
static volatile u32 zero;

static void run(char *line) {
  char *argv[8]; int argc = 0;
  for (char *p = line; *p && argc < 8;) {
    while (*p == ' ') *p++ = 0;
    if (!*p) break;
    argv[argc++] = p;
    while (*p && *p != ' ') p++;
  }
  if (!argc) return;
  const char *c = argv[0], *a1 = argc > 1 ? argv[1] : "";
  if (!strcmp(c, "help")) help();
  else if (!strcmp(c, "about")) about();
  else if (!strcmp(c, "clear")) con_clear();
  else if (!strcmp(c, "ps")) ps();
  else if (!strcmp(c, "demo")) demo();
  else if (!strcmp(c, "primes")) spawn("primes", primes, NULL);
  else if (!strcmp(c, "kill")) kill_cmd(a1);
  else if (!strcmp(c, "mem")) mem();
  else if (!strcmp(c, "cpu")) { char v[13], b[49]; cpu_name(v, b); kprintf("%s\n%s\n", b[0] ? b : "(no brand string)", v); }
  else if (!strcmp(c, "uptime")) { u32 s = ticks / HZ; kprintf("Up %u h %u min %u s (%u timer ticks).\n", s / 3600, s / 60 % 60, s % 60, ticks); }
  else if (!strcmp(c, "date")) { int h, m, s; rtc_time(&h, &m, &s); kprintf("%02d:%02d:%02d by the computer's clock chip.\n", h, m, s); }
  else if (!strcmp(c, "echo")) { for (int i = 1; i < argc; i++) kprintf("%s%s", argv[i], i + 1 < argc ? " " : ""); kputc('\n'); }
  else if (!strcmp(c, "ls")) {
    int n = 0;
    for (int i = 0; i < 16; i++) if (files[i].data) { kprintf("  %-24s %u bytes\n", files[i].name, files[i].len); n++; }
    if (!n) kputs("No files.\n");
  } else if (!strcmp(c, "cat")) {
    struct file *f = find(a1);
    if (f) { kputs(f->data); if (f->len && f->data[f->len - 1] != '\n') kputc('\n'); } else kprintf("No file called '%s'.\n", a1);
  } else if (!strcmp(c, "write")) {
    if (argc < 3) { kputs("Usage: write <file> <text>\n"); return; }
    char text[256] = ""; u32 o = 0;
    for (int i = 2; i < argc && o < 250; i++) { if (i > 2) text[o++] = ' '; strlcpy(text + o, argv[i], sizeof text - o); o = strlen(text); }
    kputs(fs_write(a1, text) ? "No room for another file.\n" : "Saved (in memory: files are gone after a restart).\n");
  } else if (!strcmp(c, "rm")) {
    struct file *f = find(a1);
    if (f) { kfree(f->data); f->data = NULL; kputs("Deleted.\n"); } else kprintf("No file called '%s'.\n", a1);
  } else if (!strcmp(c, "crash")) { kputs("Reading address 0...\n"); (void)*(volatile u32 *)zero; }
  else if (!strcmp(c, "divzero")) { kputs("Dividing by zero...\n"); kprintf("%u\n", 1 / zero); }
  else if (!strcmp(c, "reboot")) reboot();
  else if (!strcmp(c, "halt")) {
    poweroff();
    __asm__ volatile("cli"); con_fg(C_OK); kputs("It is now safe to turn off the computer.\n");
    for (;;) __asm__ volatile("hlt");
  } else { kprintf("Unknown command '%s'. ", c); kputs("Type help for the list.\n"); }
}

/* ---- line editing with history ---- */
static char hist[8][128]; static int nhist;
static int readline(char *buf, int max) {
  int len = 0, h = nhist;
  for (;;) {
    con_cursor(1);
    int c = kbd_getc();
    con_cursor(0);
    if (c == '\n') { kputc('\n'); buf[len] = 0; break; }
    if (c == '\b') { if (len) { len--; kputc('\b'); } continue; }
    if (c == 3) { kputs("^C\n"); len = 0; buf[0] = 0; break; }
    if (c == K_UP || c == K_DOWN) {
      int nh = c == K_UP ? h - 1 : h + 1;
      if (nh < 0 || nh > nhist || nh < nhist - 8) continue;
      h = nh;
      while (len) { len--; kputc('\b'); }
      if (h < nhist) { strlcpy(buf, hist[h % 8], max); len = strlen(buf); kputs(buf); }
      continue;
    }
    if (c >= 32 && c < 127 && len < max - 1) { buf[len++] = (char)c; kputc((char)c); }
  }
  if (len && (!nhist || strcmp(hist[(nhist - 1) % 8], buf))) strlcpy(hist[nhist++ % 8], buf, 128);
  return len;
}

void shell(void) {
  fs_write("readme.txt", "This is the Halo Mini Kernel's file store. Files live in kernel memory (the heap)\n"
                         "and disappear on restart. Try: write notes.txt hello there, then cat notes.txt\n");
  fs_write("hello.txt", "Hello from a kernel that was written from scratch.\n");
  con_fg(C_TEXT); kputs("\nType "); con_fg(C_BLUE); kputs("help"); con_fg(C_TEXT); kputs(" to see the commands.\n\n");
  char line[128];
  for (;;) {
    con_fg(C_ACCENT); kputs("halo> "); con_fg(C_TEXT);
    readline(line, sizeof line);
    run(line);
  }
}
