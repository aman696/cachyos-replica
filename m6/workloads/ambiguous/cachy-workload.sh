set -e
# zen-browser-bin depends on the virtual ttf-font, provided by noto-fonts, ttf-bitstream-vera, ttf-dejavu and ttf-liberation;
# nothing else in the closure picks one. This was the only real provider ambiguity on this host (2026-12-19).
zen-browser --version > version.txt
echo 'zen ok' > result.txt
