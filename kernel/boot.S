/* Halo Mini Kernel: entry point, Multiboot2 header and interrupt stubs (32-bit x86, GNU as). */
.set MB2_MAGIC, 0xE85250D6
.set MB2_LEN, mb_end - mb_start

.section .multiboot2, "a"
.align 8
mb_start:
  .long MB2_MAGIC, 0, MB2_LEN, -(MB2_MAGIC + MB2_LEN)
  .align 8                      /* ask for a 1024x768 32-bit framebuffer (optional: text mode works too) */
  .short 5, 1
  .long 20, 1024, 768, 32
  .align 8
  .short 0, 0                   /* end tag */
  .long 8
mb_end:

.section .text
.global _start
_start:
  cli
  mov $stack_top, %esp
  push $0                       /* no return address: marks the bottom of the stack */
  push %ebx                     /* physical address of the Multiboot2 information */
  push %eax                     /* magic value 0x36D76289 */
  call kmain
1: hlt
  jmp 1b

/* Load a new GDT and reload every segment register (far jump for CS). */
.global gdt_flush
gdt_flush:
  mov 4(%esp), %eax
  lgdt (%eax)
  mov $0x10, %ax
  mov %ax, %ds
  mov %ax, %es
  mov %ax, %fs
  mov %ax, %gs
  mov %ax, %ss
  ljmp $0x08, $2f
2: ret

/* Interrupt stubs: every one pushes the same frame (error code, vector) and jumps to isr_common. */
.macro ISR_NOERR n
isr\n: push $0
  push $\n
  jmp isr_common
.endm
.macro ISR_ERR n
isr\n: push $\n
  jmp isr_common
.endm
.irp n,0,1,2,3,4,5,6,7,9,15,16,18,19,20,22,23,24,25,26,27,28,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,129
ISR_NOERR \n
.endr
.irp n,8,10,11,12,13,14,17,21,29,30
ISR_ERR \n
.endr

/* Save the interrupted task, call the C handler, then resume whichever task it returns:
   returning a different stack pointer is how the scheduler switches tasks. */
isr_common:
  pusha
  push %ds
  push %es
  push %fs
  push %gs
  mov $0x10, %ax
  mov %ax, %ds
  mov %ax, %es
  cld
  push %esp
  call isr_handler
  mov %eax, %esp
  pop %gs
  pop %fs
  pop %es
  pop %ds
  popa
  add $8, %esp
  iret

.section .data
.global isr_table
isr_table:
.irp n,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47
  .long isr\n
.endr
.global isr_yield
isr_yield: .long isr129

.section .bss
.align 16
stack_bottom: .skip 16384
stack_top:

.section .note.GNU-stack, "", @progbits
