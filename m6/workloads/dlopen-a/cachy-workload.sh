set -e
gcc -O2 loader.c -o loader
./loader libs.txt
