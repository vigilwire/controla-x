// SPDX-License-Identifier: GPL-2.0-only
/*
 * Userspace test for xpadneo's power.h (from bluetooth/xpadneo-log.patch):
 * the battery and reason texts of the "controller gone" line.
 * run.sh extracts the header and builds this file with sanitizers.
 */

#include <stdio.h>
#include <string.h>

#include "power.h"

static int failures;
static long checks;

#define CHECK(cond, ...)                                   \
	do {                                               \
		checks++;                                  \
		if (!(cond)) {                             \
			failures++;                        \
			if (failures <= 20) {              \
				printf("FAIL %s:%d: ", __func__, __LINE__); \
				printf(__VA_ARGS__);       \
				printf("\n");              \
			}                                  \
		}                                          \
	} while (0)

/*
 * Written from the flag layout, not from the header: bit 7 online,
 * bits 2-3 power mode (0 is no battery), bits 0-1 the level.
 */
static const char *want_battery(unsigned int flags)
{
	static const char *const names[] = { "low", "normal", "high", "full" };

	if (!(flags & 0x80) || !(flags & 0x0c))
		return "unknown";
	return names[flags & 0x03];
}

static void test_battery(void)
{
	unsigned int f;

	for (f = 0; f < 256; f++)
		CHECK(strcmp(xpadneo_power_level_text(f), want_battery(f)) == 0,
		      "flags 0x%02x: %s, want %s", f,
		      xpadneo_power_level_text(f), want_battery(f));

	/* the level index the battery class maps: -1 or 0..3 */
	for (f = 0; f < 256; f++) {
		int level = xpadneo_power_level(f);

		if (strcmp(want_battery(f), "unknown") == 0)
			CHECK(level == -1, "flags 0x%02x: level %d", f, level);
		else
			CHECK(level == (int)(f & 0x03), "flags 0x%02x: level %d", f, level);
	}

	/* a few by hand */
	CHECK(strcmp(xpadneo_power_level_text(0x85), "normal") == 0, "battery normal");
	CHECK(strcmp(xpadneo_power_level_text(0x87), "full") == 0, "battery full");
	CHECK(strcmp(xpadneo_power_level_text(0x80), "unknown") == 0, "USB only");
	CHECK(strcmp(xpadneo_power_level_text(0x07), "unknown") == 0, "offline");
	CHECK(strcmp(xpadneo_power_level_text(0x00), "unknown") == 0, "no report");
}

static void test_reason(void)
{
	const char *off = "switched off itself";
	const char *lost = "connection ended without a goodbye";
	unsigned int f;

	for (f = 0; f < 256; f++) {
		const char *want = (f & 0x80) ? lost : off;

		CHECK(strcmp(xpadneo_power_gone_reason(true, f), want) == 0,
		      "known flags 0x%02x: %s", f, xpadneo_power_gone_reason(true, f));
		/* no power report taken: the zeroed flags say nothing */
		CHECK(strcmp(xpadneo_power_gone_reason(false, f), lost) == 0,
		      "unknown flags 0x%02x: %s", f, xpadneo_power_gone_reason(false, f));
	}
}

int main(void)
{
	test_battery();
	test_reason();

	if (failures) {
		printf("xpadneo power: %d of %ld checks failed\n", failures, checks);
		return 1;
	}
	printf("xpadneo power: %ld checks passed\n", checks);
	return 0;
}
