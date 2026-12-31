// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * Userspace test for driver/pc_settings.h (from xone-pc-settings.patch).
 * run.sh extracts the header and builds this file with sanitizers.
 */

#include <stdio.h>
#include <string.h>

#include "pc_settings.h"

static int failures;
static int checks;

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

/* what the driver reports in one input packet */
struct report {
	int record; /* -1: not reported */
	int start, select, a, b, x, y, tl, tr, thumbl, thumbr;
	int hat_x, hat_y;
};

/*
 * The old driver, written out by hand from gamepad.c before the patch:
 * input_report_key() turns any non-zero value into 1.
 */
static struct report old_report(unsigned int buttons, unsigned char share,
				int supports_share)
{
	struct report r;

	r.record = supports_share ? !!share : -1;
	r.start = !!(buttons & 0x0004);
	r.select = !!(buttons & 0x0008);
	r.a = !!(buttons & 0x0010);
	r.b = !!(buttons & 0x0020);
	r.x = !!(buttons & 0x0040);
	r.y = !!(buttons & 0x0080);
	r.tl = !!(buttons & 0x1000);
	r.tr = !!(buttons & 0x2000);
	r.thumbl = !!(buttons & 0x4000);
	r.thumbr = !!(buttons & 0x8000);
	r.hat_x = !!(buttons & 0x0800) - !!(buttons & 0x0400);
	r.hat_y = !!(buttons & 0x0200) - !!(buttons & 0x0100);
	return r;
}

/* the patched driver without paddles, the same steps as gamepad.c */
static struct report new_report(const struct pc_settings *s,
				unsigned int buttons, unsigned char share,
				int supports_share)
{
	struct report r;
	int share_down = !!share;
	u32 out;

	out = pc_settings_map(s, (u16)buttons |
			      (share_down ? PC_MASK(PC_BIT_SHARE) : 0));
	buttons = (u16)out;
	share_down = pc_settings_down(out, PC_BIT_SHARE);

	r.record = supports_share ? share_down : -1;
	r.start = !!(buttons & 0x0004);
	r.select = !!(buttons & 0x0008);
	r.a = !!(buttons & 0x0010);
	r.b = !!(buttons & 0x0020);
	r.x = !!(buttons & 0x0040);
	r.y = !!(buttons & 0x0080);
	r.tl = !!(buttons & 0x1000);
	r.tr = !!(buttons & 0x2000);
	r.thumbl = !!(buttons & 0x4000);
	r.thumbr = !!(buttons & 0x8000);
	r.hat_x = !!(buttons & 0x0800) - !!(buttons & 0x0400);
	r.hat_y = !!(buttons & 0x0200) - !!(buttons & 0x0100);
	return r;
}

static int same(struct report a, struct report b)
{
	return memcmp(&a, &b, sizeof(a)) == 0;
}

static void test_default_values(void)
{
	static const u8 expect[PC_SETTINGS_LEN] = {
		0x01, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b,
		0x0c, 0x0d, 0x0e, 0x0f, 0x10, 100, 100, 100, 100,
	};
	struct pc_settings s;

	memset(&s, 0xaa, sizeof(s));
	pc_settings_default(&s);
	CHECK(memcmp(s.b, expect, sizeof(expect)) == 0, "default bytes");
	CHECK(pc_settings_valid(&s), "default is valid");
}

static void test_default_buttons_equal_old(void)
{
	static const unsigned char shares[] = { 0, 1, 2, 0x80, 0xff };
	struct pc_settings s;
	unsigned int buttons, i;
	int ss;

	pc_settings_default(&s);
	for (ss = 0; ss <= 1; ss++)
		for (i = 0; i < sizeof(shares); i++)
			for (buttons = 0; buttons < 0x10000; buttons++)
				CHECK(same(old_report(buttons, shares[i], ss),
					   new_report(&s, buttons, shares[i],
						      ss)),
				      "buttons %04x share %02x supports %d",
				      buttons, shares[i], ss);
}

static void test_default_triggers_equal_old(void)
{
	unsigned int raw;

	for (raw = 0; raw <= PC_TRIGGER_MAX; raw++)
		CHECK(pc_settings_trigger((u16)raw, 100) == raw,
		      "trigger %u", raw);
}

/* xone 0.6.2 rounds: (magnitude * 100 + S16_MAX) / U16_MAX */
static void test_default_rumble_equal_upstream(void)
{
	unsigned int mag;

	for (mag = 0; mag <= 0xffff; mag++) {
		CHECK(pc_settings_rumble((u16)mag, 100) ==
			      (u8)((mag * 100 + 32767) / 65535),
		      "rumble %u", mag);
		CHECK(pc_settings_rumble((u16)mag, 0) == 0, "silent %u", mag);
	}
	CHECK(pc_settings_rumble(0xffff, 40) == 40, "40 percent at full");
	CHECK(pc_settings_rumble(0xffff, 1) == 1, "1 percent at full");
}

static void test_two_buttons_one_target(void)
{
	struct pc_settings s;
	struct report r;

	pc_settings_default(&s);
	/* B sends A as well */
	s.b[PC_SETTINGS_IDX_BUTTONS + 1] = PC_BIT_A;

	r = new_report(&s, 0x0010 | 0x0020, 0, 1); /* hold A and B */
	CHECK(r.a == 1 && r.b == 0, "both held: a %d b %d", r.a, r.b);
	r = new_report(&s, 0x0020, 0, 1); /* let go of A */
	CHECK(r.a == 1 && r.b == 0, "B still held: a %d b %d", r.a, r.b);
	r = new_report(&s, 0x0010, 0, 1); /* only A */
	CHECK(r.a == 1 && r.b == 0, "A only: a %d b %d", r.a, r.b);
	r = new_report(&s, 0, 0, 1);
	CHECK(r.a == 0 && r.b == 0, "none held");

	/* swap A and B */
	pc_settings_default(&s);
	s.b[PC_SETTINGS_IDX_BUTTONS + 0] = PC_BIT_B;
	s.b[PC_SETTINGS_IDX_BUTTONS + 1] = PC_BIT_A;
	r = new_report(&s, 0x0010, 0, 1);
	CHECK(r.a == 0 && r.b == 1, "swap A");
	r = new_report(&s, 0x0020, 0, 1);
	CHECK(r.a == 1 && r.b == 0, "swap B");

	/* Share and A both send Share */
	pc_settings_default(&s);
	s.b[PC_SETTINGS_IDX_BUTTONS + 0] = PC_BIT_SHARE;
	r = new_report(&s, 0x0010, 1, 1);
	CHECK(r.record == 1 && r.a == 0, "A and Share held");
	r = new_report(&s, 0x0010, 0, 1);
	CHECK(r.record == 1, "Share let go, A held");
	r = new_report(&s, 0, 1, 1);
	CHECK(r.record == 1, "A let go, Share held");
	r = new_report(&s, 0, 0, 1);
	CHECK(r.record == 0, "none");
}

static void test_nothing(void)
{
	struct pc_settings s;
	struct report r;
	unsigned int n;

	pc_settings_default(&s);
	for (n = 0; n < PC_SETTINGS_SOURCES; n++)
		s.b[PC_SETTINGS_IDX_BUTTONS + n] = PC_TARGET_NOTHING;

	r = new_report(&s, 0xfff0, 1, 1);
	CHECK(r.a + r.b + r.x + r.y + r.tl + r.tr + r.thumbl + r.thumbr == 0,
	      "nothing pressed");
	CHECK(r.hat_x == 0 && r.hat_y == 0 && r.record == 0, "no hat, share");

	/* Menu, View pass through, bits 0 and 1 are never reported */
	r = new_report(&s, 0x000f, 0, 1);
	CHECK(r.start == 1 && r.select == 1, "menu view stay");
	CHECK(pc_settings_map(&s, 0x0003) == 0, "bits 0, 1 dropped");
}

static void test_dpad(void)
{
	struct pc_settings s;
	struct report r;

	pc_settings_default(&s);
	r = new_report(&s, 0x0100 | 0x0200, 0, 1);
	CHECK(r.hat_y == 0, "up and down");
	r = new_report(&s, 0x0400 | 0x0800, 0, 1);
	CHECK(r.hat_x == 0, "left and right");

	/* A sends Up while Down is held: opposite, cancels */
	s.b[PC_SETTINGS_IDX_BUTTONS + 0] = PC_BIT_DPAD_U;
	r = new_report(&s, 0x0010 | 0x0200, 0, 1);
	CHECK(r.hat_y == 0 && r.a == 0, "mapped up and down");
	r = new_report(&s, 0x0010, 0, 1);
	CHECK(r.hat_y == -1, "mapped up");

	/* Left sends Right: hat from the output */
	pc_settings_default(&s);
	s.b[PC_SETTINGS_IDX_BUTTONS + 6] = PC_BIT_DPAD_R;
	r = new_report(&s, 0x0400, 0, 1);
	CHECK(r.hat_x == 1, "left sends right");
}

static void test_share_without_button(void)
{
	struct pc_settings s;
	struct report r;

	pc_settings_default(&s);
	s.b[PC_SETTINGS_IDX_BUTTONS + 0] = PC_BIT_SHARE;
	r = new_report(&s, 0x0010, 0, 0);
	CHECK(r.record == -1 && r.a == 0, "no KEY_RECORD without Share");

	/* Share sends B */
	pc_settings_default(&s);
	s.b[PC_SETTINGS_IDX_SHARE] = PC_BIT_B;
	r = new_report(&s, 0, 0x80, 1);
	CHECK(r.b == 1 && r.record == 0, "share sends B");
}

static void test_trigger_percent(void)
{
	unsigned int p, raw, v, prev;

	for (p = 1; p <= 100; p++) {
		prev = 0;
		for (raw = 0; raw <= PC_TRIGGER_MAX; raw++) {
			v = pc_settings_trigger((u16)raw, (u8)p);
			CHECK(v <= PC_TRIGGER_MAX, "p %u raw %u over", p, raw);
			CHECK(v >= prev, "p %u raw %u goes down", p, raw);
			CHECK(v >= raw, "p %u raw %u below raw", p, raw);
			prev = v;
		}
		CHECK(pc_settings_trigger(PC_TRIGGER_MAX, (u8)p) ==
			      PC_TRIGGER_MAX, "p %u full", p);
		/* full power at p percent of the pull */
		CHECK(pc_settings_trigger((u16)((PC_TRIGGER_MAX * p + 99) / 100),
					  (u8)p) == PC_TRIGGER_MAX,
		      "p %u full at its pull", p);
	}
	CHECK(pc_settings_trigger(0xffff, 1) == PC_TRIGGER_MAX, "no overflow");
	CHECK(pc_settings_trigger(512, 50) == 1023, "half");
	CHECK(pc_settings_trigger(256, 50) == 512, "quarter");
}

static const char *def_hex = "010405060708090a0b0c0d0e0f1064646464";

static int parse(const char *text, size_t len, struct pc_settings *s)
{
	return pc_settings_parse(text, len, s);
}

static int parse_str(const char *text, struct pc_settings *s)
{
	return parse(text, strlen(text), s);
}

static void put_hex(char *hex, unsigned int idx, unsigned int value)
{
	static const char digits[] = "0123456789abcdef";

	hex[idx * 2] = digits[value >> 4];
	hex[idx * 2 + 1] = digits[value & 15];
}

static void test_parse_good(void)
{
	struct pc_settings s, d;
	char buf[64];

	pc_settings_default(&d);
	memset(&s, 0, sizeof(s));
	CHECK(parse_str(def_hex, &s) && !memcmp(&s, &d, sizeof(s)),
	      "default no newline");
	snprintf(buf, sizeof(buf), "%s\n", def_hex);
	memset(&s, 0, sizeof(s));
	CHECK(parse_str(buf, &s) && !memcmp(&s, &d, sizeof(s)),
	      "default with newline");

	CHECK(parse_str("01000000000000000000000000000164010000", &s) == 0,
	      "38 digits");
	CHECK(parse_str("010000000000000000000000000001010000", &s),
	      "all nothing, minimum values");
	CHECK(s.b[14] == 1 && s.b[16] == 0 && s.b[1] == 0, "values");
	CHECK(parse_str("011010101010101010101010101064640000", &s),
	      "all share");
}

static void test_parse_bad(void)
{
	static const char *const bad[] = {
		"",
		"\n",
		"0104050607080",
		"010405060708090a0b0c0d0e0f106464646",   /* 35, odd */
		"010405060708090a0b0c0d0e0f106464646\n", /* 35 + newline */
		"010405060708090a0b0c0d0e0f10646464640", /* 37 */
		"010405060708090a0b0c0d0e0f1064646464ff",
		"010405060708090a0b0c0d0e0f1064646464\n\n",
		"010405060708090a0b0c0d0e0f1064646464 ",
		"010405060708090a0b0c0d0e0f1064646464\r\n",
		"010405060708\n90a0b0c0d0e0f1064646464",  /* newline inside */
		" 10405060708090a0b0c0d0e0f1064646464",
		"010405060708090A0B0C0D0E0F1064646464",  /* upper case */
		"0x0405060708090a0b0c0d0e0f1064646464",
		"0104050607080-9a0b0c0d0e0f1064646464",
		"0104050607080g9a0b0c0d0e0f1064646464",
	};
	struct pc_settings s, keep;
	char hex[64];
	unsigned int i, idx, v;
	int ok;

	memset(&keep, 0x5a, sizeof(keep));

	for (i = 0; i < sizeof(bad) / sizeof(bad[0]); i++) {
		s = keep;
		CHECK(!parse_str(bad[i], &s), "bad %u accepted", i);
		CHECK(!memcmp(&s, &keep, sizeof(s)), "bad %u changed out", i);
	}

	/* upper case: every digit position */
	for (i = 0; i < PC_SETTINGS_HEX_LEN; i++) {
		strcpy(hex, def_hex);
		if (hex[i] < 'a' || hex[i] > 'f')
			continue;
		hex[i] = (char)(hex[i] - 'a' + 'A');
		s = keep;
		CHECK(!parse_str(hex, &s), "upper case at %u", i);
		CHECK(!memcmp(&s, &keep, sizeof(s)), "upper case changed");
	}
	strcpy(hex, def_hex);
	hex[PC_SETTINGS_HEX_LEN - 1] = 'A'; /* 0x6A: also out of range */
	CHECK(!parse_str(hex, &s), "upper case end");

	/* non-hex characters in every position */
	for (i = 0; i < PC_SETTINGS_HEX_LEN; i++) {
		static const char junk[] = "gG xX-+\n\t\r\0zZ:/";

		for (v = 0; v < sizeof(junk) - 1; v++) {
			strcpy(hex, def_hex);
			hex[i] = junk[v];
			s = keep;
			CHECK(!parse(hex, PC_SETTINGS_HEX_LEN, &s),
			      "junk %02x at %u", junk[v], i);
			CHECK(!memcmp(&s, &keep, sizeof(s)), "junk changed");
		}
	}

	/* every value of every byte against the table */
	for (idx = 0; idx < PC_SETTINGS_LEN; idx++)
		for (v = 0; v <= 0xff; v++) {
			int want;

			if (idx == 0)
				want = v == 1;
			else if (idx <= 13)
				want = v == 0 || (v >= 4 && v <= 0x10);
			else if (idx <= 15)
				want = v >= 1 && v <= 100;
			else
				want = v <= 100;

			strcpy(hex, def_hex);
			put_hex(hex, idx, v);
			s = keep;
			ok = parse_str(hex, &s);
			CHECK(ok == want, "byte %u value %02x: got %d", idx, v,
			      ok);
			if (!want)
				CHECK(!memcmp(&s, &keep, sizeof(s)),
				      "byte %u value %02x changed", idx, v);
			else
				CHECK(s.b[idx] == v, "byte %u value %02x", idx,
				      v);
		}
}

int main(void)
{
	test_default_values();
	test_default_buttons_equal_old();
	test_default_triggers_equal_old();
	test_default_rumble_equal_upstream();
	test_two_buttons_one_target();
	test_nothing();
	test_dpad();
	test_share_without_button();
	test_trigger_percent();
	test_parse_good();
	test_parse_bad();

	printf("%d checks, %d failures\n", checks, failures);
	return failures ? 1 : 0;
}
