"""Unit tests of strata-cache.py. Run: python3 -I scripts/test_strata_cache.py"""
import importlib.util
import os

spec = importlib.util.spec_from_file_location("strata_cache", os.path.join(os.path.dirname(os.path.abspath(__file__)), "strata-cache.py"))
cache = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cache)


def line(reused, read, reply):
    return (f"strata serve: prompt {reused + read} tokens = {reused} reused + {read} read in 904 ms (739.2 tok/s), "
            f"{reply} generated in 705 ms (83.7 tok/s), drafts accepted 38 of 39, 2 checkpoints")


def check(name, got, want):
    assert got == want, f"{name}: {got} instead of {want}"
    print("PASS", name)


log = [line(0, 3500, 100), "strata serve: suffix drafts: 2 windows", line(3599, 60, 300), line(3655, 400, 50), line(2853, 700, 20), line(0, 90, 5)]
check("kinds", [r[0] for r in cache.rows(log)], ["first", "goes on", "reply", "earlier", "earlier"])
check("numbers", list(cache.rows(log))[1], ("goes on", 3659, 3599, 60, 0.904, 300, 0.705))
check("nothing to read", list(cache.rows(["strata serve: prompt chunk auto: 5632 tokens, a 8-slot ring"])), [])
