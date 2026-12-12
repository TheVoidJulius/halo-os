/* Halo Mini Kernel: memory. A bitmap of 4 KB physical frames built from the boot loader's
   memory map, paging (identity mapped, page 0 left out to catch null pointers) and a heap. */
#include "kernel.h"

#define FRAMES (1024 * 1024)                    /* 4 GB / 4 KB */
static u32 bitmap[FRAMES / 32];                 /* 1 bit per frame: 1 = used */
static u32 nfree, nusable;
extern char kernel_start[], kernel_end[];

struct region { u64 base, len; u32 type; };
static struct region regions[32]; static int nregions;

static void mark(u32 f) { bitmap[f >> 5] |= 1u << (f & 31); }
static void unmark(u32 f) { bitmap[f >> 5] &= ~(1u << (f & 31)); }
static int used(u32 f) { return bitmap[f >> 5] >> (f & 31) & 1; }

static void reserve(u32 from, u32 to) {         /* byte range, rounded out to whole frames */
  for (u32 f = from >> 12; f < (to + 4095) >> 12 && f < FRAMES; f++) if (!used(f)) { mark(f); nfree--; }
}

/* Find n free frames in a row (first fit, above 1 MB). Returns the physical address or 0. */
u32 pmm_alloc(u32 n) {
  u32 f = irq_save(), run = 0;
  for (u32 i = 256; i < FRAMES; i++) {
    if (used(i)) { run = 0; continue; }
    if (++run == n) {
      u32 start = i - n + 1;
      for (u32 j = start; j <= i; j++) mark(j);
      nfree -= n; irq_restore(f); return start << 12;
    }
  }
  irq_restore(f); return 0;
}
void pmm_free(u32 addr, u32 n) {
  u32 f = irq_save();
  for (u32 i = addr >> 12; i < (addr >> 12) + n; i++) if (used(i)) { unmark(i); nfree++; }
  irq_restore(f);
}

/* ---- paging: one page directory; 4 MB pages for everything except the first 4 MB,
   which uses a page table of 4 KB pages so page 0 can stay unmapped ---- */
static u32 pd[1024] __attribute__((aligned(4096)));
static u32 pt0[1024] __attribute__((aligned(4096)));
static void paging_init(void) {
  for (u32 i = 0; i < 1024; i++) pt0[i] = (i << 12) | 3;       /* present + writable */
  pt0[0] = 0;                                                   /* page 0: not present */
  pd[0] = (u32)pt0 | 3;
  for (u32 i = 1; i < 1024; i++) pd[i] = (i << 22) | 0x83;      /* present + writable + 4 MB page */
  u32 cr4; __asm__ volatile("mov %%cr4,%0" : "=r"(cr4));
  __asm__ volatile("mov %0,%%cr4" ::"r"(cr4 | 0x10));            /* PSE: allow 4 MB pages */
  __asm__ volatile("mov %0,%%cr3" ::"r"(pd));
  u32 cr0; __asm__ volatile("mov %%cr0,%0" : "=r"(cr0));
  __asm__ volatile("mov %0,%%cr0" ::"r"(cr0 | 0x80000000));      /* PG: paging on */
}

/* ---- heap: a linked list of blocks, first fit, neighbours merged on free ---- */
struct blk { u32 size, free; struct blk *next; u32 magic; };
#define MAGIC 0x4841B10C
static struct blk *heap; static u32 heap_bytes;

void *kmalloc(u32 n) {
  n = (n + 15) & ~15u;
  u32 f = irq_save();
  for (struct blk *b = heap; b; b = b->next) {
    if (!b->free || b->size < n) continue;
    if (b->size >= n + sizeof(struct blk) + 32) {               /* split off the rest */
      struct blk *r = (struct blk *)((u8 *)(b + 1) + n);
      r->size = b->size - n - sizeof(struct blk); r->free = 1; r->next = b->next; r->magic = MAGIC;
      b->size = n; b->next = r;
    }
    b->free = 0; irq_restore(f); return b + 1;
  }
  irq_restore(f); return NULL;
}
void kfree(void *p) {
  if (!p) return;
  struct blk *b = (struct blk *)p - 1;
  if (b->magic != MAGIC) panic("kfree: heap block is damaged (bad magic number).", NULL);
  u32 f = irq_save();
  b->free = 1;
  for (struct blk *x = heap; x; x = x->next)
    while (x->free && x->next && x->next->free) { x->size += sizeof(struct blk) + x->next->size; x->next = x->next->next; }
  irq_restore(f);
}

struct tag { u32 type, size; };
void mm_init(u32 mbi) {
  memset(bitmap, 0xFF, sizeof bitmap);                         /* everything used until the map says otherwise */
  for (struct tag *t = (struct tag *)(mbi + 8); t->type; t = (struct tag *)((u8 *)t + ((t->size + 7) & ~7u))) {
    if (t->type != 6) continue;
    u32 esize = ((u32 *)t)[2];
    for (u8 *e = (u8 *)t + 16; e < (u8 *)t + t->size; e += esize) {
      struct region r = { *(u64 *)e, *(u64 *)(e + 8), *(u32 *)(e + 16) };
      if (nregions < 32) regions[nregions++] = r;
      if (r.type != 1) continue;
      for (u64 a = (r.base + 4095) & ~4095ull; a + 4096 <= r.base + r.len && a < 0x100000000ull; a += 4096) {
        unmark((u32)(a >> 12)); nfree++; nusable++;
      }
    }
  }
  reserve(0, 0x100000);                                         /* BIOS area, VGA memory */
  reserve((u32)kernel_start, (u32)kernel_end);                  /* the kernel itself */
  reserve(mbi, mbi + *(u32 *)mbi);                              /* boot information */
  paging_init();
  u32 frames = 1024;                                            /* 4 MB heap, smaller if memory is short */
  u32 a = 0;
  while (frames >= 16 && !(a = pmm_alloc(frames))) frames /= 2;
  if (!a) panic("Not enough memory for the kernel heap.", NULL);
  heap = (struct blk *)a; heap_bytes = frames * 4096;
  heap->size = heap_bytes - sizeof(struct blk); heap->free = 1; heap->next = NULL; heap->magic = MAGIC;
}

void mm_stat(struct mstat *s) {
  s->usable_kb = nusable * 4; s->free_kb = nfree * 4; s->heap_kb = heap_bytes / 1024;
  s->kernel_kb = ((u32)kernel_end - (u32)kernel_start) / 1024;
  s->heap_used = 0; s->heap_blocks = 0;
  u32 f = irq_save();
  for (struct blk *b = heap; b; b = b->next) if (!b->free) { s->heap_used += b->size + sizeof(struct blk); s->heap_blocks++; }
  irq_restore(f);
}
void mm_map(void (*cb)(u64, u64, u32)) { for (int i = 0; i < nregions; i++) cb(regions[i].base, regions[i].len, regions[i].type); }
