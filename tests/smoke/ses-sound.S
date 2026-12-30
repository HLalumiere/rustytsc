# A guest that is one sector and has a sound card (QEMU's AC97): scripts/spice-smoke.sh
# boots a machine from it whose sound is SPICE's. It plays a square wave of 1000 Hz, on and
# off with the key "1"; "2" turns the card's volume down and up again; "3" records on and
# off, and what is recorded goes out of the serial port: of each 8 frames the first one's
# left sample, its upper byte (6000 a second at the card's 48 kHz).
#
#   gcc -c -m32 ses-sound.S -o boot.o && ld -m elf_i386 -Ttext 0x7c00 --oformat binary boot.o -o boot.img
    .set COM, 0x3f8
    # Paragraphs of memory: 32 descriptors and what they are of, for each direction.
    .set OUT, 0x2000
    .set IN, 0x3000
    # A descriptor is of 480 frames (10 ms): so many samples, so many bytes.
    .set SAMPLES, 960
    .set BYTES, 1920
    # The card's engines, as their ports are: what it records, what it plays.
    .set RECORDS, 0x00
    .set PLAYS, 0x10
    # In memory, not on the disk: the card's two sets of ports, and which engine runs.
    .set mixer, 0x7e00
    .set bus, 0x7e02
    .set runs, 0x7e10
    .code16
    .globl _start
_start:
    cli
    cld
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %ss
    movw $0x7c00, %sp
    movb %al, runs + RECORDS
    movb %al, runs + PLAYS
    # The card, by its maker and kind; its ports; and let it reach memory.
    movw $0xb102, %ax
    movw $0x2415, %cx
    movw $0x8086, %dx
    xorw %si, %si
    int $0x1a
    movw $0x10, %di
    call config
    movw %cx, mixer
    movw $0x14, %di
    call config
    movw %cx, bus
    movw $0xb10c, %ax
    movw $4, %di
    movw $5, %cx
    int $0x1a
    # Nothing muted: what plays with no attenuation, what is recorded with full gain.
    xorw %ax, %ax
    movw $0x02, %bx
    call set
    movw $0x18, %bx
    call set
    movw $0x0f0f, %ax
    movw $0x1c, %bx
    call set
    # The wave, 10 ms of it: 24 frames up, 24 down. Every descriptor is of the same.
    movw $OUT, %ax
    movw %ax, %es
    movw $0x100, %di
    movw $20, %dx
    movw $8000, %ax
1:  movw $48, %cx
    rep stosw
    negw %ax
    decw %dx
    jnz 1b
    movl $(OUT * 16), %ebp
    movw $PLAYS, %bx
    xorl %esi, %esi
    call ring
    # What is recorded has a place for each.
    movw $IN, %ax
    movw %ax, %es
    movl $(IN * 16), %ebp
    movw $RECORDS, %bx
    movl $BYTES, %esi
    call ring
    movw $ready, %si
2:  lodsb
    testb %al, %al
    jz next
    call put
    jmp 2b

next:
    movw $PLAYS, %bx
    call before
    movw $RECORDS, %bx
    call before
    # Another descriptor is full, while it records: send it.
    testb $1, runs + RECORDS
    jz keys
    cmpb %al, sent
    je keys
    movb %al, sent
    movzbw %al, %ax
    imulw $BYTES, %ax, %si
    movw $60, %cx
3:  movb %es:0x101(%si), %al
    call put
    addw $32, %si
    loop 3b
keys:
    inb $0x64, %al
    testb $1, %al
    jz next
    inb $0x60, %al
    movw $PLAYS, %bx
    cmpb $0x02, %al
    je turn
    movw $RECORDS, %bx
    cmpb $0x04, %al
    je turn
    cmpb $0x03, %al
    jne next
    # The volume: no attenuation, or 16 steps of the card's 31.
    xorw $0x1010, volume
    movw volume, %ax
    movw $0x18, %bx
    call set
    jmp next
turn:
    xorb $1, runs(%bx)
    movb runs(%bx), %al
    movw bus, %dx
    addw %bx, %dx
    addw $0x0b, %dx
    outb %al, %dx
    jmp next

# %cx: the ports that the card's configuration has at %di.
config:
    movw $0xb109, %ax
    int $0x1a
    andw $0xfffc, %cx
    ret
# The mixer's register %bx is %ax.
set:
    movw mixer, %dx
    addw %bx, %dx
    outw %ax, %dx
    ret
# The byte %al, out.
put:
    movw $COM, %dx
    outb %al, %dx
    ret
# 32 descriptors at %es:0 (%ebp to the card) for the engine %bx, the first of what is at
# %ebp + 0x100, each next one of what lies %esi further.
ring:
    xorw %di, %di
    leal 0x100(%ebp), %edx
    movw $32, %cx
4:  movl %edx, %eax
    stosl
    movl $SAMPLES, %eax
    stosl
    addl %esi, %edx
    loop 4b
    movw bus, %dx
    addw %bx, %dx
    movl %ebp, %eax
    outl %eax, %dx
    ret
# %al: the descriptor before the one the engine %bx is at. It becomes its last, so that it
# goes round for ever.
before:
    movw bus, %dx
    addw %bx, %dx
    addw $4, %dx
    inb %dx, %al
    decb %al
    andb $31, %al
    incw %dx
    outb %al, %dx
    ret

ready: .asciz "ready\n"
volume: .word 0
sent: .byte 0

    .org 510
    .word 0xaa55
