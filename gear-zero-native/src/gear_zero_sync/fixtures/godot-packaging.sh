#!/bin/sh
case "$*" in
  *--version*) echo '4.7.stable.official.5b4e0cb0f';;
  *--help*) echo '(this build = editor)';;
  *--import*)
    echo import >> calls
    if [ -f tamper-leaderboards ]; then echo '{"tampered":true}' > gear-zero-leaderboards.json; fi
    if [ ! -f imported ] || [ -f persistent ]; then
      cat diagnostics >&2
      mkdir -p .godot/imported
      if [ ! -f missing-cache ]; then touch .godot/imported/font.otf-test.fontdata; fi
      touch imported
      if [ -f nonzero ]; then exit 1; fi
    fi;;
  *--export-release*)
    echo export >> calls
    if [ -f export-error ]; then echo 'SCRIPT ERROR: export failed' >&2; fi
    if [ -f tamper-leaderboards ]; then echo '{"stray":true}' > "$(dirname "$6")/gear-zero-leaderboards.json"; fi
    if [ -f stray-leaderboards-dir ]; then mkdir -p "$(dirname "$6")/gear-zero-leaderboards.json/inner"; fi
    echo '<html>game</html>' > "$6";;
esac
