ENTRY(_start)

SECTIONS
{
    . = 0x40080000;

    _text_start = .;
    .text : {
        KEEP(*(.text.boot))
        *(.text .text.*)
    }
    . = ALIGN(4096);
    _text_end = .;

    _rodata_start = .;
    .rodata : {
        *(.rodata .rodata.*)
    }
    . = ALIGN(4096);
    _rodata_end = .;

    _data_start = .;
    .data : {
        *(.data .data.*)
    }

    .bss : ALIGN(4096) {
        _bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
        _bss_end = .;
    }

    . = ALIGN(4096);
    . += 64 * 1024; /* 64 KiB 内核启动栈 */
    _stack_top = .;
    _kernel_end = .;
}