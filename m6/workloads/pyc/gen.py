# Writes a C source for a shared library; the build happens with gcc called from Python.
import subprocess, sys
open('fast.c', 'w').write('long tri(long n){long s=0;for(long i=1;i<=n;i++)s+=i;return s;}\n')
subprocess.run(['gcc', '-O2', '-shared', '-fPIC', '-o', 'libfast.so', 'fast.c'], check=True)
