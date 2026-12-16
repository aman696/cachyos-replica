jq --version
printf '#include <yaml.h>\nint main(void){return 0;}\n' > y.c; gcc -c y.c -o y.o
printf 'int main(void){return 0;}\n' > p.c; gcc p.c -o p -lpng
python3 -c 'import ctypes; ctypes.CDLL("libyaml-0.so.2")'
python3 -c 'import attrs'
node -e "require('semver')"
pkg-config --cflags libpng
codium --version
cachy-no-such-tool --help
exit 0
