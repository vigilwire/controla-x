#!/bin/bash
# First write test on an Elite Series 2. Run with sudo.
# A: writes one unused page back unchanged. B: dims the light of profile 3,
# checks that it survives switching off, then puts everything back.
# Usage: write-test.sh <folder for the safety copy>
set -u
PAGES="20 21 22 23 24 25 26 27 28 29 2a 2b"
OUT=${1:?folder for the safety copy}
find_dir() { [ -n "${FAKE:-}" ] && DIR=$FAKE || DIR=$(ls -d /sys/bus/xone-gip/devices/gip*.0/profiles 2>/dev/null | head -1); [ -n "$DIR" ] && [ -e "$DIR/page_20" ]; }
raw() { cat "$DIR/page_$1" 2>/dev/null; }
page() { local r; r=$(raw "$1"); echo "${r:6}"; }
put() { # page, data
  if [ -n "${FAKE:-}" ]; then printf '00%s%02x%s\n' "$1" $((${#2} / 2)) "$2" > "$DIR/page_$1"
  else printf '%s\n' "$2" > "$DIR/page_$1"; fi
}
ask() { echo; read -rp ">> $1 Then press Enter. " _ </dev/tty; }
same() { # pages that differ from the safety copy, none = all the same
  local p bad=""
  for p in $PAGES; do [ "$(page "$p")" = "${SAVED[$p]}" ] || bad="$bad $p"; done
  echo "$bad"
}
marked() { local p; for p in 20 22 24; do [ "$(raw $p | cut -c1-2)" = 80 ] && echo $p; done; }
check_mark() {
  local now; now=$(marked)
  if [ -z "$BEFORE" ]; then echo "WARN  no profile is marked as selected, nothing to compare"
  elif [ "$now" = "$BEFORE" ]; then echo "OK    selected profile did not change (page $now)"
  else echo "WARN  selected profile changed: $BEFORE -> $now"; fi
}
declare -A SAVED
DIRTY=0
restore() {
  [ $DIRTY = 1 ] || return
  echo "Putting profile 3 back..."
  find_dir && put 24 "${SAVED[24]}"
  if [ "$(page 24)" = "${SAVED[24]}" ]; then DIRTY=0; echo "OK    profile 3 is as before"
  else echo "FAIL  profile 3 is NOT restored. The safety copy is $COPY"; fi
}
trap restore EXIT
trap 'exit 1' INT TERM

find_dir || { echo "FAIL  no Elite 2 connected"; exit 1; }
[ -n "${FAKE:-}" ] || [ "$(stat -c %a "$DIR/page_20")" = 644 ] || { echo "FAIL  this driver cannot write"; exit 1; }
COPY="$OUT/before-write-$(date +%Y%m%d-%H%M%S).txt"
for p in $PAGES; do
  SAVED[$p]=$(page "$p"); want=$(( 0x$p % 2 ? 86 : 112 ))
  [ ${#SAVED[$p]} = $want ] || { echo "FAIL  page $p could not be read"; exit 1; }
  echo "$p ${SAVED[$p]}" >> "$COPY" || exit 1
done
[ -z "$(same)" ] || { echo "FAIL  two reads differ"; exit 1; }
[ -n "${SUDO_UID:-}" ] && chown "$SUDO_UID:${SUDO_GID:-$SUDO_UID}" "$COPY"
BEFORE=$(marked)
echo "OK    safety copy: $COPY"
LINK=$(d=$(readlink -f "$DIR"); while [ "$d" != / ]; do
  [ -e "$d/driver" ] && case $(basename "$(readlink -f "$d/driver")") in xone-dongle) echo wireless; break;; xone-wired) echo cable; break;; esac
  d=$(dirname "$d"); done)
echo "INFO  connected by: ${LINK:-unknown}"

echo; echo "TEST A: write page 2b back exactly as it is"
put 2b "${SAVED[2b]}" || { echo "FAIL  the controller did not accept it. Nothing changed: '$(same)'"; exit 1; }
bad=$(same); [ -z "$bad" ] || { echo "FAIL  pages that changed:$bad"; exit 1; }
echo "OK    accepted, all 12 pages are the same"
check_mark

echo; echo "TEST B: light of profile 3 from $((0x${SAVED[24]:88:2}))% to 20%"
NEW="${SAVED[24]:0:88}14${SAVED[24]:90}"
DIRTY=1
put 24 "$NEW" || { echo "FAIL  not accepted"; exit 1; }
[ "$(page 24)" = "$NEW" ] && [ "$(same)" = " 24" ] || { echo "FAIL  read back is not what was written:$(same)"; exit 1; }
echo "OK    stored, only page 24 changed"
check_mark
ask "Choose profile 3 on the controller. Is its light dimmer? Remember it, and go back to your usual profile."
ask "Hold the Xbox button until the controller is off, switch it on again and wait until it is connected."
for _ in $(seq 20); do find_dir && [ -n "$(page 24)" ] && break; sleep 1; done
if [ "$(page 24)" = "$NEW" ]; then echo "OK    the change survived switching off"
else echo "WARN  the change did not survive switching off"; fi
restore
bad=$(same); [ -z "$bad" ] && echo "OK    all 12 pages are as they were at the start" || { echo "FAIL  pages that differ:$bad"; exit 1; }
echo; echo "Done. The light must have been dimmer, and there must be no WARN or FAIL line above."
