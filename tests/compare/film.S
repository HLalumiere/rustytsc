# scripts/compare-spice.sh's machine, which is one sector: 1280x720 on QEMU's standard
# graphics card, a film played from its memory at 30 frames a second, and the answer that
# tests/compare/watch.c looks for (a block of 160x120 at 1100,580, cyan, and yellow or back
# at every key pressed; the film leaves it alone).
#
# QEMU puts the film there (-device loader): how many frames at 0xfffff0, and the frames,
# 32 bits a pixel, from 0x1000000 on. One frame stands still.
#
#   gcc -c -m32 film.S -o film.o && ld -m elf_i386 -Ttext 0x7c00 --oformat binary film.o -o film.img
    .set FILM, 0x1000000
    .set FRAMES, 0xfffff0
    .code16
    .globl _start
_start:
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw $0x7c00, %sp
    # Where the card's memory and its registers are (1234:1111).
    movw $0xb102, %ax
    movw $0x1111, %cx
    movw $0x1234, %dx
    xorw %si, %si
    int $0x1a
    movw $0xb10a, %ax
    movw $0x10, %di
    int $0x1a
    andl $~15, %ecx
    movl %ecx, screen
    movw $0xb10a, %ax
    movw $0x18, %di
    int $0x1a
    movl %ecx, %edx
    andl $~15, %edx
    # Real mode with segments of 4 GB.
    cli
    lgdt gdt
    movl %cr0, %eax
    orb $1, %al
    movl %eax, %cr0
    movw $8, %bx
    movw %bx, %ds
    movw %bx, %es
    andb $~1, %al
    movl %eax, %cr0
    xorw %bx, %bx
    movw %bx, %ds
    movw %bx, %es
    cld
    movb $0x20, 0x400(%edx)
    movw $0, 0x508(%edx)
    movw $1280, 0x502(%edx)
    movw $720, 0x504(%edx)
    movw $32, 0x506(%edx)
    movw $0x41, 0x508(%edx)
    # The timer goes round 30 times a second (1193182 / 39773).
    movb $0x34, %al
    outb %al, $0x43
    movb $0x5d, %al
    outb %al, $0x40
    movb $0x9b, %al
    outb %al, $0x40
    call picture
    call block
next:
    inb $0x64, %al
    testb $1, %al
    jz 1f
    movb %al, %ah
    inb $0x60, %al
    # (Not the mouse's, nor a key let go of.)
    testb $0x20, %ah
    jnz 1f
    testb $0x80, %al
    jnz 1f
    xorl $0xff00ff, colour
    call block
1:  xorb %al, %al
    outb %al, $0x43
    inb $0x40, %al
    movb %al, %bl
    inb $0x40, %al
    movb %al, %bh
    # It counts down: more than before, and it has gone round.
    cmpw before, %bx
    movw %bx, before
    jbe next
    movl frame, %eax
    incl %eax
    movl $FRAMES, %ebx
    cmpl (%ebx), %eax
    jb 2f
    xorl %eax, %eax
2:  cmpl frame, %eax
    je next
    movl %eax, frame
    call picture
    jmp next

picture:
    imull $1280 * 720 * 4, frame, %esi
    addl $FILM, %esi
    movl screen, %edi
    xorw %bp, %bp
1:  movl $1280, %ecx
    cmpw $580, %bp
    jb 2f
    cmpw $700, %bp
    jae 2f
    movl $1100, %ecx
    addr32 rep movsl
    addl $160 * 4, %esi
    addl $160 * 4, %edi
    movl $20, %ecx
2:  addr32 rep movsl
    incw %bp
    cmpw $720, %bp
    jne 1b
    ret

block:
    movl screen, %edi
    addl $(580 * 1280 + 1100) * 4, %edi
    movl colour, %eax
    movw $120, %bp
1:  movl $160, %ecx
    addr32 rep stosl
    addl $(1280 - 160) * 4, %edi
    decw %bp
    jnz 1b
    ret

screen: .long 0
frame:  .long 0
colour: .long 0x00ffff
before: .word 0
    .balign 4
gdt:
    # (The first entry is never read: it holds the table's own length and place.)
    .word 15
    .long gdt
    .word 0
    .quad 0x00cf92000000ffff

    .org 510
    .word 0xaa55
