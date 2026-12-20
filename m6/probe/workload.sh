#!/usr/bin/bash
# Workload with known file accesses, run under fanotify_probe in the guest. Each line of /tmp/fp/expect.txt:
# NAME PATH VISIBLE(yes|no: whether an open-based tracer can be expected to see it)
cd /tmp/fp/w || exit 1
E=/tmp/fp/expect.txt
cat /usr/include/ctype.h > /dev/null;                         echo "cat-read /usr/include/ctype.h yes" >> $E
/usr/bin/true;                                               echo "exec /usr/bin/true yes" >> $E
printf '#include <stdio.h>\nint main(void){puts("hi");return 0;}\n' > h.c
gcc -O2 -o h h.c && ./h > /dev/null;                         echo "gcc-header /usr/include/stdio.h yes" >> $E
echo "gcc-exec-as /usr/bin/as yes" >> $E; echo "gcc-exec-ld /usr/bin/ld yes" >> $E
echo "gcc-libc /usr/lib/libc.so.6 yes" >> $E
cc1=$(gcc -print-prog-name=cc1); echo "gcc-cc1 $cc1 yes" >> $E
python3 -c 'import json' ;                                   echo "py-import-dir /usr/lib/$(readlink /usr/bin/python3 | sed 's/^.*\(python3\.[0-9]*\).*$/\1/')/json yes" >> $E
python3 -c 'import ctypes; ctypes.CDLL("libz.so.1")';        echo "dlopen /usr/lib/libz.so.1 yes" >> $E
python3 -c 'import mmap; f=open("/usr/include/errno.h","rb"); m=mmap.mmap(f.fileno(),0,prot=mmap.PROT_READ); m[:10]'
                                                             echo "mmap /usr/include/errno.h yes" >> $E
printf '#!/usr/bin/gawk -f\nBEGIN{exit 0}\n' > s.awk; chmod +x s.awk; ./s.awk; echo "shebang-interp /usr/bin/gawk yes" >> $E
stat /usr/include/fcntl.h > /dev/null;                       echo "stat-only /usr/include/fcntl.h no" >> $E
python3 -c 'import os; os.close(os.open("/usr/include/signal.h", os.O_PATH))'; echo "o-path /usr/include/signal.h no" >> $E
cat /usr/include/cachy-missing.h 2>/dev/null;                echo "missing /usr/include/cachy-missing.h no" >> $E
echo '/* x */' >> /usr/include/time.h; cat /usr/include/time.h > /dev/null; echo "copy-up-then-read /usr/include/time.h ?" >> $E
exit 0
