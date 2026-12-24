#!/usr/bin/env python3
"""Is a tone in a recording, and is it steady? For the smoke scripts (plain python: no
numpy on Ubuntu 24.04's runners). Reads a WAV file of 16-bit samples, as pw-record or
parec writes it; a header that was never finished (the recorder stopped by a signal) is
read anyway, to the end of the file.

    tone.py FILE [--hz 440] [--block-ms 50] [--skip-ms 0] [--level 1000] [--want W]
            [--gap-ms 200] [--tolerance-ms 0]
    tone.py --self-test

The first channel is cut into blocks (50 ms: 22 whole periods of 440 Hz) and each block
measured at the tone's frequency (Goertzel): a block "has the tone" when its amplitude
there is above --level (1000 of 32767: -30 dBFS) and the tone is most of the block's
power (crackle, clicks and noise aren't). It prints one line:
    blocks N, with the tone T, first F, last L, gaps G (longest X ms), before it B ms,
    after it E ms, level A dBFS, purity P
where the gaps are the blocks without the tone between the first and the last with it,
and before and after are the blocks without it ahead of the first and past the last.
--want says what to check, the exit status saying whether it holds (0) or not (1):
    steady   the tone is there from the first block to the last (after --skip-ms), with
             no gap, and nothing before or after it, longer than --tolerance-ms (0:
             none): a tone that starts late or stops early isn't steady
    none     no block has it, of the 10 or more there are (half a second: a recorder
             that failed leaves a file with fewer, which says nothing)
    gap      it has a gap of at least --gap-ms (200)
Exit 2: the file can't be read, or is too short for "none". --self-test checks each verdict on made-up recordings
(a steady tone, one with a 300 ms hole, one that stops, one that starts late, silence,
noise, a click, nothing recorded): that each check can fail.
"""

import math
import random
import struct
import sys


# The least "none" is said of.
NONE_BLOCKS = 10


def read_wav(path):
    """(rate, channels, samples of the first channel)."""
    with open(path, "rb") as f:
        data = f.read()
    if len(data) < 12 or data[:4] != b"RIFF" or data[8:12] != b"WAVE":
        raise ValueError("not a WAV file")
    pos, rate, channels, bits, start = 12, None, None, None, None
    while pos + 8 <= len(data):
        cid, size = data[pos:pos + 4], struct.unpack("<I", data[pos + 4:pos + 8])[0]
        body = pos + 8
        if cid == b"fmt ":
            tag, channels, rate = struct.unpack("<HHI", data[body:body + 8])
            bits = struct.unpack("<H", data[body + 14:body + 16])[0]
            if tag not in (1, 0xFFFE) or bits != 16:
                raise ValueError("not 16-bit PCM (format %d, %d bits)" % (tag, bits))
        elif cid == b"data":
            start = body
            # An unfinished header says 0 (or too much): to the end of the file.
            end = body + size if 0 < size <= len(data) - body else len(data)
            break
        pos = body + size + (size & 1)
    if start is None or rate is None:
        raise ValueError("no fmt or data chunk")
    frame = 2 * channels
    n = (end - start) // frame
    raw = data[start:start + n * frame]
    all_samples = struct.unpack("<%dh" % (n * channels), raw)
    return rate, channels, all_samples[0::channels]


def measure(x, rate, hz):
    """(amplitude at hz, purity: the tone's share of the block's power)."""
    n = len(x)
    w = 2.0 * math.pi * hz / rate
    coeff = 2.0 * math.cos(w)
    s1 = s2 = 0.0
    energy = 0.0
    for v in x:
        s0 = v + coeff * s1 - s2
        s2, s1 = s1, s0
        energy += v * v
    power = s1 * s1 + s2 * s2 - coeff * s1 * s2
    amp = 2.0 * math.sqrt(max(power, 0.0)) / n
    mean_square = energy / n
    purity = (amp * amp / 2.0) / mean_square if mean_square > 0 else 0.0
    return amp, purity


def analyse(samples, rate, hz=440.0, block_ms=50, skip_ms=0, level=1000.0):
    size = rate * block_ms // 1000
    first = rate * skip_ms // 1000
    flags, amps, purities = [], [], []
    for k in range(first, len(samples) - size + 1, size):
        amp, purity = measure(samples[k:k + size], rate, hz)
        on = amp >= level and purity >= 0.8
        flags.append(on)
        if on:
            amps.append(amp)
            purities.append(purity)
    with_tone = [i for i, f in enumerate(flags) if f]
    gaps, longest, run = 0, 0, 0
    if with_tone:
        for f in flags[with_tone[0]:with_tone[-1] + 1]:
            run = 0 if f else run + 1
            gaps += 0 if f else 1
            longest = max(longest, run)
    lead = with_tone[0] if with_tone else len(flags)
    tail = len(flags) - 1 - with_tone[-1] if with_tone else len(flags)
    return {
        "blocks": len(flags),
        "lead_ms": lead * block_ms,
        "tail_ms": tail * block_ms,
        "tone": len(with_tone),
        "first": with_tone[0] if with_tone else -1,
        "last": with_tone[-1] if with_tone else -1,
        "gaps": gaps,
        "longest_ms": longest * block_ms,
        "level": 20 * math.log10(min(amps) / 32767.0) if amps else -999.0,
        "purity": min(purities) if purities else 0.0,
    }


def verdict(r, want, gap_ms, tolerance_ms=0):
    """Whether it holds; None: too little was recorded to say so."""
    if want == "steady":
        return (r["tone"] > 0 and r["longest_ms"] <= tolerance_ms and r["lead_ms"] <= tolerance_ms
                and r["tail_ms"] <= tolerance_ms)
    if want == "none":
        return None if r["tone"] == 0 and r["blocks"] < NONE_BLOCKS else r["tone"] == 0
    if want == "gap":
        return r["tone"] > 0 and r["longest_ms"] >= gap_ms
    return True


def line(r):
    return ("blocks %d, with the tone %d, first %d, last %d, gaps %d (longest %d ms), "
            "before it %d ms, after it %d ms, level %.1f dBFS, purity %.2f"
            % (r["blocks"], r["tone"], r["first"], r["last"], r["gaps"], r["longest_ms"],
               r["lead_ms"], r["tail_ms"], r["level"], r["purity"]))


def self_test():
    rate, hz = 48000, 440.0

    def sine(ms, level=8192.0, phase=0.0):
        n = rate * ms // 1000
        return [int(level * math.sin(phase + 2 * math.pi * hz * i / rate)) for i in range(n)]

    rnd = random.Random(1)
    steady = sine(3000)
    hole = sine(1500) + [0] * (rate * 300 // 1000) + sine(1500, phase=1.0)
    silence = [0] * (rate * 2)
    # The reviewer's: a tone that stops for good, one that starts late (most blocks have it).
    stops = sine(1700) + [0] * (rate * 1300 // 1000)
    late = [0] * (rate * 1300 // 1000) + sine(1700)
    noise = [rnd.randint(-8000, 8000) for _ in range(rate * 2)]
    click = sine(1000) + [20000, -20000] * 50 + sine(1000)
    # 0.4 % fast (drift correction's most), as the client may play it.
    fast = [int(8192 * math.sin(2 * math.pi * hz * 1.004 * i / rate)) for i in range(rate * 2)]
    cases = [
        ("a steady tone is steady", steady, "steady", True),
        ("a tone with a 300 ms hole isn't steady", hole, "steady", False),
        ("the hole is found", hole, "gap", True),
        ("a steady tone has no hole", steady, "gap", False),
        ("silence has no tone", silence, "none", True),
        ("silence isn't steady", silence, "steady", False),
        ("a tone isn't silence", steady, "none", False),
        ("noise isn't the tone", noise, "none", True),
        ("a burst of clicks breaks it", click, "steady", False),
        ("a 300 ms hole is past a 50 ms tolerance", hole, "steady 50", False),
        ("a click is within it", click, "steady 50", True),
        ("0.4 % off is still the tone", fast, "steady", True),
        ("a tone that stops isn't steady", stops, "steady 50", False),
        ("a tone that starts late isn't steady", late, "steady 50", False),
        ("silence before the tone is no gap in it", late, "gap", False),
        ("nothing recorded isn't silence", [], "none", None),
        ("nor is less than half a second", silence[:rate * 450 // 1000], "none", None),
        ("half a second is", silence[:rate // 2], "none", True),
        ("a short tone isn't silence", sine(200), "none", False),
    ]
    bad = 0
    for what, x, want, expected in cases:
        r = analyse(x, rate, hz)
        want, _, tol = want.partition(" ")
        got = verdict(r, want, 200, int(tol or 0))
        ok = got is expected
        bad += not ok
        print("%s: %s (%s)" % ("ok" if ok else "WRONG", what, line(r)))
    return 1 if bad else 0


def main(argv):
    if argv[1:] == ["--self-test"]:
        return self_test()
    opts = {"--hz": "440", "--block-ms": "50", "--skip-ms": "0", "--level": "1000",
            "--want": "", "--gap-ms": "200", "--tolerance-ms": "0"}
    args = argv[1:]
    path = None
    while args:
        a = args.pop(0)
        if a in opts and args:
            opts[a] = args.pop(0)
        elif path is None and not a.startswith("--"):
            path = a
        else:
            print("usage: tone.py FILE [--hz HZ] [--block-ms MS] [--skip-ms MS] [--level L] "
                  "[--want steady|none|gap] [--gap-ms MS] [--tolerance-ms MS] | --self-test")
            return 2
    try:
        rate, _, samples = read_wav(path)
    except (OSError, ValueError, struct.error) as e:
        print("can't read %s: %s" % (path, e))
        return 2
    r = analyse(samples, rate, float(opts["--hz"]), int(opts["--block-ms"]),
                int(opts["--skip-ms"]), float(opts["--level"]))
    print(line(r))
    holds = verdict(r, opts["--want"], int(opts["--gap-ms"]), int(opts["--tolerance-ms"]))
    if holds is None:
        print("too short to say there is no tone: %d blocks, at least %d wanted" % (r["blocks"], NONE_BLOCKS))
        return 2
    return 0 if holds else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
