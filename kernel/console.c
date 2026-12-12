/* Halo Mini Kernel: console. Draws an 8x16 font straight into the boot loader's framebuffer
   (or writes VGA text cells when the machine only gives text mode). */
#include "kernel.h"
#include "font.h"

static u8 *fb; static u32 pitch, W, H, bypp; static int text;
static u8 rp = 16, gp = 8, bp = 0;
static int cols = 80, rows = 25, top, cx, cy;
static u32 fgc = C_TEXT, bgc = C_BG;

int con_cols(void) { return cols; }
int con_rows(void) { return rows; }
int con_textmode(void) { return text; }
u32 con_width(void) { return W; }
u32 con_height(void) { return H; }

static u32 px(u32 c) {
  if (rp == 16 && gp == 8 && bp == 0) return c;
  return (((c >> 16) & 255) << rp) | (((c >> 8) & 255) << gp) | ((c & 255) << bp);
}
static u8 vga(u32 c) {                          /* nearest of the 16 VGA colours */
  u8 r = c >> 16, g = c >> 8, b = c, v = 0;
  if (b > 0x70) v |= 1;
  if (g > 0x70) v |= 2;
  if (r > 0x70) v |= 4;
  if (r > 0xC0 || g > 0xC0 || b > 0xC0) v |= 8;
  return v;
}
static void fillpx(u32 x, u32 y, u32 w, u32 h, u32 c) {
  u32 v = px(c);
  for (u32 j = 0; j < h; j++) {
    u8 *l = fb + (y + j) * pitch + x * bypp;
    if (bypp == 4) { u32 *q = (u32 *)l; for (u32 i = 0; i < w; i++) q[i] = v; }
    else for (u32 i = 0; i < w; i++) { l[i * 3] = v; l[i * 3 + 1] = v >> 8; l[i * 3 + 2] = v >> 16; }
  }
}
static void glyph(int c, int r, u8 ch, u32 f, u32 b) {
  if (c < 0 || r < 0 || c >= cols || r >= rows) return;
  if (text) { ((volatile u16 *)fb)[r * cols + c] = ch | (u16)((vga(f) | (vga(b) & 7) << 4) << 8); return; }
  const u8 *g = font8x16[(ch >= 32 && ch < 127) ? ch - 32 : 0];
  u32 F = px(f), B = px(b);
  for (int y = 0; y < 16; y++) {
    u8 bits = g[y], *l = fb + (r * 16 + y) * pitch + c * 8 * bypp;
    if (bypp == 4) { u32 *q = (u32 *)l; for (int x = 0; x < 8; x++) q[x] = (bits & (0x80 >> x)) ? F : B; }
    else for (int x = 0; x < 8; x++) { u32 v = (bits & (0x80 >> x)) ? F : B; l[x * 3] = v; l[x * 3 + 1] = v >> 8; l[x * 3 + 2] = v >> 16; }
  }
}

void con_init(u32 addr, u32 p, u32 w, u32 h, u32 bpp, int t, u8 r, u8 g, u8 b) {
  fb = (u8 *)addr; pitch = p; W = w; H = h; bypp = bpp / 8; text = t; rp = r; gp = g; bp = b;
  if (text) { cols = w; rows = h; } else { cols = w / 8; rows = h / 16; }
  top = cx = cy = 0;
  for (int y = 0; y < rows; y++) con_fill(0, y, cols, C_BG);
}
void con_at(int col, int row, const char *s, u32 f, u32 b) { while (*s) glyph(col++, row, (u8)*s++, f, b); }
void con_fill(int col, int row, int n, u32 b) { while (n-- > 0) glyph(col++, row, ' ', b, b); }
void con_bar(int col, int row, int n, int pct, u32 color) {
  int full = n * pct / 100;
  if (text) { for (int i = 0; i < n; i++) glyph(col + i, row, i < full ? '#' : '.', i < full ? color : C_DIM, C_PANEL); return; }
  fillpx(col * 8, row * 16, n * 8, 16, C_PANEL);
  fillpx(col * 8, row * 16 + 6, n * 8, 5, 0x2B313D);
  if (full) fillpx(col * 8, row * 16 + 6, n * 8 * pct / 100, 5, color);
}
void con_line(int row) {
  if (text) { for (int i = 0; i < cols; i++) glyph(i, row, '-', 0x404858, C_BG); return; }
  fillpx(0, row * 16, W, 16, C_BG); fillpx(0, row * 16 + 7, W, 1, 0x2B313D);
}
void con_region(int t) { top = t; cx = 0; cy = t; }
void con_clear(void) { for (int y = top; y < rows; y++) con_fill(0, y, cols, bgc); cx = 0; cy = top; }
void con_fg(u32 c) { fgc = c; }
void con_cursor(int on) {
  if (text) { glyph(cx, cy, on ? '_' : ' ', C_ACCENT, bgc); return; }
  glyph(cx, cy, ' ', fgc, bgc);
  if (on) fillpx(cx * 8, cy * 16 + 13, 8, 2, C_ACCENT);
}
void con_panic(void) { bgc = 0x8F1D1D; fgc = 0xFFFFFF; top = 0; con_clear(); }

static void scroll(void) {
  if (text) {
    u16 *v = (u16 *)fb;
    memmove(v + top * cols, v + (top + 1) * cols, (rows - top - 1) * cols * 2);
    con_fill(0, rows - 1, cols, bgc);
  } else {
    memmove(fb + top * 16 * pitch, fb + (top + 1) * 16 * pitch, (rows - top - 1) * 16 * pitch);
    fillpx(0, (rows - 1) * 16, W, 16, bgc);
  }
}
static void newline(void) { cx = 0; if (++cy >= rows) { scroll(); cy = rows - 1; } }
void kputc(char ch) {
  if (ch == '\n') { newline(); return; }
  if (ch == '\b') { if (cx > 0) cx--; else if (cy > top) { cy--; cx = cols - 1; } glyph(cx, cy, ' ', fgc, bgc); return; }
  if (ch == '\t') { do kputc(' '); while (cx % 4); return; }
  glyph(cx, cy, (u8)ch, fgc, bgc);
  if (++cx >= cols) newline();
}
void kputs(const char *s) { while (*s) kputc(*s++); }
void kprintf(const char *f, ...) { char b[512]; va_list ap; va_start(ap, f); vsnprintf(b, sizeof b, f, ap); va_end(ap); kputs(b); }
