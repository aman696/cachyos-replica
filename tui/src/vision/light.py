"""The text in one picture, on stdout, with RapidOCR (small models on the CPU, no GPU, no network).

kestrel runs this in RapidOCR's own Python as a helper without network: `python -I -c THIS PICTURE`. The library gives
pieces of text with their places; here they become lines, column by column, and code keeps its indentation.
"""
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


def text(pieces):
    if not pieces:
        return []
    high = statistics.median(p[3] - p[1] for p in pieces)
    cut = gutter(pieces, high)
    if cut is not None:
        return text([p for p in pieces if p[0] < cut]) + [""] + text([p for p in pieces if p[0] >= cut])
    wide = statistics.median((p[2] - p[0]) / max(len(p[4]), 1) for p in pieces) or 1
    start = min(p[0] for p in pieces)
    out = []
    for row in rows(pieces):
        line, end = " " * min(round((row[0][0] - start) / wide), 24), row[0][0]
        for p in row:
            if p is not row[0]:
                line += " " * max(1, min(round((p[0] - end) / wide), 4))
            line, end = line + p[4], p[2]
        out.append(line)
    return out


def main(picture):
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
    print("\n".join(text(pieces)))
    # for kestrel: how sure it is, from 0 to 1
    print("sure", round(sum(found.scores or [0]) / len(found.scores or [0]), 3), file=sys.stderr)


if __name__ == "__main__":
    main(sys.argv[1])
