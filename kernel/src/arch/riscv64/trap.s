# Supervisor trap entry (stvec direct mode).
#
# Stack overflow check: kernel stacks occupy 64 KiB-aligned slots whose lowest
# 4 KiB page is an unmapped guard (see linker.ld). If sp - 1 lies in the guard
# page, or less than one trap frame above it, the trap is treated as a stack
# overflow and handled on a separate emergency stack, because pushing the frame
# would fault again. sp - 1 is used so that an empty stack (sp at the top of
# its slot, offset 0 of the next one) is not misread. A single stack frame
# larger than the guard page can jump over it undetected.
#
# Phase 1 only takes traps from S-mode, so the frame is pushed onto the current
# kernel stack. User-mode traps (Phase 3) will need sscratch to switch stacks.
#
# Frame layout (matches trap::TrapFrame), 8 bytes per slot:
#   slot 0..31  x0..x31 (slot 0 unused, slot 2 holds the pre-trap sp)
#   slot 32     sstatus
#   slot 33     sepc
# 34 * 8 = 272 bytes, a multiple of 16, so sp stays ABI-aligned.

    .section .text
    .globl __trap_entry
    .balign 4
__trap_entry:
    csrw    sscratch, t0
    addi    t0, sp, -1
    slli    t0, t0, 48
    srli    t0, t0, 48              # t0 = (sp - 1) mod 64 KiB
    addi    t0, t0, -2048
    addi    t0, t0, -2048
    addi    t0, t0, -271            # t0 -= 0x1000 + 272 - 1
    bltz    t0, __kernel_stack_overflow
    csrr    t0, sscratch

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
