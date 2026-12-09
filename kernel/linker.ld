/* QEMU virt + OpenSBI fw_dynamic: OpenSBI occupies the start of RAM and jumps
 * to 0x80200000 in S-mode with a0 = hart id, a1 = device tree address.
 *
 * Every section boundary the page tables care about is 4 KiB aligned:
 *   [__text_start, __text_end)      R X
 *   [__rodata_start, __rodata_end)  R
 *   [__data_start, __kernel_end)    R W, except the stack guard page
 */
OUTPUT_ARCH(riscv)
ENTRY(_start)

SECTIONS
{
    . = 0x80200000;
    __kernel_start = .;

    __text_start = .;
    .text : {
        *(.text.entry)
        *(.text .text.*)
    }
    . = ALIGN(4K);
    __text_end = .;

    __rodata_start = .;
    .rodata : {
        *(.rodata .rodata.*)
        *(.srodata .srodata.*)
    }
    . = ALIGN(4K);
    __rodata_end = .;

    __data_start = .;
    .data : {
        *(.data .data.*)
        PROVIDE(__global_pointer$ = . + 0x800);
        *(.sdata .sdata.*)
        *(.got .got.*)
    }

    .bss (NOLOAD) : {
        __bss_start = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
        __bss_end = .;
    }

    /* Kernel stacks live in 64 KiB-aligned slots: one unmapped guard page at
     * the bottom, 60 KiB of stack above it. The trap entry relies on this
     * layout to detect overflow (see arch/riscv64/trap.s). The emergency stack
     * is used only to report an overflow. */
    .stack (NOLOAD) : ALIGN(64K) {
        __stack_guard = .;
        . += 4K;
        __stack_bottom = .;
        . += 60K;
        __stack_top = .;
        __emergency_stack_bottom = .;
        . += 16K;
        __emergency_stack_top = .;
    }

    . = ALIGN(4K);
    __kernel_end = .;

    /DISCARD/ : {
        *(.eh_frame)
        *(.eh_frame_hdr)
    }
}
