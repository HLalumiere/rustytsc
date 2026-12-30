# A guest that is one sector and has two displays: it puts a picture of one colour on each
# of QEMU's two graphics cards (-vga std -device secondary-vga), 800x500 of red and
# 1024x600 of green, and then passes bytes on between its serial ports, as ses-agent.S
# does, for the agent of a real system on this side. scripts/spice-smoke.sh boots it.
#
#   gcc -c -m32 ses-displays.S -o boot.o && ld -m elf_i386 -Ttext 0x7c00 --oformat binary boot.o -o boot.img
    .set ONE, 0x3f8
    .set TWO, 0x2f8
    .code16
    .globl _start
_start:
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw $0x7c00, %sp
    xorw %bp, %bp
card:
    # The BIOS finds card BP (1234:1111), and where its memory and its registers are.
    movw $0xb102, %ax
    movw $0x1111, %cx
    movw $0x1234, %dx
    movw %bp, %si
    int $0x1a
    movw $0xb10a, %ax
    movw $0x10, %di
    int $0x1a
    pushl %ecx
    movw $0xb10a, %ax
    movw $0x18, %di
    int $0x1a
    movl %ecx, %edx
    popl %edi
    andl $~15, %edx
    andl $~15, %edi
    # Both are above the first megabyte: real mode with segments of 4 GB. (Anew for each
    # card: the BIOS puts the limits back.)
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
    sti
    # The picture on (the VGA's own switch), then its size, 32 bits a pixel, one after another.
    movw %bp, %bx
    shlw $3, %bx
    movb $0x20, 0x400(%edx)
    movw $0, 0x508(%edx)
    movzwl sizes(%bx), %eax
    movw %ax, 0x502(%edx)
    movzwl sizes+2(%bx), %ecx
    movw %cx, 0x504(%edx)
    movw $32, 0x506(%edx)
    movw $0x41, 0x508(%edx)
    imull %eax, %ecx
    movl sizes+4(%bx), %eax
    cld
    addr32 rep stosl
    incw %bp
    cmpw $2, %bp
    jne card
    cli
    # Both ports: no interrupts, 8 bits, a queue of 16 bytes each way, ready to receive.
    movw $ONE, %bx
    call open
    movw $TWO, %bx
    call open
next:
    movw $ONE, %si
    movw $TWO, %di
    call pass
    movw $TWO, %si
    movw $ONE, %di
    call pass
    jmp next

# What waits at port SI goes to port DI, 16 bytes at the most.
pass:
    movw $16, %cx
1:  leaw 5(%si), %dx
    inb %dx, %al
    testb $1, %al
    jz 3f
2:  leaw 5(%di), %dx
    inb %dx, %al
    testb $0x20, %al
    jz 2b
    movw %si, %dx
    inb %dx, %al
    movw %di, %dx
    outb %al, %dx
    loop 1b
3:  ret

open:
    leaw 1(%bx), %dx
    xorb %al, %al
    outb %al, %dx
    leaw 3(%bx), %dx
    movb $0x80, %al
    outb %al, %dx
    movw %bx, %dx
    movb $1, %al
    outb %al, %dx
    leaw 1(%bx), %dx
    xorb %al, %al
    outb %al, %dx
    leaw 3(%bx), %dx
    movb $3, %al
    outb %al, %dx
    leaw 2(%bx), %dx
    movb $0xc7, %al
    outb %al, %dx
    leaw 4(%bx), %dx
    movb $3, %al
    outb %al, %dx
    ret

sizes:
    .word 800, 500
    .long 0xd03020
    .word 1024, 600
    .long 0x20a040
    .balign 4
gdt:
    # (The first entry is never read: it holds the table's own length and place.)
    .word 15
    .long gdt
    .word 0
    .quad 0x00cf92000000ffff

    .org 510
    .word 0xaa55
