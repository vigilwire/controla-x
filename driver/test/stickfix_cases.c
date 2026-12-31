// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Prints fixed cases of driver/sticks.h (from xone-sticks.patch) for the
 * Rust test of crates/core/src/stickfix.rs, which must give the same.
 * run.sh compares the output with crates/core/tests/data/stickfix-cases.txt.
 *
 *   apply <hex> <x> <y> <rx> <ry> <x'> <y'> <rx'> <ry'>
 *   parse <text> <1 taken, 0 refused>
 */

#include <stdio.h>
#include <string.h>

#include "sticks.h"

static void hex(const struct sticks_cal *c, char *buf)
{
	u8 b[STICKS_LEN];
	int i;

	sticks_encode(c, b);
	for (i = 0; i < STICKS_LEN; i++)
		sprintf(buf + i * 2, "%02x", b[i]);
}

static void apply(const struct sticks_cal *c, s32 x, s32 y, s32 rx, s32 ry)
{
	char buf[STICKS_HEX_LEN + 1];
	s32 v[4] = { x, y, rx, ry };

	hex(c, buf);
	sticks_apply(c, v);
	printf("apply %s %d %d %d %d %d %d %d %d\n", buf, x, y, rx, ry, v[0],
	       v[1], v[2], v[3]);
}

static void parse(const char *text)
{
	struct sticks_cal c;

	printf("parse %s %d\n", text, sticks_parse(text, strlen(text), &c));
}

static void parse_cal(const struct sticks_cal *c)
{
	char buf[STICKS_HEX_LEN + 1];

	hex(c, buf);
	parse(buf);
}

static u32 rnd_state = 2026;

static u32 rnd(void)
{
	rnd_state = rnd_state * 1103515245u + 12345u;
	return rnd_state >> 8;
}

static s32 rnd_in(s32 lo, s32 hi)
{
	return lo + (s32)(rnd() % (u32)(hi - lo + 1));
}

static void set_axis(struct sticks_cal *c, int a, s32 center, s32 low,
		     s32 high)
{
	c->center[a] = (s16)center;
	c->low[a] = (s16)low;
	c->high[a] = (s16)high;
}

#define CALS 14

static void make_cal(struct sticks_cal *c, int n)
{
	int a;
	s32 center;

	sticks_default(c);
	switch (n) {
	case 0: /* the defaults */
		break;
	case 1: /* every corner of the limits, one per axis */
		set_axis(c, STICKS_X, -8192, -32768, -8192 + 19660);
		set_axis(c, STICKS_Y, 8192, 8192 - 19660, 32767);
		set_axis(c, STICKS_RX, 8192, -32768, 8192 + 19660);
		set_axis(c, STICKS_RY, -8192, -8192 - 19660, 32767);
		break;
	case 2: /* still zones only */
		c->zone[STICKS_LEFT] = 1;
		c->zone[STICKS_RIGHT] = 30;
		break;
	case 3:
		c->zone[STICKS_LEFT] = 15;
		c->zone[STICKS_RIGHT] = 7;
		break;
	case 4: /* a worn stick, each axis its own */
		set_axis(c, STICKS_X, 1200, -29000, 30500);
		set_axis(c, STICKS_Y, -900, -31000, 28000);
		set_axis(c, STICKS_RX, 300, -32768, 31000);
		set_axis(c, STICKS_RY, -2500, -30000, 32767);
		c->zone[STICKS_LEFT] = 6;
		c->zone[STICKS_RIGHT] = 4;
		break;
	case 5: /* the tightest reach and the largest zone */
		set_axis(c, STICKS_X, 0, -19660, 19660);
		set_axis(c, STICKS_Y, 0, -19660, 19660);
		set_axis(c, STICKS_RX, 1, -19659, 19661);
		set_axis(c, STICKS_RY, -1, -19661, 19659);
		c->zone[STICKS_LEFT] = 30;
		c->zone[STICKS_RIGHT] = 30;
		break;
	default: /* random, within the limits */
		for (a = 0; a < STICKS_AXES; a++) {
			center = rnd_in(-8192, 8192);
			set_axis(c, a, center, rnd_in(-32768, center - 19660),
				 rnd_in(center + 19660, 32767));
		}
		c->zone[STICKS_LEFT] = (u8)rnd_in(0, 30);
		c->zone[STICKS_RIGHT] = (u8)rnd_in(0, 30);
		break;
	}
}

static void apply_cases(void)
{
	static const s32 special[] = { -32768, -32767, -19661, -19660, -1, 0,
				       1, 19660, 19661, 32766, 32767 };
	const int specials = sizeof(special) / sizeof(special[0]);
	struct sticks_cal c;
	int n, i, j, k;
	s32 z, d;

	for (n = 0; n < CALS; n++) {
		make_cal(&c, n);
		/* the ends, the center, low and high of each axis */
		for (i = 0; i < specials; i++)
			for (j = 0; j < specials; j += 2)
				apply(&c, special[i], special[j],
				      special[specials - 1 - i],
				      special[(j + 3) % specials]);
		for (i = 0; i < STICKS_AXES; i += 2) {
			apply(&c, c.center[i], c.center[i + 1],
			      c.center[i ^ 2], c.center[(i ^ 2) + 1]);
			apply(&c, c.low[i], c.high[i + 1], c.high[i ^ 2],
			      c.low[(i ^ 2) + 1]);
			apply(&c, c.center[i] + 1, c.center[i + 1] - 1,
			      c.low[i ^ 2] - 1, c.high[(i ^ 2) + 1] + 1);
		}
		/* around the edge of the still zones: r at z and z +- 1 */
		for (k = 0; k < 2; k++) {
			z = STICKS_MAX * c.zone[k] / 100;
			for (d = -2; d <= 2; d++) {
				apply(&c, z + d, 0, 0, z + d);
				apply(&c, 0, -(z + d), -(z + d), 0);
				apply(&c, (z + d) * 7 / 10, (z + d) * 7 / 10,
				      -(z + d) * 6 / 10, (z + d) * 8 / 10);
			}
		}
		/* anywhere */
		for (i = 0; i < 120; i++)
			apply(&c, rnd_in(-32768, 32767), rnd_in(-32768, 32767),
			      rnd_in(-32768, 32767), rnd_in(-32768, 32767));
		/* near the middle */
		for (i = 0; i < 60; i++)
			apply(&c, rnd_in(-12000, 12000), rnd_in(-12000, 12000),
			      rnd_in(-12000, 12000), rnd_in(-12000, 12000));
	}
}

static void parse_cases(void)
{
	static const char def[] =
		"01" "00008000" "7fff" "00008000" "7fff" "00008000" "7fff"
		"00008000" "7fff" "00" "00";
	struct sticks_cal c;
	char buf[STICKS_HEX_LEN + 8];
	int n, a, side;

	parse(def);
	snprintf(buf, sizeof(buf), "%.*s", STICKS_HEX_LEN - 1, def);
	parse(buf);
	snprintf(buf, sizeof(buf), "%s0", def);
	parse(buf);
	snprintf(buf, sizeof(buf), "%s00", def);
	parse(buf);
	snprintf(buf, sizeof(buf), "%s", def);
	buf[10] = 'F';
	parse(buf);
	buf[10] = 'g';
	parse(buf);
	buf[10] = 'f';
	buf[1] = '0';
	parse(buf);
	buf[1] = '2';
	parse(buf);

	for (n = 0; n < CALS; n++) {
		make_cal(&c, n);
		parse_cal(&c);
	}
	for (a = 0; a < STICKS_AXES; a++) {
		for (side = -1; side <= 1; side += 2) {
			sticks_default(&c);
			if (side > 0)
				set_axis(&c, a, 8192, -32768, 32767);
			else
				set_axis(&c, a, -8192, -32768, 32767);
			parse_cal(&c);
			c.center[a] = (s16)(side * 8193);
			parse_cal(&c);
			set_axis(&c, a, side * 8192, side * 8192 - 19660,
				 side * 8192 + 19660);
			parse_cal(&c);
			c.high[a]--;
			parse_cal(&c);
			c.high[a]++;
			c.low[a]++;
			parse_cal(&c);
		}
	}
	for (side = 0; side < STICKS_STICKS; side++) {
		sticks_default(&c);
		c.zone[side] = 30;
		parse_cal(&c);
		c.zone[side] = 31;
		parse_cal(&c);
		c.zone[side] = 0xff;
		parse_cal(&c);
	}
	/* anything at all: mostly refused */
	for (n = 0; n < 200; n++) {
		for (a = 0; a < STICKS_AXES; a++)
			set_axis(&c, a, rnd_in(-12000, 12000),
				 rnd_in(-32768, 32767), rnd_in(-32768, 32767));
		c.zone[0] = (u8)rnd_in(0, 40);
		c.zone[1] = (u8)rnd_in(0, 40);
		parse_cal(&c);
	}
}

int main(void)
{
	apply_cases();
	parse_cases();
	return 0;
}
