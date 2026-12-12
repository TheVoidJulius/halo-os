/* Halo Mini Kernel: tasks. Every task is a kernel thread with its own stack. The timer
   interrupt (100 Hz) saves the running task and resumes the next ready one: round robin,
   10 ms per turn. Task 0 is the shell, task 1 is idle (runs only when nothing else can). */
#include "kernel.h"

struct task tasks[MAXT];
int cur;
static int next_id = 1;
#define IDLE 1

static void idle(void *arg) { (void)arg; for (;;) __asm__ volatile("sti; hlt"); }

void tasks_init(void) {
  tasks[0] = (struct task){ .id = 0, .state = T_READY, .row = -1, .name = "shell" };
  cur = 0;
  next_id = 1;
  task_create("idle", idle, NULL);
}

/* Free the stacks of tasks that have ended. */
void task_reap(void) {
  u32 f = irq_save();
  for (int i = 2; i < MAXT; i++)
    if (tasks[i].state == T_DEAD && i != cur) { kfree(tasks[i].stack); tasks[i].state = T_FREE; }
  irq_restore(f);
}

/* Build a stack that looks as if the task had just been interrupted at the first line of fn:
   the scheduler can then start it exactly like it resumes any other task. */
int task_create(const char *name, void (*fn)(void *), void *arg) {
  task_reap();
  u32 f = irq_save();
  int i = 1;
  while (i < MAXT && tasks[i].state != T_FREE) i++;
  if (i == MAXT) { irq_restore(f); return -1; }
  void *stack = kmalloc(STACK);
  if (!stack) { irq_restore(f); return -1; }
  u32 *sp = (u32 *)((u8 *)stack + STACK);
  *--sp = (u32)arg;                       /* fn's argument */
  *--sp = (u32)task_exit;                 /* where fn returns to */
  *--sp = 0x202;                          /* EFLAGS: interrupts on */
  *--sp = 0x08;                           /* CS */
  *--sp = (u32)fn;                        /* EIP */
  *--sp = 0; *--sp = 0;                   /* error code, vector */
  for (int k = 0; k < 8; k++) *--sp = 0;  /* EAX ... EDI (pusha) */
  for (int k = 0; k < 4; k++) *--sp = 0x10; /* DS ES FS GS */
  struct task *t = &tasks[i];
  *t = (struct task){ .id = next_id++, .state = T_READY, .row = -1, .esp = (u32)sp, .stack = stack };
  strlcpy(t->name, name, sizeof t->name);
  irq_restore(f);
  return t->id;
}

struct regs *schedule(struct regs *r) {
  tasks[cur].esp = (u32)r;
  for (int i = 0; i < MAXT; i++)
    if (tasks[i].state == T_SLEEP && (int)(ticks - tasks[i].wake) >= 0) tasks[i].state = T_READY;
  int next = IDLE;
  for (int k = 1; k <= MAXT; k++) {
    int i = (cur + k) % MAXT;
    if (i != IDLE && tasks[i].state == T_READY) { next = i; break; }
  }
  cur = next;
  return (struct regs *)tasks[cur].esp;
}

void yield(void) { __asm__ volatile("int $0x81"); }
void sleep_ms(u32 ms) {
  u32 f = irq_save();
  tasks[cur].wake = ticks + (ms * HZ + 999) / 1000;
  tasks[cur].state = T_SLEEP;
  irq_restore(f);
  yield();
}
void task_exit(void) {
  __asm__ volatile("cli");
  tasks[cur].state = T_DEAD;
  yield();
  for (;;);
}
int task_kill(int id) {
  for (int i = 2; i < MAXT; i++)
    if (tasks[i].id == id && tasks[i].state != T_FREE && tasks[i].state != T_DEAD) {
      tasks[i].state = T_DEAD;
      return i;
    }
  return -1;
}
void wake_key_waiters(void) { for (int i = 0; i < MAXT; i++) if (tasks[i].state == T_KEY) tasks[i].state = T_READY; }
