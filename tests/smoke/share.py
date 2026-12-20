"""The share buttons' checks for the smoke tests (scripts/launcher-smoke.sh, U11). Plain
python3, no PIL.

  share.py footer FILE X Y W H
      finds the footer of the window at X Y W H in a picture of the output (grim -t ppm):
      the window's lowest ink. Prints "BG FOOT" (the background's luma, the footer's
      lowest ink row), then one line a run of ink columns across the footer's band, left
      to right: "X0 X1 Y0 Y1 INK" (its box, ends included, and its ink's luma furthest
      from BG). The share logos are the last five runs; the project link the widest.
  share.py uri REPO NETWORK LINE
      LINE is one that tests/smoke/fake-uri-handler.sh recorded; holds when its link is
      that network's share page for REPO, as crates/launcher/src/share.rs makes them
      (NETWORK: X, Bluesky, Reddit, HackerNews, Mastodon:HOST, or Link for the project
      page itself).

Exits 0 when it holds, 1 when it doesn't (printing why), 2 on a bad picture or arguments.
"""

import sys
from urllib.parse import parse_qs, quote, urlsplit

# The ink's least distance from the background, in luma; a gap of this many empty
# columns ends a run (the logos are 8 apart; letters and words are closer).
TOL = 40
GAP = 6
# The footer's band above its lowest ink: a line of caption text, the logos' 14 px.
BAND = 17

# share.rs's TEXT and TITLE: what the pages are given (escaped).
TEXT = ("rustytsc: a Wayland-native RDP client for Linux, made to match (and exceed!) mstsc, "
        "with GPU rendering and a connection manager with an encrypted store")
TITLE = "rustytsc: Wayland-native RDP client for Linux, made to match (and exceed!) mstsc"


def die(message):
    print(f"share.py: {message}", file=sys.stderr)
    sys.exit(2)


def load(path):
    data = open(path, "rb").read()
    magic, size, _, pixels = data.split(b"\n", 3)
    if magic != b"P6":
        die(f"{path}: not a binary PPM")
    w, h = map(int, size.split())
    return w, h, pixels


def footer(path, x, y, w, h):
    pw, ph, px = load(path)

    def luma(i, j):
        k = (j * pw + i) * 3
        return (299 * px[k] + 587 * px[k + 1] + 114 * px[k + 2]) // 1000

    # Inside the window: past the rounded corners at the sides, under the header bar,
    # above the bottom edge.
    x0, x1 = max(x + 12, 0), min(x + w - 12, pw)
    y0, y1 = max(y + 50, 0), min(y + h - 4, ph)
    if x0 >= x1 or y0 >= y1:
        die(f"empty window {x} {y} {w} {h} in a {pw}x{ph} picture")
    counts = {}
    for j in range(y0, y1, 2):
        for i in range(x0, x1, 2):
            v = luma(i, j)
            counts[v] = counts.get(v, 0) + 1
    bg = max(counts, key=counts.get)

    def ink(i, j):
        return abs(luma(i, j) - bg) > TOL

    foot = next((j for j in range(y1 - 1, y0 - 1, -1) if any(ink(i, j) for i in range(x0, x1))), None)
    if foot is None:
        print(f"no ink in the window (background {bg})")
        sys.exit(1)
    top = foot - BAND
    runs, start, last = [], None, None
    for i in range(x0, x1):
        if any(ink(i, j) for j in range(top, foot + 1)):
            if start is None or i - last > GAP:
                if start is not None:
                    runs.append((start, last))
                start = i
            last = i
    if start is not None:
        runs.append((start, last))
    print(bg, foot)
    for a, b in runs:
        rows = [j for j in range(top, foot + 1) if any(ink(i, j) for i in range(a, b + 1))]
        far = max((luma(i, j) for i in range(a, b + 1) for j in rows), key=lambda v: abs(v - bg))
        print(a, b, rows[0], rows[-1], far)


def uri(repo, network, line):
    parts = line.rstrip("\n").split("\t")
    link = parts[-1]
    problems = []
    if " " in link:
        problems.append("a raw space")
    u = urlsplit(link)
    q = {k: v[0] for k, v in parse_qs(u.query, keep_blank_values=True).items()}

    def want(cond, what):
        if not cond:
            problems.append(what)

    # The text and link escaped as GLib's escape_string does: unreserved characters only.
    def escaped(field, value):
        want(f"{field}={quote(value, safe='')}" in u.query.split("&"), f"{field} not '{value[:30]}…' escaped")

    def fields(*names):
        want(sorted(k for k, _ in (p.partition("=")[::2] for p in u.query.split("&"))) == sorted(names),
             f"fields not {', '.join(names)}")

    if network == "Link":
        want(link == repo, f"not {repo}")
    elif network == "X":
        want((u.scheme, u.netloc, u.path) == ("https", "x.com", "/intent/post"), "not https://x.com/intent/post")
        fields("text", "url")
        escaped("text", TEXT)
        escaped("url", repo)
    elif network == "Bluesky":
        want((u.scheme, u.netloc, u.path) == ("https", "bsky.app", "/intent/compose"), "not https://bsky.app/intent/compose")
        fields("text")
        escaped("text", f"{TEXT} {repo}")
    elif network == "Reddit":
        want((u.scheme, u.netloc, u.path) == ("https", "www.reddit.com", "/submit"), "not https://www.reddit.com/submit")
        fields("url", "title")
        escaped("url", repo)
        escaped("title", TEXT)
    elif network == "HackerNews":
        want((u.scheme, u.netloc, u.path) == ("https", "news.ycombinator.com", "/submitlink"),
             "not https://news.ycombinator.com/submitlink")
        fields("u", "t")
        escaped("u", repo)
        escaped("t", TITLE)
        want(len(q.get("t", "")) <= 80, "a title over 80 characters")
    elif network.startswith("Mastodon:"):
        host = network.split(":", 1)[1]
        want((u.scheme, u.netloc, u.path) == ("https", host, "/share"), f"not https://{host}/share")
        fields("text")
        escaped("text", f"{TEXT} {repo}")
    else:
        die(f"unknown network {network}")
    if problems:
        print(f"{link}: {'; '.join(problems)}")
        sys.exit(1)
    print(link[:60] + "…" if len(link) > 60 else link)


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        sys.exit(2)
    cmd, args = sys.argv[1], sys.argv[2:]
    if cmd == "footer" and len(args) == 5:
        footer(args[0], *(int(a) for a in args[1:]))
    elif cmd == "uri" and len(args) == 3:
        uri(*args)
    else:
        die(f"bad arguments: {sys.argv[1:]}")


if __name__ == "__main__":
    main()
