import subprocess, sys
from pathlib import Path
here = Path(__file__).parent
fail = 0
for line in (here / 'expected.txt').read_text().splitlines():
    args, want = line.split(' => ')
    got = subprocess.run(['./tally'] + args.split(), capture_output=True, text=True).stdout.strip()
    ok = got == want
    fail += not ok
    print(('ok  ' if ok else 'FAIL') + f' tally {args} -> {got}' + ('' if ok else f' (want {want})'))
sys.exit(1 if fail else 0)
