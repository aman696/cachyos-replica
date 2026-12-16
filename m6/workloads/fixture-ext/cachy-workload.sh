set -e
make
make test
./tally tests/data/a.txt > got.txt
./tally tests/data/a.txt > again.txt
diff -u got.txt again.txt
gzip -9 -c got.txt > got.txt.gz
gzip -t got.txt.gz
