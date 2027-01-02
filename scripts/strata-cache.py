#!/usr/bin/env python3
"""What did Strata read again? A table from its engine.log files (numbers only, no text of any chat).

  python3 scripts/strata-cache.py [--big N] [--sum] engine.log ...

--big N: only requests that read at least N tokens. --sum: only the totals.

The kinds, compared with the request before it (prompt P, reply G tokens):
  first    nothing was in the cache yet
  goes on  reused P + G: the reply came back exactly as Qwen wrote it, only the new part was read
  reply    reused P: the reply came back changed (thinking left out, a tool call written in another way), so it was read again
  earlier  reused less than P: another chat, or something before the last question changed
"""
import collections
import re
import sys

LINE = re.compile(r"prompt (\d+) tokens = (\d+) reused \+ (\d+) read in ([\d.]+) ms.*?, (\d+) generated in ([\d.]+) ms")
# the last tokens of a reply are often kept back, and a turn ends with a few marks
SLACK = 40


def kind(reused, before):
    if before is None:
        return "first"
    prompt, reply = before
    if reused >= prompt + max(reply - SLACK, 1) and reply:
        return "goes on"
    return "reply" if reused >= prompt - SLACK else "earlier"


def rows(lines):
    before = None
    for line in lines:
        m = LINE.search(line)
        if m:
            prompt, reused, read, ms, reply, wrote = (float(x) for x in m.groups())
            yield kind(reused, before), int(prompt), int(reused), int(read), ms / 1000, int(reply), wrote / 1000
            before = prompt, reply


def main(args):
    big, only_sum, files = 0, False, []
    while args:
        a = args.pop(0)
        if a == "--big" and args:
            big = int(args.pop(0))
        elif a == "--sum":
            only_sum = True
        else:
            files.append(a)
    if not files:
        sys.exit(__doc__)
    total = collections.defaultdict(lambda: [0, 0, 0, 0.0])
    for name in files:
        with open(name, encoding="utf-8", errors="replace") as f:
            for n, (what, prompt, reused, read, secs, reply, wrote) in enumerate(rows(f), 1):
                for t in (total[what], total["all"]):
                    for i, v in enumerate((1, reused, read, secs)):
                        t[i] += v
                if not only_sum and read >= big:
                    print(f"{n:5} {what:8} prompt {prompt:7} reused {reused:7} read {read:6} in {secs:6.1f} s, wrote {reply:5} in {wrote:6.1f} s")
    print(f"{'kind':8} {'requests':>8} {'reused':>11} {'read':>10} {'hit':>6} {'reading':>9}")
    for what in ("first", "goes on", "reply", "earlier", "all"):
        count, reused, read, secs = total[what]
        if count:
            print(f"{what:8} {count:8} {reused:11} {read:10} {100 * reused / max(reused + read, 1):5.1f}% {secs:7.0f} s")


if __name__ == "__main__":
    main(sys.argv[1:])
