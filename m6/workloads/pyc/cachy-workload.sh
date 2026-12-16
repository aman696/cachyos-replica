set -e
python3 gen.py
make
python3 test.py
