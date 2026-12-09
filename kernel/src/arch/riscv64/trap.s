# Trap entry/exit and kernel context switch.
#
# sscratch convention:
#   while in S-mode: sscratch = 0
#   while in U-mode: sscratch = &UserContext of the running process
# The first instruction swaps sp and sscratch; zero means the trap came from
# S-mode.
#
# Frame / UserContext layout, 8 bytes per slot:
#   0..31  x0..x31 (x0 unused, slot 2 = sp at trap time)
#   32     sstatus
#   33     sepc
#   34     kernel_sp (UserContext only): top of the process's kernel stack
#
# Kernel stack overflow check (S-mode traps): kernel stacks occupy 64 KiB-
# aligned slots whose lowest 4 KiB page is an unmapped guard (linker.ld,
# memory::alloc_kernel_stack). If sp - 1 lies in the guard page or less than
# one frame above it, the trap is handled on the emergency stack, because
# pushing the frame would fault again. sp - 1 is used so that an empty stack
# (sp at the top of its slot) is not misread. A single stack frame larger
# than the guard page can jump over it undetected.

    .section .text
    .globl __trap_entry
    .balign 4
__trap_entry:
    csrrw   sp, sscratch, sp
    bnez    sp, __trap_from_user
    csrrw   sp, sscratch, zero      # from S-mode: restore sp, sscratch = 0

    csrw    sscratch, t0            # stash t0 for the overflow check
    addi    t0, sp, -1
    slli    t0, t0, 48
    srli    t0, t0, 48              # t0 = (sp - 1) mod 64 KiB
    addi    t0, t0, -2048
    addi    t0, t0, -2048
    addi    t0, t0, -271            # t0 -= 0x1000 + 272 - 1
    bltz    t0, __kernel_stack_overflow
    csrr    t0, sscratch
    csrw    sscratch, zero

    addi    sp, sp, -272
    sd      x1, 8(sp)
    .irp n, 3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    sd      x\n, \n*8(sp)
    .endr
    addi    t0, sp, 272
    sd      t0, 16(sp)
    csrr    t0, sstatus
    sd      t0, 256(sp)
    csrr    t0, sepc
    sd      t0, 264(sp)

    mv      a0, sp
    call    trap_handler

    ld      t0, 256(sp)
    csrw    sstatus, t0
    ld      t0, 264(sp)
    csrw    sepc, t0
    ld      x1, 8(sp)
    .irp n, 3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    ld      x\n, \n*8(sp)
    .endr
    addi    sp, sp, 272
    sret

__kernel_stack_overflow:
    csrr    a0, sepc
    csrr    a1, stval
    mv      a2, sp
    la      sp, __emergency_stack_top
    call    kernel_stack_overflow
1:  j       1b

# From U-mode: sp = &UserContext, sscratch = user sp.
__trap_from_user:
    sd      x1, 8(sp)
    .irp n, 3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    sd      x\n, \n*8(sp)
    .endr
    csrr    t0, sscratch
    sd      t0, 16(sp)
    csrr    t0, sstatus
    sd      t0, 256(sp)
    csrr    t0, sepc
    sd      t0, 264(sp)
    csrw    sscratch, zero
    mv      a0, sp
    ld      sp, 272(a0)
    call    user_trap               # does not return
1:  j       1b

# __return_to_user(ctx: &UserContext) -> !
# Caller must have supervisor interrupts disabled; ctx.sstatus has SPP = 0.
    .globl __return_to_user
__return_to_user:
    ld      t0, 256(a0)
    csrw    sstatus, t0
    ld      t0, 264(a0)
    csrw    sepc, t0
    csrw    sscratch, a0
    ld      x1, 8(a0)
    ld      x2, 16(a0)
    .irp n, 3,4,5,6,7,8,9,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31
    ld      x\n, \n*8(a0)
    .endr
    ld      x10, 80(a0)
    sret

# __switch(save: *mut SwitchContext, load: *const SwitchContext)
# Saves callee-saved state into *save and resumes the context in *load.
    .globl __switch
__switch:
    sd      ra, 0(a0)
    sd      sp, 8(a0)
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11
    sd      s\n, (16 + \n*8)(a0)
    .endr
    ld      ra, 0(a1)
    ld      sp, 8(a1)
    .irp n, 0,1,2,3,4,5,6,7,8,9,10,11
    ld      s\n, (16 + \n*8)(a1)
    .endr
    ret
