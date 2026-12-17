"""Run a test script as if the host had NCPU cores, without modifying the code under test.
Small CI runners (2 cores) cannot satisfy cachy's "keep one host core free" rule with the tests' 2-CPU sample
manifest; this simulates a larger host for os.cpu_count() only. The frozen release is not touched.
Usage: python3 -I -B scripts/cpu_fixture.py NCPU path/to/test.py"""
import os, runpy, sys
n, script = int(sys.argv[1]), os.path.abspath(sys.argv[2])
if not 1 <= n <= 1024: sys.exit('NCPU out of range')
os.cpu_count = lambda: n
sys.argv = [script]
print(f'# CPU fixture: os.cpu_count() = {n} (real: {len(os.sched_getaffinity(0))})')
runpy.run_path(script, run_name='__main__')
