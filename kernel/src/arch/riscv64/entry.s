# Kernel entry. OpenSBI enters here in S-mode with:
#   a0 = hart id, a1 = physical address of the flattened device tree.
# Only one hart is started (QEMU -smp 1); secondary harts stay in OpenSBI's
# HSM stopped state and never reach this code.

    .section .text.entry
    .globl _start
_start:
    .option push
    .option norelax
    la      gp, __global_pointer$
    .option pop

    la      sp, __stack_top

    # Zero .bss. Uses only t0/t1 so a0/a1 survive into kmain.
    la      t0, __bss_start
    la      t1, __bss_end
1:  bgeu    t0, t1, 2f
    sd      zero, 0(t0)
    addi    t0, t0, 8
    j       1b
2:
    call    kmain

    # kmain does not return; park the hart if it ever does.
3:  wfi
    j       3b
