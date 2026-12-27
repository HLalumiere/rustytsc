# A guest that is one sector: what scripts/qemu-heads.sh boots a machine from to see what a
# VNC console gives its keyboard and mouse. No kernel and no system: the machine's firmware
# loads it and it stays. It writes on the serial line, a line each:
#
#   ready
#   k 1e      a byte from the keyboard (set 1: the key's scancode, with 80 added when it is
#             let go, e0 before the keys of the extended set)
#   m 08      a byte from the PS/2 mouse, three to a report: the buttons and the signs,
#             how far across, how far up
#
# and does what four keys say: 1 a screen of 1024x768, black but for its first 32 rows
# (green) and its last 32 (red), 2 the text screen (720x400), 3 the PC speaker on (a square
# wave of 440 Hz), 4 off.
#
#   gcc -c ses-boot.S -o boot.o && ld -m elf_i386 -Ttext 0x7c00 --oformat binary boot.o -o boot.img
    .code16
    .globl _start
_start:
    cli
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %ss
    movw $0x7c00, %sp
    # The keyboard controller: no interrupts (we ask), the mouse's clock on, and the mouse
    # told to report.
    movb $0xa8, %al
    call command
    movb $0x20, %al
    call command
    call data
    andb $0xdc, %al
    movb %al, %bl
    movb $0x60, %al
    call command
    movb %bl, %al
    call write
    movb $0xd4, %al
    call command
    movb $0xf4, %al
    call write
    call data
    movw $ready, %si
1:  lodsb
    testb %al, %al
    jz next
    call put
    jmp 1b

next:
    inb $0x64, %al
    testb $1, %al
    jz next
    movb %al, %ah
    inb $0x60, %al
    movb %al, %bl
    movb $'k', %al
    testb $0x20, %ah
    jz 1f
    movb $'m', %al
1:  movb %al, %bh
    call put
    movb $' ', %al
    call put
    movb %bl, %al
    shrb $4, %al
    call digit
    movb %bl, %al
    andb $15, %al
    call digit
    movb $'\n', %al
    call put
    cmpb $'k', %bh
    jne next
    cmpb $2, %bl
    je large
    cmpb $3, %bl
    je text
    cmpb $4, %bl
    je sound
    cmpb $5, %bl
    jne next
    inb $0x61, %al
    andb $0xfc, %al
    outb %al, $0x61
    jmp next
large:
    movw $0x4f02, %ax
    movw $0x4117, %bx
    int $0x10
    xorw %dx, %dx
    movl $0x07e007e0, %ebp
    call rows
    movw $23, %dx
    movl $0xf800f800, %ebp
    call rows
    cli
    jmp next
text:
    movw $3, %ax
    int $0x10
    cli
    jmp next
sound:
    movb $0xb6, %al
    outb %al, $0x43
    movw $2712, %ax
    outb %al, $0x42
    movb %ah, %al
    outb %al, $0x42
    inb $0x61, %al
    orb $3, %al
    outb %al, $0x61
    jmp next

# The 32 rows of the DXth 64 kB of the screen's memory in the colour EBP (two pixels).
# (The bank by the display's own ports: -vga std's index 5.)
rows:
    movw %dx, %cx
    movw $0x1ce, %dx
    movw $5, %ax
    outw %ax, %dx
    incw %dx
    movw %cx, %ax
    outw %ax, %dx
    movw $0xa000, %ax
    movw %ax, %es
    xorw %di, %di
    movl %ebp, %eax
    movw $16384, %cx
    cld
    rep stosl
    ret

# A command, or a byte of one, once the controller takes it; a byte from it.
command:
    call free
    outb %al, $0x64
    ret
write:
    call free
    outb %al, $0x60
    ret
free:
    pushw %ax
1:  inb $0x64, %al
    testb $2, %al
    jnz 1b
    popw %ax
    ret
data:
    inb $0x64, %al
    testb $1, %al
    jz data
    inb $0x60, %al
    ret
digit:
    addb $'0', %al
    cmpb $'9', %al
    jbe put
    addb $('a' - '9' - 1), %al
put:
    pushw %ax
    movw $0x3fd, %dx
1:  inb %dx, %al
    testb $0x20, %al
    jz 1b
    popw %ax
    movw $0x3f8, %dx
    outb %al, %dx
    ret
ready:
    .asciz "ready\n"
    .org 510
    .word 0xaa55
