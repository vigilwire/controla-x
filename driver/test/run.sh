#!/bin/sh
# Builds and runs the userspace tests of driver/pc_settings.h,
# driver/sticks.h and xpadneo's power.h, sticks_report.h and settings_report.h,
# each header taken from its patch so that the tests always check the patches,
# checks that both drivers carry the same sticks.h and pc_settings.h, and
# checks the fixed cases of the Rust stick correction.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# run_test <patch> <header> <test> [folder of the header in the patch]
#          [another header the first one includes]
run_test() {
	dir=${4:-driver}
	mkdir "$tmp/$3"
	# outside any git work tree, so git apply can't skip the file
	(cd "$tmp/$3" && git apply --include="$dir/$2" \
		${5:+--include="$dir/$5"} "$here/../$1")
	if [ ! -f "$tmp/$3/$dir/$2" ]; then
		echo "$2 not found in $1" >&2
		exit 1
	fi

	${CC:-cc} -std=gnu11 -O1 -g -Wall -Wextra -Werror \
		-fsanitize=address,undefined -fno-sanitize-recover=all \
		-I "$tmp/$3/$dir" -o "$tmp/$3/$3" "$here/$3.c" -lm
	"$tmp/$3/$3"
}

run_test xone-pc-settings.patch pc_settings.h pc_settings_test
run_test xone-sticks.patch sticks.h sticks_test
run_test bluetooth/xpadneo-log.patch power.h xpadneo_power_test \
	hid-xpadneo/src/xpadneo
run_test bluetooth/xpadneo-sticks.patch sticks_report.h xpadneo_sticks_test \
	hid-xpadneo/src/xpadneo sticks.h

# Both drivers must carry the same stick correction, byte for byte.
if cmp -s "$tmp/sticks_test/driver/sticks.h" \
	"$tmp/xpadneo_sticks_test/hid-xpadneo/src/xpadneo/sticks.h"; then
	echo "sticks.h is the same in xone-sticks.patch and xpadneo-sticks.patch"
else
	echo "sticks.h differs between xone-sticks.patch and xpadneo-sticks.patch" >&2
	exit 1
fi

run_test bluetooth/xpadneo-settings.patch settings_report.h xpadneo_settings_test \
	hid-xpadneo/src/xpadneo pc_settings.h

# Both drivers must carry the same PC settings, byte for byte.
if cmp -s "$tmp/pc_settings_test/driver/pc_settings.h" \
	"$tmp/xpadneo_settings_test/hid-xpadneo/src/xpadneo/pc_settings.h"; then
	echo "pc_settings.h is the same in xone-pc-settings.patch and xpadneo-settings.patch"
else
	echo "pc_settings.h differs between xone-pc-settings.patch and xpadneo-settings.patch" >&2
	exit 1
fi

# The fixed cases of the Rust test must be what the driver's header gives.
# With --update they are written anew.
cases="$here/../../crates/core/tests/data/stickfix-cases.txt"
${CC:-cc} -std=gnu11 -O1 -g -Wall -Wextra -Werror \
	-fsanitize=address,undefined -fno-sanitize-recover=all \
	-I "$tmp/sticks_test/driver" -o "$tmp/stickfix_cases" \
	"$here/stickfix_cases.c"
"$tmp/stickfix_cases" > "$tmp/cases.txt"
if [ "${1:-}" = --update ]; then
	cp "$tmp/cases.txt" "$cases"
fi
if cmp -s "$tmp/cases.txt" "$cases"; then
	echo "$(wc -l < "$cases") cases of the Rust test match the header"
else
	echo "crates/core/tests/data/stickfix-cases.txt differs from the header" >&2
	exit 1
fi
