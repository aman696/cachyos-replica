#!/usr/bin/env python3
"""How tui/src/vision/light.py puts pieces of text in order. RapidOCR itself is not needed."""
import importlib.util
import json
import pathlib

spec = importlib.util.spec_from_file_location("light", pathlib.Path(__file__).parent.parent / "tui/src/vision/light.py")
light = importlib.util.module_from_spec(spec)
spec.loader.exec_module(light)
checks = 0


def same(pieces, want):
    global checks
    got = light.text(pieces)
    assert got == want, f"{got} != {want}"
    checks += 1


def piece(x, y, words):
    return (x, y, x + 8 * len(words), y + 14, words)


same([], [])
assert light.boxes([]) == "[]"
# the boxes come in reading order, on one line, whatever the text is
got = light.boxes([piece(300, 22, "Can\ncel"), piece(30, 20, "Save"), piece(30, 60, "é[1]")])
assert "\n" not in got and [b[4] for b in json.loads(got)] == ["Save", "Can\ncel", "é[1]"], got
assert json.loads(got)[0][:4] == [30, 20, 62, 34], got
checks += 3
# code keeps its indentation, also when the lines come in another order
same([piece(62, 40, "return 1"), piece(30, 20, "def f():")], ["def f():", "    return 1"])
# pieces of one line, not quite at the same height
same([piece(300, 22, "Cancel"), piece(30, 20, "Save")], ["Save    Cancel"])
# two columns of running text are read one after the other
long = "running text that fills its whole column"
left = [piece(0, 20 * i, f"L{i} {long}") for i in range(4)]
right = [piece(400, 20 * i, f"R{i} {long}") for i in range(4)]
same(left + right, [p[4] for p in left] + [""] + [p[4] for p in right])
# a table stays in rows
table = [piece(x, 20 * i, f"{c}{i}") for i in range(5) for x, c in ((0, "a"), (200, "b"))]
same(table, [f"a{i}    b{i}" for i in range(5)])
# an empty cell stays, and a heading over two columns does not join them
table = [piece(210, 0, "8086 or 8088"), piece(0, 0, "Name"), piece(400, 0, "Unit")]
for i, (a, b) in enumerate((("10", "110"), ("10", ""), ("", "80"), ("59", "")), 1):
    table += [piece(x, 20 * i, w) for x, w in ((0, f"T{i}"), (200, a), (300, b), (400, "ns")) if w]
got = light.text(table)
assert got[1:] == ["T1 | 10 | 110 | ns", "T2 | 10 | (blank) | ns", "T3 | (blank) | 80 | ns", "T4 | 59 | (blank) | ns"], got
checks += 1
print("\n".join("PASS layout" for _ in range(checks)))
