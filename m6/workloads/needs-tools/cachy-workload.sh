set -e
jq -c -n '{tool: "jq", ok: true}' > result.txt
cat > y.c <<'C'
#include <yaml.h>
#include <stdio.h>
int main(void){printf("yaml %s\n", yaml_get_version_string());return 0;}
C
gcc -O2 y.c -o y -lyaml
./y >> result.txt
