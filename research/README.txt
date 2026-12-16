CachyOS / Docker-style agent isolation     16 December 2026

Read CachyOS-MicroVM-Study.md first. Evidence.csv is a secondary index.
results.json and python-results.json contain the recorded comparisons.
replay.py and python-replay.py test fixed, synthetic compression workloads.
Neither script is a general agent launcher or a secure wrapper for untrusted code.

To reproduce on a compatible x86-64 CachyOS system with Bubblewrap user
namespaces, Python 3.14, xz, glibc, binutils and pacman available, run as an
ordinary user in a terminal. No GPU, network, installation or boot changes needed.

    python3 -I -B replay.py
    python3 -I -B python-replay.py

The scripts create and discard temporary copies of trusted system binaries
and libraries, then write results to standard output. Input data is generated
locally. Files, hashes and sizes can change with installed packages.
A missing bz2 module on the first replay is an intentional negative control.
The Python harness assumes the Arch loader layout, known interpreter landmarks,
and a compatible standard library. Incompatible systems may fail these checks.
