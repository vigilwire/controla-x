// SPDX-License-Identifier: GPL-2.0-only
/*
 * Userspace test for xpadneo's settings_report.h (from
 * bluetooth/xpadneo-settings.patch): the PC settings applied to input
 * report 1 and to the grip vibration. run.sh extracts the headers and builds
 * this file with sanitizers.
 *
 * The expected reports come from a small model written here from the report
 * layout, by button name; it uses neither the driver's table nor
 * pc_settings_map().
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "settings_report.h"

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

#define REPORT_LEN 17

/* ---- the model ---- */

/* the logical buttons of the model */
enum btn { A, B, X, Y, LB, RB, VIEW, MENU, LS, RS, SHARE, UP, DOWN, LEFT, RIGHT, NBTN };

static const char *const names[NBTN] = {
	"A", "B", "X", "Y", "LB", "RB", "View", "Menu", "LS", "RS", "Share",
	"Up", "Down", "Left", "Right",
};

/* bit in data[14..15], -1 for the D-pad (in the hat) */
static const int report_bit[NBTN] = {
	[A] = 0, [B] = 1, [X] = 2, [Y] = 3, [LB] = 4, [RB] = 5, [VIEW] = 6,
	[MENU] = 7, [LS] = 8, [RS] = 9, [SHARE] = 11,
	[UP] = -1, [DOWN] = -1, [LEFT] = -1, [RIGHT] = -1,
};

/* byte of the settings that says where it goes, 0 for View and Menu */
static const int source_byte[NBTN] = {
	[A] = 1, [B] = 2, [X] = 3, [Y] = 4, [UP] = 5, [DOWN] = 6, [LEFT] = 7,
	[RIGHT] = 8, [LB] = 9, [RB] = 10, [LS] = 11, [RS] = 12, [SHARE] = 13,
	[VIEW] = 0, [MENU] = 0,
};

/* the target number of the file format (pc_settings.h comment) */
static const int target_code[NBTN] = {
	[MENU] = 2, [VIEW] = 3, [A] = 4, [B] = 5, [X] = 6, [Y] = 7, [UP] = 8,
	[DOWN] = 9, [LEFT] = 10, [RIGHT] = 11, [LB] = 12, [RB] = 13, [LS] = 14,
	[RS] = 15, [SHARE] = 16,
};

static const int target_codes[] = { 0, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16 };
#define N_TARGETS ((int)(sizeof(target_codes) / sizeof(target_codes[0])))

/* pressed D-pad directions of a hat value, written out by hand */
static void model_hat_in(unsigned int hat, int down[NBTN])
{
	switch (hat) {
	case 1: down[UP] = 1; break;
	case 2: down[UP] = 1; down[RIGHT] = 1; break;
	case 3: down[RIGHT] = 1; break;
	case 4: down[DOWN] = 1; down[RIGHT] = 1; break;
	case 5: down[DOWN] = 1; break;
	case 6: down[DOWN] = 1; down[LEFT] = 1; break;
	case 7: down[LEFT] = 1; break;
	case 8: down[UP] = 1; down[LEFT] = 1; break;
	default: break;	/* 0 released, 9-15 no direction */
	}
}

static unsigned int model_hat_out(const int down[NBTN])
{
	int up = down[UP] && !down[DOWN];
	int dn = down[DOWN] && !down[UP];
	int lt = down[LEFT] && !down[RIGHT];
	int rt = down[RIGHT] && !down[LEFT];

	if (up && rt) return 2;
	if (dn && rt) return 4;
	if (dn && lt) return 6;
	if (up && lt) return 8;
	if (up) return 1;
	if (rt) return 3;
	if (dn) return 5;
	if (lt) return 7;
	return 0;
}

static unsigned int model_trigger(unsigned int raw, unsigned int percent)
{
	unsigned int v = raw * 100 / percent;

	return v > 1023 ? 1023 : v;
}

/* what the report must look like after the settings @b */
static void model_apply(const u8 b[PC_SETTINGS_LEN], u8 *data, int share)
{
	int in[NBTN] = { 0 }, out[NBTN] = { 0 };
	unsigned int word = data[14] | data[15] << 8;
	unsigned int hat = data[13] & 0x0F;
	int i, j, dpad_out = 0;
	unsigned int t;

	for (i = 0; i < NBTN; i++)
		if (report_bit[i] >= 0)
			in[i] = !!(word & (1u << report_bit[i]));
	model_hat_in(hat, in);
	if (!share)
		in[SHARE] = 0;

	out[VIEW] = in[VIEW];
	out[MENU] = in[MENU];
	for (i = 0; i < NBTN; i++) {
		if (!in[i] || !source_byte[i] || !b[source_byte[i]])
			continue;
		for (j = 0; j < NBTN; j++)
			if (target_code[j] == b[source_byte[i]])
				out[j] = 1;
	}

	for (i = 0; i < NBTN; i++) {
		if (report_bit[i] < 0 || (i == SHARE && !share))
			continue;
		if (out[i])
			word |= 1u << report_bit[i];
		else
			word &= ~(1u << report_bit[i]);
	}
	data[14] = (u8)word;
	data[15] = (u8)(word >> 8);

	dpad_out = out[UP] || out[DOWN] || out[LEFT] || out[RIGHT];
	if (hat <= 8 || dpad_out)
		data[13] = (u8)((data[13] & 0xF0) | model_hat_out(out));

	for (i = 0; i < 2; i++) {
		u8 *p = &data[9 + 2 * i];

		t = p[0] | p[1] << 8;
		t = (t & 0xFC00) | model_trigger(t & 0x3FF, b[14 + i]);
		p[0] = (u8)t;
		p[1] = (u8)(t >> 8);
	}
}

/* ---- helpers ---- */

static unsigned int lcg_state = 12345;

static unsigned int lcg(void)
{
	lcg_state = lcg_state * 1103515245u + 12345u;
	return lcg_state >> 8;
}

static void fill_report(u8 *r, int size, unsigned int seed)
{
	int i;

	for (i = 0; i < size; i++)
		r[i] = (u8)(seed * 29 + i * 13 + 5);
	r[0] = 0x01;
}

static void settings_from(struct pc_settings *s, int source, int target)
{
	pc_settings_default(s);
	if (source)
		s->b[source] = (u8)target;
}

/* the driver and the model on a copy of @r each, compared */
static void compare(const struct pc_settings *s, const u8 *r, int share, const char *what)
{
	u8 got[REPORT_LEN], want[REPORT_LEN];

	memcpy(got, r, REPORT_LEN);
	memcpy(want, r, REPORT_LEN);
	xpadneo_settings_apply(s, got, REPORT_LEN, share);
	model_apply(s->b, want, share);
	CHECK(memcmp(got, want, REPORT_LEN) == 0,
	      "%s share %d: in %02x %02x %02x got %02x %02x %02x want %02x %02x %02x", what,
	      share, r[13], r[14], r[15], got[13], got[14], got[15], want[13], want[14], want[15]);
}

/* ---- tests ---- */

/* defaults: no byte of any report changes */
static void test_defaults(void)
{
	struct pc_settings s;
	u8 r[REPORT_LEN], orig[REPORT_LEN];
	unsigned int word, hat, t, bad = 0;
	int share;

	pc_settings_default(&s);
	fill_report(orig, REPORT_LEN, 1);

	for (share = 0; share <= 1; share++) {
		for (word = 0; word < 65536; word++) {
			for (hat = 0; hat < 256; hat++) {
				orig[13] = (u8)hat;
				orig[14] = (u8)word;
				orig[15] = (u8)(word >> 8);
				memcpy(r, orig, REPORT_LEN);
				xpadneo_settings_apply(&s, r, REPORT_LEN, share);
				if (memcmp(r, orig, REPORT_LEN))
					bad++;
			}
		}
		CHECK(bad == 0, "share %d: %u reports changed with the defaults", share, bad);
	}

	fill_report(orig, REPORT_LEN, 2);
	for (t = 0; t < 65536; t++) {
		orig[9] = (u8)t;
		orig[10] = (u8)(t >> 8);
		orig[11] = (u8)(t * 7);
		orig[12] = (u8)((t * 7) >> 8);
		memcpy(r, orig, REPORT_LEN);
		xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
		if (memcmp(r, orig, REPORT_LEN))
			bad++;
		orig[11] = (u8)t;
		orig[12] = (u8)(t >> 8);
		memcpy(r, orig, REPORT_LEN);
		xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
		if (memcmp(r, orig, REPORT_LEN))
			bad++;
	}
	CHECK(bad == 0, "%u trigger words changed with the defaults", bad);
}

/* every source to every target, against the model */
static void test_single(void)
{
	struct pc_settings s;
	u8 r[REPORT_LEN];
	int src, ti, i, share, k;

	for (src = 1; src <= 13; src++) {
		for (ti = 0; ti < N_TARGETS; ti++) {
			settings_from(&s, src, target_codes[ti]);
			for (share = 0; share <= 1; share++) {
				/* each button alone, nothing, and the D-pad */
				fill_report(r, REPORT_LEN, (unsigned int)src);
				for (i = 0; i < NBTN; i++) {
					r[13] = 0;
					r[14] = 0;
					r[15] = 0;
					if (report_bit[i] >= 0) {
						r[14 + report_bit[i] / 8] = (u8)(1u << (report_bit[i] % 8));
					}
					compare(&s, r, share, names[i]);
				}
				for (k = 0; k < 16; k++) {
					r[13] = (u8)(0xa0 | k);
					r[14] = 0;
					r[15] = 0;
					compare(&s, r, share, "hat");
				}
				/* random states */
				for (k = 0; k < 3000; k++) {
					r[13] = (u8)lcg();
					r[14] = (u8)lcg();
					r[15] = (u8)lcg();
					r[9] = (u8)lcg();
					r[10] = (u8)lcg();
					compare(&s, r, share, "random");
				}
			}
		}
	}
}

/* literal bytes for the order of the report, independent of any table */
static void test_literal(void)
{
	struct pc_settings s;
	u8 r[REPORT_LEN];
	int i;

	pc_settings_default(&s);
	for (i = 1; i <= 13; i++)
		s.b[i] = PC_TARGET_NOTHING;

	/* View and Menu always pass, the Xbox button and bits 12-15 too */
	fill_report(r, REPORT_LEN, 3);
	r[13] = 0x00;
	r[14] = 0x40;
	r[15] = 0x00;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x40 && r[15] == 0x00, "View alone: %02x %02x", r[14], r[15]);
	r[14] = 0x80;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x80 && r[15] == 0x00, "Menu alone: %02x %02x", r[14], r[15]);
	r[14] = 0x3f;
	r[15] = 0xf4;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x00 && r[15] == 0xf4, "all to nothing: %02x %02x", r[14], r[15]);

	/* A (report bit 0) to B (bit 1) */
	settings_from(&s, 1, PC_BIT_B);
	r[14] = 0x01;
	r[15] = 0x00;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x02 && r[15] == 0x00, "A to B: %02x %02x", r[14], r[15]);

	/* LB (bit 4) to RB (bit 5) */
	settings_from(&s, 9, PC_BIT_BUMPER_R);
	r[14] = 0x10;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x20 && r[15] == 0x00, "LB to RB: %02x %02x", r[14], r[15]);

	/* LS (bit 8) to A (bit 0) */
	settings_from(&s, 11, PC_BIT_A);
	r[14] = 0x00;
	r[15] = 0x01;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x01 && r[15] == 0x00, "LS to A: %02x %02x", r[14], r[15]);

	/* RS (bit 9) to Menu (bit 7) */
	settings_from(&s, 12, PC_BIT_MENU);
	r[14] = 0x00;
	r[15] = 0x02;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x80 && r[15] == 0x00, "RS to Menu: %02x %02x", r[14], r[15]);

	/* Y (bit 3) to View (bit 6) */
	settings_from(&s, 4, PC_BIT_VIEW);
	r[14] = 0x08;
	r[15] = 0x00;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x40 && r[15] == 0x00, "Y to View: %02x %02x", r[14], r[15]);

	/* RB (bit 5) to Share (bit 11) */
	settings_from(&s, 10, PC_BIT_SHARE);
	r[14] = 0x20;
	r[15] = 0x00;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x00 && r[15] == 0x08, "RB to Share: %02x %02x", r[14], r[15]);
}

/* two sources on one target, letting go of one */
static void test_two_sources(void)
{
	struct pc_settings s;
	u8 r[REPORT_LEN];
	static const u8 states[] = { 0x00, 0x01, 0x03, 0x02, 0x00 };
	static const u8 want[] = { 0x00, 0x08, 0x08, 0x08, 0x00 };
	unsigned int i;

	/* A and B both send Y */
	pc_settings_default(&s);
	s.b[1] = PC_BIT_Y;
	s.b[2] = PC_BIT_Y;
	fill_report(r, REPORT_LEN, 4);
	for (i = 0; i < sizeof(states); i++) {
		r[14] = states[i];
		r[15] = 0;
		compare(&s, r, 1, "two on one");
		xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
		CHECK(r[14] == want[i], "step %u: %02x, want %02x", i, r[14], want[i]);
	}
}

/* D-pad to buttons and back, diagonals, opposites, hats above 8 */
static void test_dpad(void)
{
	struct pc_settings s;
	u8 r[REPORT_LEN];
	unsigned int hat;

	fill_report(r, REPORT_LEN, 5);

	/* Up sends A */
	settings_from(&s, 5, PC_BIT_A);
	r[13] = 0x31;
	r[14] = 0;
	r[15] = 0;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[13] == 0x30 && r[14] == 0x01, "Up to A: %02x %02x", r[13], r[14]);
	/* up-right: A and Right */
	r[13] = 0x32;
	r[14] = 0;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[13] == 0x33 && r[14] == 0x01, "up-right with Up to A: %02x %02x", r[13], r[14]);

	/* A sends Up, B sends Right */
	pc_settings_default(&s);
	s.b[1] = PC_BIT_DPAD_U;
	s.b[2] = PC_BIT_DPAD_R;
	r[13] = 0x50;
	r[14] = 0x01;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[13] == 0x51 && r[14] == 0x00, "A to Up: %02x %02x", r[13], r[14]);
	r[13] = 0x50;
	r[14] = 0x03;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[13] == 0x52 && r[14] == 0x00, "A+B to up-right: %02x %02x", r[13], r[14]);
	/* A (Up) with the D-pad held left: up-left */
	r[13] = 0x57;
	r[14] = 0x01;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[13] == 0x58, "A + Left: %02x", r[13]);

	/* opposites cancel: A sends Down while Up is held */
	pc_settings_default(&s);
	s.b[1] = PC_BIT_DPAD_D;
	r[13] = 0x01;
	r[14] = 0x01;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[13] == 0x00 && r[14] == 0x00, "Up + A(Down): %02x %02x", r[13], r[14]);
	/* Left sends Right: held with Right it cancels too */
	pc_settings_default(&s);
	s.b[7] = PC_BIT_DPAD_R;
	r[13] = 0x07;
	r[14] = 0;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[13] == 0x03, "Left to Right: %02x", r[13]);
	s.b[8] = PC_BIT_DPAD_L;
	r[13] = 0x03;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[13] == 0x07, "Left and Right swapped: %02x", r[13]);

	/* hats above 8: kept unless a button sends a direction */
	pc_settings_default(&s);
	s.b[1] = PC_BIT_DPAD_U;
	for (hat = 9; hat < 16; hat++) {
		r[13] = (u8)(0xc0 | hat);
		r[14] = 0;
		xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
		CHECK(r[13] == (0xc0 | hat), "hat %u kept: %02x", hat, r[13]);
		r[13] = (u8)(0xc0 | hat);
		r[14] = 0x01;
		xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
		CHECK(r[13] == 0xc1, "hat %u with A to Up: %02x", hat, r[13]);
	}
	/* the D-pad sent to nothing: released */
	pc_settings_default(&s);
	s.b[5] = PC_TARGET_NOTHING;
	r[13] = 0x41;
	r[14] = 0;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[13] == 0x40, "Up to nothing: %02x", r[13]);
	r[13] = 0x42;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[13] == 0x43, "up-right, Up to nothing: %02x", r[13]);
}

/* Share both ways, and without a Share button */
static void test_share(void)
{
	struct pc_settings s;
	u8 r[REPORT_LEN];

	fill_report(r, REPORT_LEN, 6);
	r[13] = 0;

	/* Share sends A */
	settings_from(&s, 13, PC_BIT_A);
	r[14] = 0x00;
	r[15] = 0x08;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x01 && r[15] == 0x00, "Share to A: %02x %02x", r[14], r[15]);
	/* without a Share button bit 11 is not read and stays */
	r[14] = 0x00;
	r[15] = 0x08;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 0);
	CHECK(r[14] == 0x00 && r[15] == 0x08, "no Share, Share to A: %02x %02x", r[14], r[15]);

	/* A sends Share */
	settings_from(&s, 1, PC_BIT_SHARE);
	r[14] = 0x01;
	r[15] = 0x00;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[14] == 0x00 && r[15] == 0x08, "A to Share: %02x %02x", r[14], r[15]);
	/* without a Share button it is never set, and kept as it was */
	r[14] = 0x01;
	r[15] = 0x00;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 0);
	CHECK(r[14] == 0x00 && r[15] == 0x00, "no Share, A to Share: %02x %02x", r[14], r[15]);
	r[14] = 0x01;
	r[15] = 0x08;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 0);
	CHECK(r[14] == 0x00 && r[15] == 0x08, "no Share, bit 11 kept: %02x %02x", r[14], r[15]);

	/* Share to nothing */
	settings_from(&s, 13, PC_TARGET_NOTHING);
	r[14] = 0x00;
	r[15] = 0x08;
	xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
	CHECK(r[15] == 0x00, "Share to nothing: %02x", r[15]);
}

/* every percent for the triggers */
static void test_triggers(void)
{
	struct pc_settings s;
	u8 r[REPORT_LEN];
	unsigned int p, raw, prev, v, upper, bad = 0;
	int side;

	for (side = 0; side < 2; side++) {
		for (p = 1; p <= 100; p++) {
			pc_settings_default(&s);
			s.b[14 + side] = (u8)p;
			prev = 0;
			for (raw = 0; raw < 1024; raw++) {
				upper = (lcg() & 0x3f) << 10;
				fill_report(r, REPORT_LEN, raw);
				r[9 + 2 * side] = (u8)(raw | upper);
				r[10 + 2 * side] = (u8)((raw | upper) >> 8);
				r[11 - 2 * side] = 0x55;
				r[12 - 2 * side] = 0xaa;
				xpadneo_settings_apply(&s, r, REPORT_LEN, 1);
				v = r[9 + 2 * side] | r[10 + 2 * side] << 8;
				if ((v & 0xfc00) != upper || (v & 0x3ff) > 1023 ||
				    (v & 0x3ff) < prev || (v & 0x3ff) < raw ||
				    (v & 0x3ff) != model_trigger(raw, p) ||
				    r[11 - 2 * side] != 0x55 || r[12 - 2 * side] != 0xaa)
					bad++;
				prev = v & 0x3ff;
			}
			CHECK(prev == 1023, "side %d %u%%: full pull gives %u", side, p, prev);
		}
	}
	CHECK(bad == 0, "%u trigger values wrong", bad);
}

/* ---- vibration, upstream's rumble_play() written out ---- */

static unsigned int upstream_magnitude(int magnitude, int fraction)
{
	return (unsigned int)((magnitude * fraction + 32767) / 65535);
}

struct motors {
	unsigned int strong, weak, left, right;
};

/*
 * rumble_play() in pressure mode; @grips 0: upstream, 1: the default
 * settings first, 2: settings with @grip_l and @grip_r first
 */
static struct motors play(int strong, int weak, int att0, int att1, int z, int rz,
			  int grips, unsigned int grip_l, unsigned int grip_r)
{
	int main_p = 100 - att0, trig_p, tl, tr, max_main;
	struct motors m;
	s32 st = strong, wk = weak;

	if (grips) {
		struct pc_settings s;

		/* byte 16 the left grip, byte 17 the right one */
		pc_settings_default(&s);
		if (grips == 2) {
			s.b[16] = (u8)grip_l;
			s.b[17] = (u8)grip_r;
		}
		xpadneo_settings_grips(&s, &st, &wk);
	}
	trig_p = (100 - att1) * main_p / 100;
	tl = (z * trig_p + 511) / 1023;
	tr = (rz * trig_p + 511) / 1023;
	max_main = st > wk ? st : wk;
	m.strong = upstream_magnitude(st, main_p);
	m.weak = upstream_magnitude(wk, main_p);
	m.left = upstream_magnitude(max_main, tl);
	m.right = upstream_magnitude(max_main, tr);
	return m;
}

static void test_rumble(void)
{
	static const int att[] = { 0, 1, 50, 99, 100 };
	static const int other[] = { 0, 1, 255, 32767, 32768, 65534, 65535 };
	unsigned int a, b, o, bad = 0, p, q;
	int m, prev;
	struct motors up, got;

	/* 100 percent: exactly upstream, every magnitude and attenuation */
	for (a = 0; a < 5; a++) {
		for (b = 0; b < 5; b++) {
			for (m = 0; m <= 65535; m++) {
				if (xpadneo_settings_grip(m, 100) != m)
					bad++;
				for (o = 0; o < sizeof(other) / sizeof(other[0]); o++) {
					up = play(m, other[o], att[a], att[b], 1023, 512, 0, 0, 0);
					got = play(m, other[o], att[a], att[b], 1023, 512, 1, 0, 0);
					if (memcmp(&up, &got, sizeof(up)))
						bad++;
					up = play(other[o], m, att[a], att[b], 300, 0, 0, 0, 0);
					got = play(other[o], m, att[a], att[b], 300, 0, 1, 0, 0);
					if (memcmp(&up, &got, sizeof(up)))
						bad++;
				}
			}
		}
	}
	CHECK(bad == 0, "%u differences to upstream at 100 percent", bad);

	/* both grips 0: silent, the triggers too */
	bad = 0;
	for (m = 0; m <= 65535; m += 7) {
		got = play(m, 65535 - m, 0, 0, 1023, 1023, 2, 0, 0);
		if (got.strong || got.weak || got.left || got.right)
			bad++;
	}
	CHECK(bad == 0, "%u sounds with both grips at 0", bad);

	/* left grip only the strong motor, right grip only the weak one */
	bad = 0;
	for (p = 0; p <= 100; p++) {
		up = play(40000, 50000, 0, 0, 0, 0, 0, 0, 0);
		got = play(40000, 50000, 0, 0, 0, 0, 2, p, 100);
		if (got.weak != up.weak || got.strong != upstream_magnitude(
			    (40000 * (int)p + 50) / 100, 100))
			bad++;
		got = play(40000, 50000, 0, 0, 0, 0, 2, 100, p);
		if (got.strong != up.strong || got.weak != upstream_magnitude(
			    (50000 * (int)p + 50) / 100, 100))
			bad++;
	}
	CHECK(bad == 0, "%u grips acting on the wrong motor", bad);

	/* the triggers follow max(weak, strong) after the grips */
	got = play(60000, 30000, 0, 0, 1023, 1023, 2, 10, 100);
	CHECK(got.left == upstream_magnitude(30000, 100) && got.right == got.left,
	      "triggers after the grips: %u %u", got.left, got.right);

	/* never louder than asked, never louder with less percent */
	bad = 0;
	for (m = 0; m <= 65535; m += 3) {
		prev = -1;
		for (q = 0; q <= 100; q++) {
			int v = xpadneo_settings_grip(m, (u8)q);

			if (v > m || v < prev || v < 0)
				bad++;
			prev = v;
		}
		if (xpadneo_settings_grip(m, 0) != 0 || xpadneo_settings_grip(m, 200) != m)
			bad++;
	}
	CHECK(bad == 0, "%u grip values out of order", bad);
}

/* too short for a part: the whole report stays */
static void test_short(void)
{
	struct pc_settings s;
	u8 *r, orig[64];
	int size, i;

	pc_settings_default(&s);
	for (i = 1; i <= 13; i++)
		s.b[i] = PC_BIT_SHARE;
	s.b[14] = 1;
	s.b[15] = 1;

	for (size = 0; size < 40; size++) {
		r = malloc(size ? size : 1);
		fill_report(orig, 64, (unsigned int)size);
		for (i = 9; i < 16 && i < 64; i++)
			orig[i] = 0x11;
		memcpy(r, orig, size);
		xpadneo_settings_apply(&s, r, size, 1);
		if (size < 16)
			CHECK(memcmp(r, orig, size) == 0, "size %d changed", size);
		else
			CHECK(memcmp(r, orig, size) != 0 &&
			      memcmp(r + 16, orig + 16, size - 16) == 0 &&
			      memcmp(r, orig, 9) == 0,
			      "size %d: wrong part changed", size);
		free(r);
	}
}

/* who gets the file */
static void test_offered(void)
{
	/* 0B4E and 0B4F: the XBOX Nano over USB and Bluetooth, new in 0.10.6 */
	static const u16 others[] = { 0x02E0, 0x02FD, 0x0B13, 0x0B20, 0x0B4E, 0x0B4F, 0x1ABD };
	unsigned int i;

	CHECK(!xpadneo_settings_offered(0x0B05, 1, 0, 0, 1), "Elite 0B05");
	CHECK(!xpadneo_settings_offered(0x0B22, 1, 0, 0, 1), "Elite 0B22");
	CHECK(!xpadneo_settings_offered(0x028E, 1, 1, 0, 1), "paddles alone");
	CHECK(!xpadneo_settings_offered(0x0B13, 1, 1, 0, 1), "paddles on 0B13");
	CHECK(!xpadneo_settings_offered(0x0B13, 1, 0, 1, 1), "hw profiles on 0B13");
	CHECK(!xpadneo_settings_offered(0x0B13, 0, 0, 0, 1), "no gamepad");
	CHECK(!xpadneo_settings_offered(0x0B13, 1, 0, 0, 0), "unknown layout");
	for (i = 0; i < sizeof(others) / sizeof(others[0]); i++)
		CHECK(xpadneo_settings_offered(others[i], 1, 0, 0, 1), "%04x", others[i]);
}

/*
 * The 16-byte report of xpadneo 0.10.6's compact Linux layout (XBOX Nano),
 * after upstream repacked it: A to Xbox in bits 0-10, no Share, nothing
 * above. Exactly 16 bytes on the heap, so a read past the end fails.
 */
static void test_compact(void)
{
	struct pc_settings s;
	u8 *r = malloc(16);

	fill_report(r, 16, 7);
	r[9] = 0x00;
	r[10] = 0x02;	/* left trigger 512 */
	r[13] = 0x00;	/* hat released */
	r[14] = 0x01;	/* A */
	r[15] = 0x04;	/* Xbox, bit 10 */

	/* A sends B, Share sends A: the second must do nothing without Share */
	settings_from(&s, 1, PC_BIT_B);
	s.b[13] = PC_BIT_A;
	s.b[PC_SETTINGS_IDX_TRIGGER_L] = 50;
	xpadneo_settings_apply(&s, r, 16, 0);
	CHECK(r[14] == 0x02 && r[15] == 0x04, "compact A to B: %02x %02x", r[14], r[15]);
	CHECK(r[9] == 0xff && r[10] == 0x03, "compact trigger: %02x %02x", r[9], r[10]);
	CHECK(r[13] == 0x00, "compact hat: %02x", r[13]);

	/* A sends Share: no bit 11 is ever set without a Share button */
	settings_from(&s, 1, PC_BIT_SHARE);
	r[14] = 0x01;
	r[15] = 0x00;
	xpadneo_settings_apply(&s, r, 16, 0);
	CHECK(r[14] == 0x00 && r[15] == 0x00, "compact A to Share: %02x %02x", r[14], r[15]);
	free(r);
}

int main(void)
{
	test_defaults();
	test_single();
	test_literal();
	test_two_sources();
	test_dpad();
	test_share();
	test_triggers();
	test_rumble();
	test_short();
	test_compact();
	test_offered();

	printf("xpadneo_settings_test: %ld checks, %d failures\n", checks, failures);
	return failures ? 1 : 0;
}
