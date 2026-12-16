set -e
make
make test
# volatile files: must never appear in a trace (only the lower-filesystem originals may)
cp /usr/include/assert.h /tmp/cachy-volatile.h && cat /tmp/cachy-volatile.h > /dev/null
cp /usr/bin/true ./local-true && ./local-true
cp /usr/bin/true /tmp/cachy-true && /tmp/cachy-true
