set -e
jq -c -n '{tool: "jq", ok: true}' > result.txt
printf '#include <yaml.h>\n#include <stdio.h>\nint main(void){printf("yaml %s\\n", yaml_get_version_string());return 0;}\n' > y.c
gcc -O2 y.c -o y -lyaml
./y >> result.txt
