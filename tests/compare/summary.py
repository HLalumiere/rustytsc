#!/usr/bin/env python3
"""scripts/compare-vnc.sh's figures, read and laid out.

  summary.py server LOG                  what Xvnc's log says it sent on a connection:
                                         "updates=N bytes=N"
  summary.py table RESULTS CONDITIONS    the runs' lines (key=value) as Markdown tables
"""
import re
import sys

UNITS = {"B": 1, "kB": 1000, "MB": 1000**2, "GB": 1000**3, "KiB": 1024, "MiB": 1024**2, "GiB": 1024**3}


def server(log):
    """The last connection's updates and bytes, from the lines Xvnc writes when it closes."""
    updates = sent = 0
    total = False
    for line in open(log, errors="replace"):
        m = re.search(r"EncodeManager: Framebuffer updates: (\d+)", line)
        if m:
            updates = int(m.group(1))
        if "EncodeManager:   Total:" in line:
            total = True
            continue
        m = re.search(r"EncodeManager:\s+([\d.]+) (\w+) \(", line)
        if total and m and m.group(2) in UNITS:
            sent = int(float(m.group(1)) * UNITS[m.group(2)])
        total = False
    return updates, sent


def runs(path):
    out = []
    for line in open(path):
        fields = dict(f.split("=", 1) for f in line.split() if "=" in f)
        if fields:
            out.append(fields)
    return out


NAMES = {"screen": "No viewer (the film on the screen itself)", "rustytsc": "rustytsc", "rustytsc-jpeg": "rustytsc, asked for JPEG 8",
         "tigervnc": "TigerVNC's vncviewer",
         "remote-viewer": "remote-viewer (gtk-vnc)", "remmina": "Remmina (libvncclient)"}
WORK = {
    "video": "A film over the whole desktop (1280×720, 30 frames a second)",
    "text": "Text scrolling by (exact, 30 frames a second)",
    "slow": "The film through a link of %s Mbit/s",
    "quiet": "A quiet desktop, a key a second",
}


def num(r, key):
    try:
        return float(r[key])
    except (KeyError, ValueError):
        return None


def cell(value, form="%.0f"):
    return "n/a" if value is None else form % value


def keys(r):
    if not num(r, "sent"):
        return "n/a"
    if num(r, "unseen"):
        return "not measured (the answer wasn't on the screen)"
    if not num(r, "answered"):
        return "none answered"
    text = "%s / %s ms" % (cell(num(r, "key_median_ms")), cell(num(r, "key_p90_ms")))
    lost = num(r, "lost")
    return text + (" (%d of %d lost)" % (lost, num(r, "sent")) if lost else "")


def table(results, conditions):
    cond = dict(line.rstrip("\n").split("=", 1) for line in open(conditions) if "=" in line)
    slow = re.search(r"slow_kbit=(\d+)", cond.get("date", ""))
    all_runs = runs(results)
    lines = []
    for work in ("video", "text", "slow", "quiet"):
        mine = [r for r in all_runs if r.get("work") == work]
        if not mine:
            continue
        title = WORK[work]
        if work == "slow":
            title = title % ("%g" % (int(slow.group(1)) / 1000) if slow else "?")
        lines += ["### " + title, ""]
        if work == "quiet":
            lines += ["| Viewer | Processor, viewer | Processor, compositor | From a key to its picture: half within / 9 of 10 within / the slowest |", "|---|---|---|---|"]
        else:
            lines += ["| Viewer | Frames a second | Frames never shown | Longest standstill | Processor, viewer | For each frame | Processor, compositor | Sent by the server | From a key to its picture: half within / 9 of 10 within |",
                      "|---|---|---|---|---|---|---|---|---|"]
        for r in mine:
            name = NAMES.get(r.get("viewer"), r.get("viewer"))
            if "failed" in r:
                lines.append("| %s | no picture came | | | |" % name)
                continue
            if num(r, "scale") not in (None, 1.0):
                name += " (picture at %g times its size)" % num(r, "scale")
            wall, distinct, cpu = num(r, "wall_ms"), num(r, "distinct"), num(r, "cpu_ms")
            share = lambda ms: None if ms is None or not wall else 100 * ms / wall
            viewer_cpu = cell(share(cpu), "%.1f %%")
            compositor = cell(share(num(r, "compositor_ms")), "%.1f %%")
            if work == "quiet":
                k = keys(r)
                if num(r, "answered") and not num(r, "unseen"):
                    k = "%s / %s / %s ms" % (cell(num(r, "key_median_ms")), cell(num(r, "key_p90_ms")), cell(num(r, "key_worst_ms")))
                    if num(r, "lost"):
                        k += " (%d of %d lost)" % (num(r, "lost"), num(r, "sent"))
                lines.append("| %s | %s | %s | %s |" % (name, viewer_cpu, compositor, k))
                continue
            seconds = num(r, "seconds")
            fps = None if not seconds or distinct is None else distinct / seconds
            each = None if not distinct or cpu is None else cpu / distinct
            sent, connected = num(r, "bytes"), num(r, "connected_ms")
            mbit = None if sent is None or not connected else sent * 8 / connected / 1000
            lines.append("| %s | %s | %s | %s | %s | %s | %s | %s | %s |" % (
                name, cell(fps, "%.1f"), cell(num(r, "skipped")), cell(num(r, "longest_gap_ms"), "%.0f ms"), viewer_cpu,
                cell(each, "%.1f ms"), compositor, cell(mbit, "%.1f Mbit/s"), keys(r)))
        lines.append("")
    seconds = re.search(r"seconds=(\d+)", cond.get("date", ""))
    lines += ["Measured %s, %s s a run. %s. rustytsc %s; %s; %s." % (
        cond.get("date", "?").split()[0], seconds.group(1) if seconds else "?",
        cond.get("machine", "?"), cond.get("rustytsc", "?"), cond.get("server", "?"), cond.get("others", "?"))]
    return "\n".join(lines)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "server":
        print("updates=%d bytes=%d" % server(sys.argv[2]))
    elif len(sys.argv) == 4 and sys.argv[1] == "table":
        print(table(sys.argv[2], sys.argv[3]))
    else:
        sys.exit(__doc__)
