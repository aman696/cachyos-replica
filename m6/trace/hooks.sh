# Loaded through BASH_ENV by non-interactive bash in the discovery guest: log commands that were not found.
command_not_found_handle() {
  printf '%s\n' "$1" >> "${CACHY_MISSING_LOG:-/dev/null}"
  printf 'bash: %s: command not found\n' "$1" >&2
  return 127
}
