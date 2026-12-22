/* A panic aborts and prints its file and line, so nothing in the shipped app reads unwind tables. */
SECTIONS { /DISCARD/ : { *(.eh_frame) *(.gcc_except_table .gcc_except_table.*) } } INSERT AFTER .text;
