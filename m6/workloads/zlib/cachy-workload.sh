set -e
tar xzf zlib-1.4.tar.gz
cd zlib-1.4
./configure
make -j2
make test
