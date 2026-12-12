/* Halo Mini Kernel: the few C library functions a kernel needs (there is no libc here). */
#include "kernel.h"

void *memset(void *d, int c, u32 n) { u8 *p = d; while (n--) *p++ = (u8)c; return d; }
void *memcpy(void *d, const void *s, u32 n) { return memmove(d, s, n); }
void *memmove(void *d, const void *s, u32 n) {
  u8 *a = d; const u8 *b = s;
  if (a == b || !n) return d;
  if (a < b) {
    if (!(((u32)a | (u32)b | n) & 3)) { u32 *x = (u32 *)a; const u32 *y = (const u32 *)b; for (n >>= 2; n--;) *x++ = *y++; }
    else while (n--) *a++ = *b++;
  } else {
    if (!(((u32)a | (u32)b | n) & 3)) { u32 *x = (u32 *)(a + n); const u32 *y = (const u32 *)(b + n); for (n >>= 2; n--;) *--x = *--y; }
    else { a += n; b += n; while (n--) *--a = *--b; }
  }
  return d;
}
u32 strlen(const char *s) { u32 n = 0; while (s[n]) n++; return n; }
int strcmp(const char *a, const char *b) { while (*a && *a == *b) a++, b++; return (u8)*a - (u8)*b; }
int strncmp(const char *a, const char *b, u32 n) { while (n && *a && *a == *b) a++, b++, n--; return n ? (u8)*a - (u8)*b : 0; }
void strlcpy(char *d, const char *s, u32 n) { u32 i = 0; for (; s[i] && i + 1 < n; i++) d[i] = s[i]; if (n) d[i] = 0; }
int atoi(const char *s) { int v = 0, neg = *s == '-'; if (neg) s++; while (*s >= '0' && *s <= '9') v = v * 10 + *s++ - '0'; return neg ? -v : v; }

static int utoa(char *t, u32 v, u32 base) {
  char r[12]; int n = 0;
  do { r[n++] = "0123456789abcdef"[v % base]; v /= base; } while (v);
  for (int i = 0; i < n; i++) t[i] = r[n - 1 - i];
  return n;
}

/* printf subset: %d %u %x %s %c %%, with width, '-' (left) and '0' (zero pad). */
int vsnprintf(char *buf, u32 n, const char *f, va_list ap) {
  u32 o = 0;
#define PUT(c) do { if (o + 1 < n) buf[o] = (c); o++; } while (0)
  for (; *f; f++) {
    if (*f != '%') { PUT(*f); continue; }
    f++;
    int left = 0, zero = 0, w = 0, len = 0;
    if (*f == '-') { left = 1; f++; }
    if (*f == '0') { zero = 1; f++; }
    while (*f >= '0' && *f <= '9') w = w * 10 + *f++ - '0';
    char tmp[16]; const char *s = tmp;
    switch (*f) {
    case 'd': { int v = va_arg(ap, int); u32 u = v < 0 ? -(u32)v : (u32)v; if (v < 0) tmp[len++] = '-'; len += utoa(tmp + len, u, 10); break; }
    case 'u': len = utoa(tmp, va_arg(ap, u32), 10); break;
    case 'x': len = utoa(tmp, va_arg(ap, u32), 16); break;
    case 's': s = va_arg(ap, const char *); if (!s) s = "(null)"; len = strlen(s); break;
    case 'c': tmp[0] = (char)va_arg(ap, int); len = 1; break;
    case 0: f--; /* fall through */
    default: tmp[0] = '%'; len = 1; break;
    }
    int pad = w > len ? w - len : 0;
    if (!left) while (pad--) PUT(zero ? '0' : ' ');
    for (int i = 0; i < len; i++) PUT(s[i]);
    if (left) while (pad--) PUT(' ');
  }
  if (n) buf[o < n ? o : n - 1] = 0;
  return o;
#undef PUT
}
int snprintf(char *buf, u32 n, const char *f, ...) { va_list ap; va_start(ap, f); int r = vsnprintf(buf, n, f, ap); va_end(ap); return r; }
