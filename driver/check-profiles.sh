#!/bin/bash
# Reads the 12 profile pages of a connected Elite Series 2 (read only, no root)
# and compares them with an earlier probe log, if one is given.
LOG=${1:-}
DIR=$(ls -d /sys/bus/xone-gip/devices/gip*.0/profiles 2>/dev/null | head -1)
[ -n "$DIR" ] && [ -e "$DIR/page_20" ] || { echo "FAIL: no Elite 2 connected, or the driver is too old"; exit 1; }
fail=0
for p in 20 21 22 23 24 25 26 27 28 29 2a 2b; do
  start=$(date +%s%N)
  if ! got=$(cat "$DIR/page_$p" 2>&1); then echo "FAIL  page $p: ${got##*: }"; fail=1; continue; fi
  ms=$(( ($(date +%s%N) - start) / 1000000 ))
  note="not compared"
  if [ -n "$LOG" ]; then
    # Log lines are "data=02" + flags (2 digits) + page and the rest.
    old=$(grep -o "data=02..$p[0-9a-f]*" "$LOG" | head -1 | cut -c10-)
    if [ -z "$old" ]; then note="never answered before"
    elif [ "$old" = "${got:2}" ]; then note="same as before"
    else note="DIFFERENT from before"; fail=1; fi
  fi
  echo "OK    page $p: $(( ${#got} / 2 - 3 )) bytes in $ms ms, flags ${got:0:2}, $note"
done
exit $fail
