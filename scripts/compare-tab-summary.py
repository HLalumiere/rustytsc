#!/usr/bin/env python3
"""Summarize scripts/compare-tab.sh: the session in its own window against a tab.

    scripts/compare-tab-summary.py WINDOW.log TAB.log

Reads the `perf:` lines (rustytsc-session --debug=stats), the `tab perf:` lines
(RUSTYTSC_TAB_STATS=1), the `cpu:` lines and `wall:`. Busy intervals are those where
the server sent more than 5 updates a second; the frame figures are averaged over them.
"""
import re
import sys

NUM = r"([0-9.]+)"


def mean(xs):
    return sum(xs) / len(xs) if xs else 0.0


def read(path):
    perf, tab, cpu, wall, note = [], [], {}, None, None
    for line in open(path, encoding="utf-8", errors="replace"):
        if " perf: " in line and not line.startswith("tab perf:"):
            d = {}
            m = re.search(r"desktop (\d+)x(\d+)", line)
            d["pixels"] = int(m[1]) * int(m[2]) if m else 0
            for key, pat in [
                ("server", r"server " + NUM + "/s"),
                ("window", r"window " + NUM + "/s"),
                ("tab", r"tab " + NUM + "/s"),
                ("draw", r"drawing for it " + NUM + " ms avg"),
                ("draw_max", r"drawing for it [0-9.]+ ms avg " + NUM + " ms max"),
                ("ready", r"ready after " + NUM + " ms avg"),
                ("ready_max", r"ready after [0-9.]+ ms avg " + NUM + " ms max"),
                ("waits", r"(\d+) waits for a free buffer"),
            ]:
                m = re.search(pat, line)
                if m:
                    d[key] = float(m[1])
            perf.append(d)
        elif line.startswith("tab perf:"):
            d = {}
            for key, pat in [
                ("received", r"received " + NUM + "/s"),
                ("drawn", r"drawn " + NUM + "/s"),
                ("replaced", r"(\d+) replaced"),
                ("upload", r"upload " + NUM + " ms avg"),
                ("upload_max", r"upload [0-9.]+ ms avg " + NUM + " ms max"),
                ("wait", r"arrival to drawing " + NUM + " ms avg"),
                ("wait_max", r"arrival to drawing [0-9.]+ ms avg " + NUM + " ms max"),
            ]:
                m = re.search(pat, line)
                if m:
                    d[key] = float(m[1])
            tab.append(d)
        elif line.startswith("cpu: "):
            m = re.match(r"cpu: (\S+) pid (\d+) (\d+) ms", line)
            if m:
                key = (m[1], m[2])
                cpu[key] = max(cpu.get(key, 0), int(m[3]))
        elif line.startswith("wall: "):
            wall = int(line.split()[1])
        elif line.startswith("note: "):
            note = line[6:].strip()
    return perf, tab, cpu, wall, note


def report(name, path):
    perf, tab, cpu, wall, note = read(path)
    busy = [p for p in perf if p.get("server", 0) > 5]
    print(f"{name}: {path}")
    if not perf:
        print("  no perf: lines (was --debug=stats passed?)")
        return
    px = max((p["pixels"] for p in perf), default=0)
    print(f"  desktop up to {px / 1e6:.2f} Mpixels; {len(busy)} busy intervals of {len(perf)}")
    print(f"  server updates   {mean([p['server'] for p in busy]):6.1f}/s")
    if any("tab" in p for p in perf):
        print(f"  sent to the tab  {mean([p.get('tab', 0) for p in busy]):6.1f}/s")
        print(f"  drawing for tab  {mean([p.get('draw', 0) for p in busy]):6.2f} ms avg, {max([p.get('draw_max', 0) for p in busy], default=0):.2f} ms worst")
        print(f"  ready after      {mean([p.get('ready', 0) for p in busy]):6.2f} ms avg, {max([p.get('ready_max', 0) for p in busy], default=0):.2f} ms worst")
        print(f"  waits for buffer {sum(p.get('waits', 0) for p in busy):6.0f}")
    else:
        print(f"  shown in window  {mean([p['window'] for p in busy]):6.1f}/s")
    if tab:
        tbusy = [t for t in tab if t.get("received", 0) > 5]
        print(f"  tab drawn        {mean([t['drawn'] for t in tbusy]):6.1f}/s, {sum(t.get('replaced', 0) for t in tbusy):.0f} replaced before drawn")
        print(f"  tab upload       {mean([t['upload'] for t in tbusy]):6.2f} ms avg, {max([t.get('upload_max', 0) for t in tbusy], default=0):.2f} ms worst")
        print(f"  arrival to drawn {mean([t['wait'] for t in tbusy]):6.2f} ms avg, {max([t.get('wait_max', 0) for t in tbusy], default=0):.2f} ms worst")
    if cpu and wall:
        for (comm, pid), ms in sorted(cpu.items()):
            print(f"  CPU {comm:<16} {ms / 1000:7.1f} s over {wall} s ({ms / 10 / wall:.0f} % of a core)")
        total = sum(cpu.values())
        print(f"  CPU total        {total / 1000:7.1f} s ({total / 10 / wall:.0f} % of a core)")
    if note:
        print(f"  felt: {note}")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    report("Own window", sys.argv[1])
    print()
    report("Tab", sys.argv[2])
