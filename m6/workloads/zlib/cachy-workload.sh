set -e
tar xzf zlib-1.4.tar.gz
cd zlib-1.4
./configure
make -j2
make test
for i in $(seq 200); do printf 'cachy zlib roundtrip %d\n' "$i"; done > data.txt
./minigzip < data.txt > data.gz
./minigzip -d < data.gz > back.txt
[ "$(sha256sum < data.txt)" = "$(sha256sum < back.txt)" ]
sha256sum back.txt > ../result.txt
