#!/usr/bin/env python3
"""scripts/compare-vnc.sh's figures, read and laid out.

  summary.py server LOG                  what Xvnc's log (or x11vnc's) says it sent on a
                                         connection: "updates=N bytes=N"
  summary.py repair LOG                  what a rustytsc session's trace says it asked
                                         for again: "repair_parts=N repair_bytes=N"
  summary.py table RESULTS CONDITIONS    the runs' lines (key=value) as Markdown tables
  summary.py medians RESULTS CONDITIONS  the same of runs made several times, over the links
                                         they name: medians, with the least and the most
"""
import re
import sys

UNITS = {"B": 1, "kB": 1000, "MB": 1000**2, "GB": 1000**3, "KiB": 1024, "MiB": 1024**2, "GiB": 1024**3}


def server(log):
    """The last connection's updates and bytes, from the lines Xvnc writes when it closes."""
    updates = sent = 0
    total = ours = False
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
        # x11vnc (libvncserver), when a client is gone: what it sent, then what it got.
        if "Statistics" in line:
            ours = "Transmit" in line
        m = re.search(r"\sFramebufferUpdate\s*:\s*(\d+)", line)
        if m and ours:
            updates = int(m.group(1))
        m = re.search(r"\sTOTALS\s*:\s*\d+\s*\|\s*(\d+)/", line)
        if m and ours:
            sent = int(m.group(1))
    return updates, sent


def repair(log):
    """The parts a session asked for again that came exact, and their bytes."""
    parts = sent = 0
    try:
        for line in open(log, errors="replace"):
            m = re.search(r"a still picture: came exact in (\d+) bytes", line)
            if m:
                parts += 1
                sent += int(m.group(1))
    except OSError:
        pass
    return parts, sent


def runs(path):
    out = []
    for line in open(path):
        fields = dict(f.split("=", 1) for f in line.split() if "=" in f)
        if fields:
            out.append(fields)
    return out


NAMES = {"screen": "No viewer (the film on the screen itself)", "rustytsc": "rustytsc", "rustytsc-jpeg": "rustytsc, asked for JPEG 8",
         "rustytsc-jpeg-asis": "rustytsc, asked for JPEG 8, \"Make a still picture exact\" off",
         "tigervnc": "TigerVNC's vncviewer",
         "remote-viewer": "remote-viewer (gtk-vnc)", "remmina": "Remmina (libvncclient)"}
WORK = {
    "video": "A film over the whole desktop (1280×720, 30 frames a second)",
    "stream": "The film, sent as video (MJPEG)",
    "h264": "The film, sent as video (H.264)",
    "text": "Text scrolling by (exact, 30 frames a second)",
    "slow": "The film through a link of %s Mbit/s",
    "window": "A film in a window of 320×240, and keys",
    "quiet": "A quiet desktop, a key a second",
}
STILL = {
    "still": "A film that stops, from Xvnc: how far the picture is from the server's",
    "still-slow": "The same through a link of %s Mbit/s",
    "still-x11vnc": "A film that stops, from x11vnc",
    "still-x11vnc-slow": "The same through a link of %s Mbit/s",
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


def error(r, at):
    off, mean, worst = num(r, "at%s_off" % at), num(r, "at%s_mean" % at), num(r, "at%s_worst" % at)
    if off is None:
        return "n/a"
    if not worst:
        return "exact"
    return "%s %% / %.2f / %d" % (("%.1f" % off) if off >= 0.05 else "%.2f" % off, mean, worst)


def still_tables(all_runs, slow):
    lines = []
    for work, title in STILL.items():
        mine = [r for r in all_runs if r.get("work") == work]
        if not mine:
            continue
        if "%s" in title:
            title = title % slow
        times = sorted({int(k[2:-4]) for r in mine for k in r if k.startswith("at") and k.endswith("_off")})
        lines += ["### " + title, "",
                  "| Viewer | " + " | ".join("%g s after the last frame" % (t / 1000) for t in times) + " | Sent by the server | Of that, asked for again |",
                  "|---|" + "---|" * (len(times) + 2)]
        for r in mine:
            name = NAMES.get(r.get("viewer"), r.get("viewer"))
            if "failed" in r:
                why = {"scaled": "the picture isn't shown at its own size (%g times)" % (num(r, "scale") or 0),
                       "cut-off": "its window doesn't show the whole desktop",
                       "no-picture": "no picture came"}.get(r["failed"], r["failed"].replace("-", " "))
                lines.append("| %s | not measured: %s |%s" % (name, why, " |" * (len(times) + 1)))
                continue
            sent, again = num(r, "bytes"), num(r, "repair_bytes")
            lines.append("| %s | %s | %s | %s |" % (
                name, " | ".join(error(r, t) for t in times), cell(sent / 1e6 if sent else None, "%.1f MB"),
                "" if again is None else "nothing" if not again else "%.0f kB" % (again / 1000)))
        lines.append("")
    if lines:
        lines += ["In each cell: the share of the pixels that aren't the server's / the mean distance of a colour / the greatest, of 255. "
                  "\"exact\": every pixel is the server's.", ""]
    return lines


def medians(results, conditions):
    cond = dict(line.rstrip("\n").split("=", 1) for line in open(conditions) if "=" in line)
    all_runs, groups = runs(results), {}
    for r in all_runs:
        groups.setdefault((r.get("link", ""), r.get("work")), {}).setdefault(r.get("viewer"), []).append(r)

    def spread(rs, value, form="%.0f"):
        got = sorted(v for v in map(value, rs) if v is not None)
        if not got:
            return "n/a"
        middle = (got[(len(got) - 1) // 2] + got[len(got) // 2]) / 2
        return form % middle + (" (%s to %s)" % (form % got[0], form % got[-1]) if len(got) > 1 else "")

    def per(key, by, times=1.0):
        return lambda r: None if num(r, key) is None or not num(r, by) else times * num(r, key) / num(r, by)

    lines = []
    for (link, work), viewers in groups.items():
        rate, _, delay = link.partition("/")
        title = WORK.get(work, work or "?")
        lines += ["### " + title + (", at %g Mbit/s and %s ms" % (int(rate) / 1000, delay) if link else ""), "",
                  "| Viewer | Runs | Frames a second | Longest standstill, ms | From a key to its picture, ms: half within | 9 of 10 within | Keys lost | Sent, Mbit/s | Processor, % |",
                  "|---|---|---|---|---|---|---|---|---|"]
        for viewer, rs in viewers.items():
            good = [r for r in rs if "failed" not in r]
            lost, pressed = (sum(int(num(r, k) or 0) for r in good) for k in ("lost", "sent"))
            answered = [r for r in good if num(r, "answered")]
            lines.append("| %s | %d%s | %s | %s | %s | %s | %d of %d | %s | %s |" % (
                NAMES.get(viewer, viewer), len(good), " (%d no picture)" % (len(rs) - len(good)) if len(good) < len(rs) else "",
                spread(good, per("distinct", "seconds"), "%.1f"), spread(good, lambda r: num(r, "longest_gap_ms")),
                spread(answered, lambda r: num(r, "key_median_ms")), spread(answered, lambda r: num(r, "key_p90_ms")), lost, pressed,
                spread(good, per("bytes", "connected_ms", 0.008), "%.1f"), spread(good, per("cpu_ms", "wall_ms", 100.0), "%.1f")))
        lines.append("")
    lines += ["Medians of the runs, with the least and the most. Measured %s. %s. rustytsc %s; %s; %s." % (
        cond.get("date", "?"), cond.get("machine", "?"), cond.get("rustytsc", "?"), cond.get("server", "?"), cond.get("others", "?"))]
    return "\n".join(lines)


def table(results, conditions):
    cond = dict(line.rstrip("\n").split("=", 1) for line in open(conditions) if "=" in line)
    slow = re.search(r"slow_kbit=(\d+)", cond.get("date", ""))
    all_runs = runs(results)
    lines = []
    for work in ("video", "stream", "h264", "text", "window", "slow", "quiet"):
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
    lines += still_tables(all_runs, "%g" % (int(slow.group(1)) / 1000) if slow else "?")
    seconds = re.search(r"seconds=(\d+)", cond.get("date", ""))
    lines += ["Measured %s%s. %s. rustytsc %s; %s; %s." % (
        cond.get("date", "?").split()[0], ", %s s a run" % seconds.group(1) if seconds and any(r.get("work") in WORK for r in all_runs) else "",
        cond.get("machine", "?"), cond.get("rustytsc", "?"), cond.get("server", "?"), cond.get("others", "?"))]
    return "\n".join(lines)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "server":
        print("updates=%d bytes=%d" % server(sys.argv[2]))
    elif len(sys.argv) == 3 and sys.argv[1] == "repair":
        print("repair_parts=%d repair_bytes=%d" % repair(sys.argv[2]))
    elif len(sys.argv) == 4 and sys.argv[1] == "table":
        print(table(sys.argv[2], sys.argv[3]))
    elif len(sys.argv) == 4 and sys.argv[1] == "medians":
        print(medians(sys.argv[2], sys.argv[3]))
    else:
        sys.exit(__doc__)
