// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Userspace test for driver/sticks.h (from xone-sticks.patch).
 * run.sh extracts the header and builds this file with sanitizers.
 */

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "sticks.h"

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

/* the four values the driver reports, the same steps as gamepad.c */
static void driver_axes(const struct sticks_cal *c, const unsigned int raw[4],
			s32 out[4])
{
	out[STICKS_X] = (s16)raw[0];
	out[STICKS_Y] = ~(s16)raw[1];
	out[STICKS_RX] = (s16)raw[2];
	out[STICKS_RY] = ~(s16)raw[3];
	sticks_apply(c, out);
}

/* the old driver: X, Y, RX, RY from the packet words */
static void old_axes(const unsigned int raw[4], int out[4])
{
	out[0] = (s16)raw[0];
	out[1] = ~(s16)raw[1];
	out[2] = (s16)raw[2];
	out[3] = ~(s16)raw[3];
}

static void test_defaults(void)
{
	struct sticks_cal c;
	unsigned int v, raw[4];
	s32 got[4];
	int want[4], i, bad = 0;

	sticks_default(&c);
	CHECK(sticks_valid(&c), "defaults are valid");

	for (v = 0; v < 65536; v++) {
		/* every value on every axis, the other axes moving too */
		raw[0] = v;
		raw[1] = (v * 7 + 1) & 0xffff;
		raw[2] = 0xffff - v;
		raw[3] = (v * 13 + 0x8000) & 0xffff;
		old_axes(raw, want);
		driver_axes(&c, raw, got);
		for (i = 0; i < 4; i++)
			bad += got[i] != want[i];

		raw[0] = raw[1] = raw[2] = raw[3] = v;
		old_axes(raw, want);
		driver_axes(&c, raw, got);
		for (i = 0; i < 4; i++)
			bad += got[i] != want[i];
	}
	CHECK(!bad, "%d values differ from the old driver", bad);
}

/* one axis over all 65,536 values: ends, center, never down, in range */
static void check_axis(s32 center, s32 low, s32 high)
{
	s32 v, out, prev = STICKS_MIN;
	int bad_range = 0, bad_down = 0, bad_out = 0;

	CHECK(sticks_axis(center, center, low, high) == 0,
	      "center %d gives 0", center);
	CHECK(sticks_axis(low, center, low, high) == STICKS_MIN,
	      "low %d (center %d) gives -32768", low, center);
	CHECK(sticks_axis(high, center, low, high) == STICKS_MAX,
	      "high %d (center %d) gives 32767", high, center);

	for (v = STICKS_MIN; v <= STICKS_MAX; v++) {
		out = sticks_axis(v, center, low, high);
		bad_range += out < STICKS_MIN || out > STICKS_MAX;
		bad_down += out < prev;
		bad_out += (v <= low && out != STICKS_MIN) ||
			   (v >= high && out != STICKS_MAX);
		prev = out;
	}
	CHECK(!bad_range, "c %d l %d h %d: %d out of range", center, low,
	      high, bad_range);
	CHECK(!bad_down, "c %d l %d h %d: %d going down", center, low, high,
	      bad_down);
	CHECK(!bad_out, "c %d l %d h %d: %d not full past the ends", center,
	      low, high, bad_out);
}

static void test_corners(void)
{
	static const s32 centers[] = { -8192, -8191, -1, 0, 1, 8191, 8192 };
	struct sticks_cal c;
	unsigned int i, j, k, a;
	s32 lows[2], highs[2];

	for (i = 0; i < sizeof(centers) / sizeof(centers[0]); i++) {
		lows[0] = STICKS_MIN;
		lows[1] = centers[i] - STICKS_REACH_MIN;
		highs[0] = centers[i] + STICKS_REACH_MIN;
		highs[1] = STICKS_MAX;
		for (j = 0; j < 2; j++) {
			for (k = 0; k < 2; k++) {
				sticks_default(&c);
				for (a = 0; a < STICKS_AXES; a++) {
					c.center[a] = (s16)centers[i];
					c.low[a] = (s16)lows[j];
					c.high[a] = (s16)highs[k];
				}
				CHECK(sticks_valid(&c), "corner %d %d %d valid",
				      centers[i], lows[j], highs[k]);
				check_axis(centers[i], lows[j], highs[k]);
			}
		}
	}
}

/* a small random generator, the same numbers every run */
static u32 rnd_state = 12345;

static u32 rnd(void)
{
	rnd_state = rnd_state * 1103515245u + 12345u;
	return rnd_state >> 8;
}

static s32 rnd_in(s32 lo, s32 hi)
{
	return lo + (s32)(rnd() % (u32)(hi - lo + 1));
}

static void test_random_axes(void)
{
	s32 center, low, high;
	int n;

	for (n = 0; n < 100; n++) {
		center = rnd_in(-STICKS_CENTER_LIMIT, STICKS_CENTER_LIMIT);
		low = rnd_in(STICKS_MIN, center - STICKS_REACH_MIN);
		high = rnd_in(center + STICKS_REACH_MIN, STICKS_MAX);
		check_axis(center, low, high);
	}
}

/* each axis uses its own values: X, Y, RX, RY are not mixed up */
static void test_axis_order(void)
{
	struct sticks_cal c;
	s32 v[4], want;
	int a, t;

	sticks_default(&c);
	for (a = 0; a < STICKS_AXES; a++) {
		c.center[a] = (s16)(1000 * (a + 1));
		c.low[a] = (s16)(-30000 + 500 * a);
		c.high[a] = (s16)(31000 - 700 * a);
	}
	CHECK(sticks_valid(&c), "order test values valid");

	for (t = STICKS_MIN; t <= STICKS_MAX; t += 7) {
		v[0] = v[1] = v[2] = v[3] = t;
		sticks_apply(&c, v);
		for (a = 0; a < STICKS_AXES; a++) {
			want = sticks_axis(t, c.center[a], c.low[a], c.high[a]);
			CHECK(v[a] == want, "axis %d at %d: %d, not %d", a, t,
			      v[a], want);
		}
	}

	/* the still zone of the left stick does not touch the right one */
	sticks_default(&c);
	c.zone[STICKS_LEFT] = 30;
	v[0] = v[1] = v[2] = v[3] = 100;
	sticks_apply(&c, v);
	CHECK(v[0] == 0 && v[1] == 0 && v[2] == 100 && v[3] == 100,
	      "left zone only: %d %d %d %d", v[0], v[1], v[2], v[3]);
	sticks_default(&c);
	c.zone[STICKS_RIGHT] = 30;
	v[0] = v[1] = v[2] = v[3] = 100;
	sticks_apply(&c, v);
	CHECK(v[0] == 100 && v[1] == 100 && v[2] == 0 && v[3] == 0,
	      "right zone only: %d %d %d %d", v[0], v[1], v[2], v[3]);
}

static void check_root(u32 n)
{
	unsigned long long r = sticks_sqrt(n);

	CHECK(r * r <= n && (r + 1) * (r + 1) > n, "root of %u: %llu", n, r);
}

static void test_root(void)
{
	unsigned long long k, sq;

	check_root(0);
	check_root(1);
	check_root(2);
	check_root(3);
	check_root(0x80000000u);
	check_root(0xffffffffu);
	for (k = 1; k <= 65535; k++) {
		sq = k * k;
		check_root((u32)(sq - 1));
		check_root((u32)sq);
		if (sq + 1 <= 0xffffffffull)
			check_root((u32)(sq + 1));
	}
}

static void zone(s32 x, s32 y, u8 percent, s32 *ox, s32 *oy)
{
	*ox = x;
	*oy = y;
	sticks_zone(ox, oy, percent);
}

/* a == -b, or both held at their end of the range */
static int mirrored(s32 a, s32 b)
{
	return a == -b || (abs(a) >= STICKS_MAX && abs(b) >= STICKS_MAX &&
			   (a < 0) != (b < 0));
}

static void test_zone(void)
{
	static const int dirs[][2] = {
		{ 1, 0 }, { 0, 1 }, { -1, 0 }, { 0, -1 }, { 1, 1 }, { -1, -1 },
		{ 2, 1 }, { 3, 2 }, { 5, 1 }, { -1, 2 }, { -3, -4 }, { 7, -5 },
		{ 1, -9 }, { 11, 13 },
	};
	unsigned int d;
	int p, x, y, ymax, n, bad;
	s32 z, ox, oy, sx, sy, px, py, k;
	unsigned long long lim;
	double slope, ang, mag, bound;

	for (p = 1; p <= STICKS_ZONE_MAX; p++) {
		z = STICKS_MAX * p / 100;
		slope = (double)STICKS_MAX / (STICKS_MAX - z);

		/* nothing inside: the edge of the zone for every x, and a grid */
		bad = 0;
		lim = (unsigned long long)(z + 1) * (z + 1);
		for (x = -z - 1; x <= z + 1; x++) {
			if ((unsigned long long)x * x >= lim)
				continue;
			ymax = (int)sqrt((double)(lim - 1 -
					 (unsigned long long)x * x));
			while ((unsigned long long)x * x + (unsigned long long)ymax * ymax >= lim)
				ymax--;
			while ((unsigned long long)x * x + (unsigned long long)(ymax + 1) * (ymax + 1) < lim)
				ymax++;
			zone(x, ymax, (u8)p, &ox, &oy);
			bad += ox || oy;
			zone(x, -ymax, (u8)p, &ox, &oy);
			bad += ox || oy;
			/* just outside: soft, at most the slope per step out */
			zone(x, ymax + 1, (u8)p, &ox, &oy);
			bad += fabs((double)ox) > slope * 2 + 1 ||
			       fabs((double)oy) > slope * 2 + 1;
		}
		for (x = -z; x <= z; x += 97)
			for (y = -z; y <= z; y += 89)
				if ((long long)x * x + (long long)y * y < (long long)lim) {
					zone(x, y, (u8)p, &ox, &oy);
					bad += ox || oy;
				}
		CHECK(!bad, "%d%%: %d moves inside or too hard at the edge", p,
		      bad);

		/* soft start on an axis: one step out is the slope */
		zone(z + 1, 0, (u8)p, &ox, &oy);
		CHECK(ox >= 1 && ox <= (s32)slope + 1 && oy == 0,
		      "%d%%: first step %d", p, ox);

		/* full on the axes */
		zone(STICKS_MAX, 0, (u8)p, &ox, &oy);
		CHECK(ox == STICKS_MAX && oy == 0, "%d%%: right %d %d", p, ox, oy);
		zone(STICKS_MIN, 0, (u8)p, &ox, &oy);
		CHECK(ox == STICKS_MIN && oy == 0, "%d%%: left %d %d", p, ox, oy);
		zone(0, STICKS_MAX, (u8)p, &ox, &oy);
		CHECK(ox == 0 && oy == STICKS_MAX, "%d%%: up %d %d", p, ox, oy);
		zone(0, STICKS_MIN, (u8)p, &ox, &oy);
		CHECK(ox == 0 && oy == STICKS_MIN, "%d%%: down %d %d", p, ox, oy);

		/*
		 * Full at the edge in all directions: with a root of at least
		 * 32767 the length before cutting the fractions is at least
		 * 32767, each axis loses less than 1. Rounded to whole numbers
		 * some points of the edge have a root of 32766.
		 */
		bad = 0;
		for (n = 0; n < 3600; n++) {
			ang = n * M_PI / 1800;
			x = (int)lround(32767.6 * cos(ang));
			y = (int)lround(32767.6 * sin(ang));
			if (x > STICKS_MAX)
				x = STICKS_MAX;
			if (y > STICKS_MAX)
				y = STICKS_MAX;
			zone(x, y, (u8)p, &ox, &oy);
			mag = sqrt((double)ox * ox + (double)oy * oy);
			/* a root of 32766 gives one slope less */
			if (sticks_sqrt((u32)x * (u32)x + (u32)y * (u32)y) <
			    STICKS_MAX)
				bad += mag < STICKS_MAX - slope - M_SQRT2;
			else
				bad += mag < STICKS_MAX - M_SQRT2;
		}
		CHECK(!bad, "%d%%: %d directions not full at the edge", p, bad);

		/*
		 * Symmetric: mirror and swap. Exact, except where the result
		 * is held at the end: 32767 against -32768.
		 */
		bad = 0;
		for (x = -STICKS_MAX; x <= STICKS_MAX; x += 131) {
			for (y = -STICKS_MAX; y <= STICKS_MAX; y += 127) {
				zone(x, y, (u8)p, &ox, &oy);
				zone(-x, y, (u8)p, &sx, &sy);
				bad += !mirrored(sx, ox) || sy != oy;
				zone(x, -y, (u8)p, &sx, &sy);
				bad += sx != ox || !mirrored(sy, oy);
				zone(y, x, (u8)p, &sx, &sy);
				bad += sx != oy || sy != ox;
				bad += ox < STICKS_MIN || ox > STICKS_MAX ||
				       oy < STICKS_MIN || oy > STICKS_MAX;
			}
		}
		CHECK(!bad, "%d%%: %d points not symmetric or out of range", p,
		      bad);

		/*
		 * Along a ray: never back, and one step out moves an axis at
		 * most by the slope times (the step + 1 for the root rounded
		 * down) + 1 for the cut fraction.
		 */
		for (d = 0; d < sizeof(dirs) / sizeof(dirs[0]); d++) {
			int a = dirs[d][0], b = dirs[d][1];

			bad = 0;
			px = py = 0;
			for (k = 1; abs(a) * k <= STICKS_MAX &&
				    abs(b) * k <= STICKS_MAX; k++) {
				zone(a * k, b * k, (u8)p, &ox, &oy);
				bound = slope * (abs(a) + 1) + 1;
				bad += fabs((double)ox - px) > bound;
				bound = slope * (abs(b) + 1) + 1;
				bad += fabs((double)oy - py) > bound;
				/* never back, never the wrong way */
				bad += (a > 0 && ox < px) || (a < 0 && ox > px) ||
				       (b > 0 && oy < py) || (b < 0 && oy > py);
				bad += (!a && ox) || (!b && oy);
				px = ox;
				py = oy;
			}
			CHECK(!bad, "%d%%: ray %d,%d: %d bad steps", p, a, b,
			      bad);
		}
	}
}

/* step 1 and 2 together: the measured reach still gives full */
static void test_apply_full(void)
{
	struct sticks_cal c;
	s32 v[4];
	int p;

	for (p = 0; p <= STICKS_ZONE_MAX; p++) {
		sticks_default(&c);
		c.center[STICKS_X] = 2000;
		c.low[STICKS_X] = -25000;
		c.high[STICKS_X] = 24000;
		c.center[STICKS_Y] = -1500;
		c.zone[STICKS_LEFT] = (u8)p;
		CHECK(sticks_valid(&c), "apply values valid");

		v[0] = 24000;
		v[1] = -1500;
		v[2] = v[3] = 0;
		sticks_apply(&c, v);
		CHECK(v[0] == STICKS_MAX && v[1] == 0, "%d%%: high %d %d", p,
		      v[0], v[1]);
		v[0] = -25000;
		v[1] = -1500;
		sticks_apply(&c, v);
		CHECK(v[0] == STICKS_MIN && v[1] == 0, "%d%%: low %d %d", p,
		      v[0], v[1]);
		v[0] = 2000;
		v[1] = -1500;
		sticks_apply(&c, v);
		CHECK(v[0] == 0 && v[1] == 0, "%d%%: center %d %d", p, v[0],
		      v[1]);
	}
}

/* hex of a calibration, written into @buf (55 bytes) */
static void to_hex(const struct sticks_cal *c, char *buf)
{
	u8 b[STICKS_LEN];
	int i;

	sticks_encode(c, b);
	for (i = 0; i < STICKS_LEN; i++)
		sprintf(buf + i * 2, "%02x", b[i]);
}

static int parses(const char *buf, size_t len, struct sticks_cal *out)
{
	struct sticks_cal before = *out;
	int ok = sticks_parse(buf, len, out);

	/* nothing changed when refused */
	if (!ok)
		CHECK(!memcmp(&before, out, sizeof(before)),
		      "refused input changed the values");
	return ok;
}

static void test_parse(void)
{
	static const char def[] =
		"01" "00008000" "7fff" "00008000" "7fff" "00008000" "7fff"
		"00008000" "7fff" "00" "00";
	struct sticks_cal c, d, got;
	char buf[128];
	int a, side, i;

	CHECK(strlen(def) == STICKS_HEX_LEN, "default string length");
	sticks_default(&d);
	to_hex(&d, buf);
	CHECK(!strcmp(buf, def), "defaults encode as %s", buf);

	memset(&got, 0x55, sizeof(got));
	CHECK(parses(def, STICKS_HEX_LEN, &got) &&
	      !memcmp(&got, &d, sizeof(d)), "defaults parse");
	snprintf(buf, sizeof(buf), "%s\n", def);
	memset(&got, 0x55, sizeof(got));
	CHECK(parses(buf, STICKS_HEX_LEN + 1, &got) &&
	      !memcmp(&got, &d, sizeof(d)), "with newline");

	/* round trip of other values */
	sticks_default(&c);
	c.center[STICKS_RY] = -8192;
	c.low[STICKS_RY] = -27852;
	c.high[STICKS_RY] = 11468;
	c.center[STICKS_X] = 8192;
	c.zone[STICKS_RIGHT] = 30;
	c.zone[STICKS_LEFT] = 7;
	to_hex(&c, buf);
	memset(&got, 0x55, sizeof(got));
	CHECK(parses(buf, STICKS_HEX_LEN, &got) &&
	      !memcmp(&got, &c, sizeof(c)), "round trip %s", buf);

	sticks_default(&got);
	CHECK(!parses(def, STICKS_HEX_LEN - 1, &got), "short");
	CHECK(!parses(def, STICKS_HEX_LEN - 2, &got), "short by a byte");
	CHECK(!parses(def, 0, &got), "empty");
	snprintf(buf, sizeof(buf), "%s0", def);
	CHECK(!parses(buf, STICKS_HEX_LEN + 1, &got), "odd, one digit long");
	snprintf(buf, sizeof(buf), "%s00", def);
	CHECK(!parses(buf, STICKS_HEX_LEN + 2, &got), "long");
	snprintf(buf, sizeof(buf), "%s\n\n", def);
	CHECK(!parses(buf, STICKS_HEX_LEN + 2, &got), "two newlines");
	snprintf(buf, sizeof(buf), "%s ", def);
	CHECK(!parses(buf, STICKS_HEX_LEN + 1, &got), "space at the end");
	snprintf(buf, sizeof(buf), "%s", def);
	buf[10] = 'F';
	CHECK(!parses(buf, STICKS_HEX_LEN, &got), "upper-case");
	snprintf(buf, sizeof(buf), "%s", def);
	buf[9] = 'g';
	CHECK(!parses(buf, STICKS_HEX_LEN, &got), "non-hex");
	snprintf(buf, sizeof(buf), "%s", def);
	buf[20] = ' ';
	CHECK(!parses(buf, STICKS_HEX_LEN, &got), "space inside");
	snprintf(buf, sizeof(buf), "%s", def);
	buf[1] = '0';
	CHECK(!parses(buf, STICKS_HEX_LEN, &got), "format 00");
	buf[1] = '2';
	CHECK(!parses(buf, STICKS_HEX_LEN, &got), "format 02");

	/* each limit just inside and just outside, on every axis and stick */
	for (a = 0; a < STICKS_AXES; a++) {
		for (side = -1; side <= 1; side += 2) {
			sticks_default(&c);
			c.center[a] = (s16)(side * STICKS_CENTER_LIMIT);
			if (side > 0)
				c.high[a] = STICKS_MAX;
			else
				c.low[a] = STICKS_MIN;
			to_hex(&c, buf);
			CHECK(parses(buf, STICKS_HEX_LEN, &got),
			      "axis %d center %d", a, c.center[a]);
			c.center[a] = (s16)(side * (STICKS_CENTER_LIMIT + 1));
			to_hex(&c, buf);
			CHECK(!parses(buf, STICKS_HEX_LEN, &got),
			      "axis %d center %d", a, c.center[a]);
		}
		for (i = 0; i <= 1; i++) {
			int center = i ? 8192 : -8192;

			sticks_default(&c);
			c.center[a] = (s16)center;
			c.high[a] = (s16)(center + STICKS_REACH_MIN);
			c.low[a] = (s16)(center - STICKS_REACH_MIN);
			to_hex(&c, buf);
			CHECK(parses(buf, STICKS_HEX_LEN, &got),
			      "axis %d reach just enough", a);
			c.high[a]--;
			to_hex(&c, buf);
			CHECK(!parses(buf, STICKS_HEX_LEN, &got),
			      "axis %d high too close", a);
			c.high[a]++;
			c.low[a]++;
			to_hex(&c, buf);
			CHECK(!parses(buf, STICKS_HEX_LEN, &got),
			      "axis %d low too close", a);
		}
		/* low above the center and high below it */
		sticks_default(&c);
		c.low[a] = 32767;
		to_hex(&c, buf);
		CHECK(!parses(buf, STICKS_HEX_LEN, &got), "axis %d low high", a);
		sticks_default(&c);
		c.high[a] = -32768;
		to_hex(&c, buf);
		CHECK(!parses(buf, STICKS_HEX_LEN, &got), "axis %d high low", a);
	}
	for (side = 0; side < STICKS_STICKS; side++) {
		sticks_default(&c);
		c.zone[side] = STICKS_ZONE_MAX;
		to_hex(&c, buf);
		CHECK(parses(buf, STICKS_HEX_LEN, &got), "zone 30");
		c.zone[side] = STICKS_ZONE_MAX + 1;
		to_hex(&c, buf);
		CHECK(!parses(buf, STICKS_HEX_LEN, &got), "zone 31");
		c.zone[side] = 0xff;
		to_hex(&c, buf);
		CHECK(!parses(buf, STICKS_HEX_LEN, &got), "zone ff");
	}
}

int main(void)
{
	test_defaults();
	test_corners();
	test_random_axes();
	test_axis_order();
	test_root();
	test_zone();
	test_apply_full();
	test_parse();

	printf("%ld checks, %d failures\n", checks, failures);
	return failures ? 1 : 0;
}
