CFLAGS ?= -O2 -Wall -Wextra -Werror

tally: src/tally.c src/fnv.c src/fnv.h
	$(CC) $(CFLAGS) -o $@ src/tally.c src/fnv.c

test: tally
	python3 tests/run_tests.py

clean:
	rm -f tally

.PHONY: test clean
