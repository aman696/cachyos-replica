"""The text in one picture, on stdout, with RapidOCR (small models on the CPU, no GPU, no network).

kestrel runs this in RapidOCR's own Python as a helper without network: `python -I -c THIS PICTURE [boxes]`. With "boxes" the
first line is a JSON list of the pieces in reading order, each [left, top, right, bottom, text] in pixels. The library gives
pieces of text with their places; here they become lines, column by column; code keeps its indentation, and tables get | between their cells.
"""
import json
import logging
import os
import statistics
import sys


def rows(pieces):
    """Lines of pieces at the same height, from top to bottom; a piece is (left, top, right, bottom, text)."""
    out = []
    for p in sorted(pieces, key=lambda p: p[1] + p[3]):
        middle = (p[1] + p[3]) / 2
        if out and abs(middle - sum((q[1] + q[3]) / 2 for q in out[-1]) / len(out[-1])) < (p[3] - p[1]) * 0.5:
            out[-1].append(p)
        else:
            out.append([p])
    return [sorted(r) for r in out]


def gutter(pieces, high):
    """The place of an empty strip between two columns of running text. The columns of a table are narrow: no gutter."""
    right = float("-inf")
    for p in sorted(pieces):
        if p[0] - right > high:
            sides = [q for q in pieces if q[0] < right], [q for q in pieces if q[0] >= p[0]]
            if all(len(s) > 3 and statistics.median(q[2] - q[0] for q in s) > 10 * high for s in sides):
                return p[0]
        right = max(right, p[2])
    return None


def columns(block, wide):
    """The columns of some rows: (left, right) of each strip that several rows use. A heading over two columns, or one
    long cell, does not join them."""
    use = {}
    for row in block:
        for x in {x for p in row for x in range(int(p[0] / wide), int(p[2] / wide) + 1)}:
            use[x] = use.get(x, 0) + 1
    out = []
    for x in sorted(x for x, n in use.items() if n >= max(2, len(block) * 0.2)):
        if out and x - out[-1][1] <= 1:
            out[-1][1] = x
        else:
            out.append([x, x])
    return [(a * wide, (b + 1) * wide) for a, b in out]


def cells(row, cols):
    """One line of a table. An empty cell stays visible: else the next number would seem to belong to its column."""
    out = [[] for _ in cols]
    for p in row:
        shared = [min(p[2], c[1]) - max(p[0], c[0]) for c in cols]
        out[shared.index(max(shared))].append(p[4])
    return " | ".join(" ".join(c) or "(blank)" for c in out)


def tables(lines):
    """Where the tables are, as (first, end): at least 4 rows, most with 3 pieces or more."""
    out, first = [], None
    full = [i for i, r in enumerate(lines) if len(r) > 2]
    for i, n in enumerate(full):
        first = n if first is None else first
        if i + 1 == len(full) or full[i + 1] - n > 2:
            if n - first > 2:
                out.append((first, n + 1))
            first = None
    return out


def text(pieces):
    if not pieces:
        return []
    high = statistics.median(p[3] - p[1] for p in pieces)
    cut = gutter(pieces, high)
    if cut is not None:
        return text([p for p in pieces if p[0] < cut]) + [""] + text([p for p in pieces if p[0] >= cut])
    wide = statistics.median((p[2] - p[0]) / max(len(p[4]), 1) for p in pieces) or 1
    start = min(p[0] for p in pieces)
    out, lines, grid = [], rows(pieces), {}
    for first, end in tables(lines):
        cols = columns(lines[first:end], wide)
        if len(cols) > 2:
            grid.update({i: cols for i in range(first, end)})
    for i, row in enumerate(lines):
        if i in grid:
            out.append(cells(row, grid[i]))
            continue
        line, end = " " * min(round((row[0][0] - start) / wide), 24), row[0][0]
        for p in row:
            if p is not row[0]:
                line += " " * max(1, min(round((p[0] - end) / wide), 4))
            line, end = line + p[4], p[2]
        out.append(line)
    return out


def boxes(pieces):
    """The pieces in reading order, on one line."""
    return json.dumps([[round(v, 1) for v in p[:4]] + [p[4]] for row in rows(pieces) for p in row])


def main(picture, want=""):
    logging.disable(logging.CRITICAL)
    # from 1.29 on its engine reports to Microsoft; read when it is imported
    os.environ["ORT_DISABLE_TELEMETRY"] = "1"
    from rapidocr import RapidOCR

    threads = min(8, os.cpu_count() or 1)
    found = RapidOCR(params={"EngineConfig.onnxruntime.intra_op_num_threads": threads})(picture, use_cls=False)
    pieces = []
    for box, words in zip(found.boxes if found.boxes is not None else [], found.txts or []):
        xs, ys = [float(p[0]) for p in box], [float(p[1]) for p in box]
        pieces.append((min(xs), min(ys), max(xs), max(ys), words))
    if want == "boxes":
        print(boxes(pieces))
    print("\n".join(text(pieces)))
    # for kestrel: how sure it is, from 0 to 1
    print("sure", round(sum(found.scores or [0]) / len(found.scores or [0]), 3), file=sys.stderr)


if __name__ == "__main__":
    main(*sys.argv[1:3])
