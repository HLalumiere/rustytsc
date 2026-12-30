# rustytsc's helper at the far end of an SSH tunnel to a SPICE server, for one display channel
# (crates/session/src/beside.rs is the near end, and says why there is one).
#
#   bash -s HOST PORT      with this text on standard input, and then what is said below
#
# It connects to the server and says "rustytsc-beside ready". After that, its output is what the
# server sends, untouched. It counts the server's messages and confirms them to it, but none
# beyond what rustytsc lets come. Its input is lines:
#   u BYTES    for the server, as printf takes them
#   r N        N bytes of the server's may have been sent by now
#   q          the end, as is the end of the input
# It writes no file and opens nothing to a network. It needs bash with /dev/tcp, tee, and Perl or
# (stdbuf, tr and) an awk that takes zero bytes. All of it is one command: bash reads that before
# it runs it, and leaves the rest of the input alone.
{
export LC_ALL=C
unset HISTFILE
# Each message starts with its kind (2 bytes) and its length (4). Says "s" and a number where the
# server sets how many are to be confirmed at once, and "a" and all bytes so far for so many.
# (Nothing here may read the input: it is rustytsc's.)
if perl -e 1 </dev/null 2>/dev/null; then
  count() { perl -e '
    $| = 1; my ($head, $want, $skip, $all, $w, $n, $link) = ("", 16, 0, 0, 0, 0, 1);
    # (A message has come whole. Of its body nothing is kept, however long it is.)
    sub whole { if ($link) { $link = 0; $want = 6 } elsif ($w && ++$n % $w == 0) { print "a $all\n" } }
    while (my $l = sysread(STDIN, my $b, 65536)) {
      for (my $at = 0; $at < $l;) {
        my $t = $skip || $want - length $head; $t = $l - $at if $t > $l - $at;
        $head .= substr($b, $at, $t) unless $skip;
        $at += $t; $all += $t;
        if ($skip) { whole() unless $skip -= $t; next }
        next if length $head < $want;
        if ($link) { $skip = 4 + unpack("V", substr($head, 12)) }
        elsif ($want == 14) { my $g; ($g, $w) = unpack("VV", substr($head, 6)); $n = 0; $want = 6; print "s ", join(" ", unpack("C4", pack("V", $g))), "\n" }
        else { (my $kind, $skip) = unpack("vV", $head); if ($kind == 3) { $want = 14; $skip = 0; next } whole() unless $skip }
        $head = "" } }'; }
elif [[ $(awk -W version </dev/null 2>&1) != mawk* && $(printf 'a\0b\n' | awk '{ print length($0) }' 2>/dev/null) = 3 ]] && stdbuf -o0 true </dev/null 2>/dev/null; then
  # (Every length ends with a zero byte, so lines that end there show each one as it comes. mawk
  # waits for more than has come.)
  count() { stdbuf -o0 tr '\0\n' '\n\0' | awk '
    BEGIN { for (i = 1; i < 256; i++) o[sprintf("%c", i)] = i; o["\n"] = 0; o[sprintf("%c", 0)] = 10; link = 1; want = 16 }
    { l = length($0) + 1; all += l
      if (skip >= l) { skip -= l; next }
      j = skip + 1; skip = 0
      while (j <= l) {
        b[h++] = j == l ? 0 : o[substr($0, j, 1)]; j++
        if (h < want) continue
        h = 0
        if (link) { link = 0; want = 6; skip = b[12] + 256 * (b[13] + 256 * b[14]) + 4 }
        else if (set) { set = 0; want = 6; print "s", b[0], b[1], b[2], b[3]; w = b[4] + 256 * b[5]; n = 0; fflush() }
        else {
          if (w && n && n % w == 0 && n != told) { print "a", all; told = n; fflush() }
          if (b[0] == 3 && b[1] == 0) { set = 1; want = 8 } else { n++; skip = b[2] + 256 * (b[3] + 256 * (b[4] + 256 * b[5])) } }
        if (skip >= l - j + 1) { skip -= l - j + 1; break }
        j += skip; skip = 0 } }'; }
else
  echo "rustytsc-beside can't count"; exit 1
fi
exec 3<>"/dev/tcp/$1/$2" || { echo "rustytsc-beside can't connect"; exit 1; }
echo "rustytsc-beside ready"
exec 6>&1 2>/dev/null
{
  { tee >(count >&7) <&3 >&6; echo q; } &
  while read -r l; do echo "$l"; done
  echo q
} 7>&1 | {
  # (The server may close while it is being answered.)
  trap '' PIPE
  may=0 due=0 at=0
  while read -r k v a b c; do
    case $k in
      u) printf "$v" >&3;;
      r) may=$v;;
      a) due=$((due + 1)) at=$v;;
      s) printf "\\1\\0\\4\\0\\0\\0\\x$(printf %x $v)\\x$(printf %x $a)\\x$(printf %x $b)\\x$(printf %x $c)" >&3;;
      q) kill 0;;
    esac
    while [ $due -gt 0 ] && [ $at -le $may ]; do printf '\2\0\0\0\0\0' >&3; due=$((due - 1)); done
  done
}
exit
}
