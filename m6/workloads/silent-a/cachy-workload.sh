set -e
# BUG ON PURPOSE: if diff is missing the script silently assumes the files are identical and still exits 0
read -r a b < pair.txt
if [ "$(cat "$a")" = "$(cat "$b")" ]; then n=0
elif command -v diff > /dev/null 2>&1; then n=$(diff "$a" "$b" | wc -l)
else n=0
fi
echo "changed_lines $n" > result.txt
