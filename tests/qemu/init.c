// A guest that is one program: the whole user space of the machine scripts/qemu-heads.sh
// starts, as the init of an initramfs. It loads the modules /modules.list names (the
// input drivers that Ubuntu's kernel has as modules), then writes on the serial line
// what every input device is and each event it gives, a line each:
//
//   module /m/usbhid.ko: loaded
//   device 4: QEMU QEMU USB Tablet at usb-0000:00:03.0-1/input0, absolute
//   device 4: x from 0 to 32767
//   ready: 6 devices
//   event 4: type 3 code 0 value 16383
//
// (type 1 is a key or a button, 3 an absolute axis, 2 a relative one; code 0 is x and
// 1 is y, 272 the left button, 30 the key "a".) So what a VNC connection sends can be
// followed to the device the machine's system would read it from.
#define _GNU_SOURCE
#include <fcntl.h>
#include <linux/input.h>
#include <poll.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mount.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

int main(void) {
    mount("devtmpfs", "/dev", "devtmpfs", 0, NULL);
    mkdir("/sys", 0755);
    mount("sysfs", "/sys", "sysfs", 0, NULL);
    FILE *out = fopen("/dev/ttyS0", "w");
    if (!out) out = stdout;
    setvbuf(out, NULL, _IOLBF, 0);
    FILE *list = fopen("/modules.list", "r");
    char line[256];
    while (list && fgets(line, sizeof line, list)) {
        line[strcspn(line, "\n")] = 0;
        int fd = open(line, O_RDONLY);
        long rc = fd < 0 ? -1 : syscall(SYS_finit_module, fd, "", 0);
        fprintf(out, "module %s: %s\n", line, rc == 0 ? "loaded" : "failed");
        if (fd >= 0) close(fd);
    }
    // The devices take a moment to be found.
    sleep(4);
    struct pollfd fds[16];
    int n = 0;
    for (int i = 0; i < 16; i++) {
        char path[64], name[128] = "?", phys[128] = "?";
        snprintf(path, sizeof path, "/dev/input/event%d", i);
        int fd = open(path, O_RDONLY | O_NONBLOCK);
        if (fd < 0) continue;
        ioctl(fd, EVIOCGNAME(sizeof name), name);
        ioctl(fd, EVIOCGPHYS(sizeof phys), phys);
        struct input_absinfo ax = {0};
        int abs = ioctl(fd, EVIOCGABS(ABS_X), &ax) == 0 && ax.maximum > 0;
        fprintf(out, "device %d: %s at %s%s\n", n, name, phys, abs ? ", absolute" : "");
        if (abs) fprintf(out, "device %d: x from %d to %d\n", n, ax.minimum, ax.maximum);
        fds[n].fd = fd;
        fds[n].events = POLLIN;
        n++;
    }
    fprintf(out, "ready: %d devices\n", n);
    for (;;) {
        if (poll(fds, n, -1) <= 0) continue;
        for (int i = 0; i < n; i++) {
            struct input_event ev;
            while (read(fds[i].fd, &ev, sizeof ev) == sizeof ev) {
                if (ev.type == EV_SYN || ev.type == EV_MSC) continue;
                fprintf(out, "event %d: type %d code %d value %d\n", i, ev.type, ev.code, ev.value);
            }
        }
    }
}
