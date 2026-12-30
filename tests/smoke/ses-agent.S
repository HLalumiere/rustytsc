# A guest that is one sector and passes bytes on: between its first serial port and its
# second. scripts/spice-smoke.sh boots a machine from it whose second port is the SPICE
# agent's channel (a chardev "spicevmc" named vdagent) and whose first is a socket here, so
# that the agent of a real system (spice-vdagentd) can run on this side with no system in
# the machine.
#
#   gcc -c -m32 ses-agent.S -o boot.o && ld -m elf_i386 -Ttext 0x7c00 --oformat binary boot.o -o boot.img
    .set ONE, 0x3f8
    .set TWO, 0x2f8
    .code16
    .globl _start
_start:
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

    .org 510
    .word 0xaa55
