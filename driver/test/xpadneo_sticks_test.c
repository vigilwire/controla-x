// SPDX-License-Identifier: GPL-2.0-only
/*
 * Userspace test for xpadneo's sticks_report.h (from
 * bluetooth/xpadneo-sticks.patch): the four stick values out of input
 * report 1 and back. run.sh extracts the headers and builds this file with
 * sanitizers.
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "sticks_report.h"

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

/* report sizes upstream knows for report 1, and a few around them */
static const int sizes[] = { 9, 16, 17, 18, 20, 21, 39, 55, 56 };

/* a report of @size with the sticks set from @u (unsigned, as sent) */
static u8 *make_report(int size, const unsigned int u[STICKS_AXES], unsigned int seed)
{
	u8 *r = malloc(size);
	int i;

	for (i = 0; i < size; i++)
		r[i] = (u8)(seed * 31 + i * 7 + 3);
	r[0] = 0x01;
	for (i = 0; i < STICKS_AXES && 2 + 2 * i < size; i++) {
		r[1 + 2 * i] = (u8)u[i];
		r[2 + 2 * i] = (u8)(u[i] >> 8);
	}
	return r;
}

/* what the driver does with one report, the same steps as sticks.c */
static void driver_report(const struct sticks_cal *c, u8 *data, int size)
{
	s32 v[STICKS_AXES];

	if (!xpadneo_sticks_get(data, size, v))
		return;
	sticks_apply(c, v);
	xpadneo_sticks_put(data, size, v);
}

static void test_fixed_points(void)
{
	const unsigned int u[STICKS_AXES] = { 0x0000, 0x8000, 0xffff, 0x1234 };
	u8 *r = make_report(9, u, 1);
	s32 v[STICKS_AXES];

	CHECK(xpadneo_sticks_get(r, 9, v), "9 bytes are enough");
	CHECK(v[STICKS_X] == -32768, "X %d", v[STICKS_X]);
	CHECK(v[STICKS_Y] == 0, "Y %d", v[STICKS_Y]);
	CHECK(v[STICKS_RX] == 32767, "RX %d", v[STICKS_RX]);
	CHECK(v[STICKS_RY] == 0x1234 - 32768, "RY %d", v[STICKS_RY]);
	free(r);
}

/* defaults: every value of every axis, at every size, gives the same bytes */
static void test_defaults(void)
{
	struct sticks_cal c;
	unsigned int s, a, x, u[STICKS_AXES];
	int bad = 0;

	sticks_default(&c);
	for (s = 0; s < sizeof(sizes) / sizeof(sizes[0]); s++) {
		for (a = 0; a < STICKS_AXES; a++) {
			for (x = 0; x < 65536; x++) {
				u8 *r, *want;

				u[0] = 0x8000;
				u[1] = 0x7fff;
				u[2] = 0x0001;
				u[3] = 0xfffe;
				u[a] = x;
				r = make_report(sizes[s], u, x);
				want = make_report(sizes[s], u, x);
				driver_report(&c, r, sizes[s]);
				if (memcmp(r, want, sizes[s]) != 0 && bad++ < 5)
					CHECK(0, "size %d axis %u value %u changed", sizes[s], a, x);
				free(r);
				free(want);
			}
		}
	}
	CHECK(bad == 0, "%d reports changed with the defaults", bad);
}

/* a correction: the same as sticks_apply, only bytes 1 to 8 change */
static void test_correction(void)
{
	struct sticks_cal c;
	unsigned int s, x, i, u[STICKS_AXES];
	s32 want[STICKS_AXES];
	int bad = 0;

	sticks_default(&c);
	c.center[STICKS_X] = 1200;
	c.low[STICKS_X] = -30000;
	c.high[STICKS_X] = 29000;
	c.center[STICKS_Y] = -800;
	c.center[STICKS_RX] = 300;
	c.high[STICKS_RY] = 25000;
	c.zone[STICKS_LEFT] = 8;
	c.zone[STICKS_RIGHT] = 3;
	CHECK(sticks_valid(&c), "test correction is valid");

	for (s = 0; s < sizeof(sizes) / sizeof(sizes[0]); s++) {
		for (x = 0; x < 65536; x += 7) {
			u8 *r, *orig;
			s32 got[STICKS_AXES];

			u[0] = x;
			u[1] = 65535 - x;
			u[2] = (x * 3) & 0xffff;
			u[3] = (x * 5 + 999) & 0xffff;
			r = make_report(sizes[s], u, x);
			orig = make_report(sizes[s], u, x);

			for (i = 0; i < STICKS_AXES; i++)
				want[i] = (s32)u[i] - 32768;
			sticks_apply(&c, want);

			driver_report(&c, r, sizes[s]);
			xpadneo_sticks_get(r, sizes[s], got);
			if (memcmp(got, want, sizeof(got)) != 0 && bad++ < 5)
				CHECK(0, "size %d x %u: %d %d %d %d", sizes[s], x,
				      got[0], got[1], got[2], got[3]);
			if ((r[0] != orig[0] ||
			     memcmp(r + 9, orig + 9, sizes[s] - 9) != 0) && bad++ < 5)
				CHECK(0, "size %d x %u: bytes outside the sticks changed",
				      sizes[s], x);
			free(r);
			free(orig);
		}
	}
	CHECK(bad == 0, "%d corrected reports wrong", bad);
}

/* too short: nothing read, nothing written, no read past the end */
static void test_short(void)
{
	struct sticks_cal c;
	const unsigned int u[STICKS_AXES] = { 0x0100, 0xf000, 0x2000, 0xe000 };
	int size;

	sticks_default(&c);
	c.center[STICKS_X] = 4000;
	c.zone[STICKS_LEFT] = 20;

	/* the ID and four times 16 bit, not taken from the header */
	CHECK(XPADNEO_STICKS_REPORT_MIN == 9, "minimum %d", XPADNEO_STICKS_REPORT_MIN);
	for (size = 0; size < 9; size++) {
		u8 *r = make_report(size ? size : 1, u, 5);
		u8 *orig = make_report(size ? size : 1, u, 5);
		s32 v[STICKS_AXES] = { 11, 22, 33, 44 };

		CHECK(!xpadneo_sticks_get(r, size, v), "size %d read", size);
		CHECK(v[0] == 11 && v[3] == 44, "size %d values touched", size);
		driver_report(&c, r, size);
		xpadneo_sticks_put(r, size, v);
		CHECK(memcmp(r, orig, size ? size : 1) == 0, "size %d changed", size);
		free(r);
		free(orig);
	}
}

int main(void)
{
	test_fixed_points();
	test_defaults();
	test_correction();
	test_short();

	if (failures) {
		printf("xpadneo sticks: %d of %ld checks failed\n", failures, checks);
		return 1;
	}
	printf("xpadneo sticks: %ld checks passed\n", checks);
	return 0;
}
