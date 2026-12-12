/* Halo Mini Kernel: shared declarations. */
#pragma once
#include <stdarg.h>
typedef unsigned char u8; typedef unsigned short u16; typedef unsigned int u32; typedef unsigned long long u64;
#define NULL ((void *)0)
#define HZ 100                                  /* timer interrupts per second */
#define VERSION "0.1"

static inline void outb(u16 p, u8 v) { __asm__ volatile("outb %0,%1" ::"a"(v), "Nd"(p)); }
static inline u8 inb(u16 p) { u8 v; __asm__ volatile("inb %1,%0" : "=a"(v) : "Nd"(p)); return v; }
static inline void outw(u16 p, u16 v) { __asm__ volatile("outw %0,%1" ::"a"(v), "Nd"(p)); }
static inline u32 irq_save(void) { u32 f; __asm__ volatile("pushfl; popl %0; cli" : "=r"(f)::"memory"); return f; }
static inline void irq_restore(u32 f) { if (f & 0x200) __asm__ volatile("sti" ::: "memory"); }

/* The stack frame isr_common builds; order matches the pushes in boot.S. */
struct regs { u32 gs, fs, es, ds, edi, esi, ebp, esp, ebx, edx, ecx, eax, int_no, err, eip, cs, eflags; };

/* lib.c */
void *memset(void *d, int c, u32 n); void *memcpy(void *d, const void *s, u32 n); void *memmove(void *d, const void *s, u32 n);
u32 strlen(const char *s); int strcmp(const char *a, const char *b); int strncmp(const char *a, const char *b, u32 n);
void strlcpy(char *d, const char *s, u32 n); int atoi(const char *s);
int vsnprintf(char *buf, u32 n, const char *f, va_list ap); int snprintf(char *buf, u32 n, const char *f, ...);

/* console.c: text on a framebuffer (8x16 font) or on VGA text mode */
#define C_TEXT 0xE4E7EB
#define C_DIM 0x8A93A3
#define C_ACCENT 0xFF6A3D
#define C_OK 0x4ADE80
#define C_WARN 0xFBBF24
#define C_ERR 0xF87171
#define C_BLUE 0x60A5FA
#define C_BG 0x0E1116
#define C_PANEL 0x161A22
void con_init(u32 addr, u32 pitch, u32 w, u32 h, u32 bpp, int text, u8 rpos, u8 gpos, u8 bpos);
int con_cols(void); int con_rows(void); int con_textmode(void); u32 con_width(void); u32 con_height(void);
void con_at(int col, int row, const char *s, u32 fg, u32 bg);
void con_fill(int col, int row, int n, u32 bg);
void con_bar(int col, int row, int n, int pct, u32 color);
void con_line(int row);
void con_region(int top); void con_clear(void); void con_fg(u32 c); void con_cursor(int on);
void con_panic(void);
void kputc(char c); void kputs(const char *s); void kprintf(const char *f, ...);

/* cpu.c: GDT, IDT, PIC, timer, keyboard, exceptions */
void cpu_init(void);
extern volatile u32 ticks;
int kbd_getc(void);
#define K_UP 0x101
#define K_DOWN 0x102
#define K_LEFT 0x103
#define K_RIGHT 0x104
void reboot(void); void poweroff(void);
void panic(const char *what, struct regs *r);
void rtc_time(int *h, int *m, int *s);
void cpu_name(char *vendor, char *brand);

/* mm.c: physical frames, paging, heap */
void mm_init(u32 mbi);
u32 pmm_alloc(u32 frames); void pmm_free(u32 addr, u32 frames);
void *kmalloc(u32 n); void kfree(void *p);
struct mstat { u32 usable_kb, free_kb, heap_kb, heap_used, heap_blocks, kernel_kb; };
void mm_stat(struct mstat *s);
void mm_map(void (*cb)(u64 base, u64 len, u32 type));

/* task.c: kernel threads and a preemptive round-robin scheduler */
enum { T_FREE, T_READY, T_SLEEP, T_KEY, T_DEAD };
struct task { int id, state, row; char name[16]; u32 esp; void *stack; u32 wake, ticks, last, pct; };
#define MAXT 16
#define STACK 8192
extern struct task tasks[MAXT]; extern int cur;
void tasks_init(void);
int task_create(const char *name, void (*fn)(void *), void *arg);
struct regs *schedule(struct regs *r);
void yield(void); void sleep_ms(u32 ms); void task_exit(void); int task_kill(int id); void task_reap(void);
void wake_key_waiters(void);

/* shell.c */
void shell(void); void status_task(void *arg);
extern const char *boot_loader;
