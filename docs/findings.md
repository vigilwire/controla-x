# What we know so far

Hardware tested: Elite Series 2 (firmware 5.23.6.0), wireless dongle `045e:02fe`, xone 0.6.0, Arch-based system, kernel 7.3.

| Question | Answer | How we know |
|---|---|---|
| Battery level over the dongle | YES, 4 levels, no percentage | xone + UPower, seen live |
| Charging state in the protocol | YES, status byte bits 4-5 (1 = charging) | Microsoft MS-GIPUSB, table 30 |
| Does xone pass it on? | NO, the bits are ignored | xone source, `gip_handle_pkt_status` |
| Does the Elite 2 send it over the dongle? | **YES**: status `8b` became `9b` on plugging the charger and back on unplugging, although the spec expects "not charging" when wireless | probe, 2026-12-25 |
| Read Elite 2 profiles over the cable | Reported by the xbelite2 project, not tested by us | its protocol notes (firmware 5.17) |
| Read Elite 2 profiles over the dongle | **YES**: 12 of 12 paddle bindings matched the official app | probe, 2026-12-25, firmware 5.23.6.0 |
| Live test over the dongle: buttons, sticks, triggers, both grips, reconnect | **YES** | tried by hand with the app, 2026-12-25 |
| Command `4d 07 00` (raw paddles) | AVOID: very likely resets the active profile to 1 at connect | our tests, 5 of 5 runs fit |
| Profiles stored on the controller | Survive power-off and Windows restarts | our tests |
| Official app in a Windows VM | Works over the cable; dongle in the VM worked for one test, handover from the host is delicate | our tests |

## Known answers to check a profile read against
Outer/inner paddle bindings were written down from the official app for all 3 slots, so a read is only trusted if it matches them.

## Failures seen in real life (each becomes a `doctor` check)
| Symptom | Cause | Fix |
|---|---|---|
| Controller dead after a kernel update | DKMS did not build for the running kernel | install matching headers, `dkms autoinstall` |
| DKMS build fails on a new kernel | driver older than the kernel change | newer driver version |
| Dongle found, never connects | firmware file missing | firmware package |
| Dongle taken by the wrong driver | `mt76x2u` or `xpad` loaded first | blacklist file |
| Log full of `process failed: -22`, then `-110` | dongle locked up; a reboot does not help | unplug 10 s, use another port |
| Modules refuse to load | Secure Boot with unsigned modules | sign the modules |
| Controller on, but not here | it connected to another device over Bluetooth | pair it to the dongle again |
| Random drops | not solved | light blinking = link lost, light off = controller off |

## Probe details (2026-12-25)
- Paddle bytes 1-4 of a mapping page are: right inner, right outer, left inner, left outer.
- Which paddle is which, pressed by hand 2026-12-25: right OUTER is the LOWER right paddle (P2), right INNER the upper right one (P1). Left side, also pressed: left OUTER is the LOWER left paddle (P4), left INNER the upper left one (P3).
- Second byte of the reply was `80` only for the first pages of the selected profile. Maybe "active profile"; not proven.
- 56-byte mapping pages were sent 3-4 times each and pages `27`, `29`, `2b` never answered: the controller repeats a reply until it is acknowledged properly. The real driver code must acknowledge these replies and wait for each answer.
- Bytes 32-41 ("saturation" in the xbelite2 notes) were `02` in two profiles that work normally in games, so that description is doubtful. Do not write them until understood.
- WRITING over the dongle: not tested.
- Timing: each unacknowledged reply came exactly 4 times, 250 ms apart. xone names every acknowledged packet as a system packet, but these replies are not. `driver/xone-profiles.patch` names them as sent; tested 2026-12-25: every page answers in 14-23 ms, also `27`, `29` and `2b`, and five full reads in a row were identical.
- Light color (bytes 45-48) and brightness layout: the colors shown for all three profiles match the real lights, confirmed by eye 2026-12-25.
- App with real profiles: paddles of all three profiles confirmed by hand, 2026-12-25.

## Writing profiles: what others found (not tested by us)
Sources: protocol notes of lemonxah/xbelite2 and jamesboehmer/xbelite2-configurator (USB captures of the official app, over the cable).
- Unlock `03`, write `01 <page> <size> <data>`, commit `03` (same bytes as unlock). Without the commit a change is lost when the controller switches off.
- The official app also sends `07 00` before the commit. We leave it out: it is the command that very likely resets the active profile. Whether a write lasts without it is the first thing to test.
- They disagree on `05`: read the device name, or unknown. Not used by us.
- The first reply byte `80` marks the active profile, according to one of them; fits what we saw.
- Mapping bytes 28-31: vibration strength 0-100: right grip, left grip, right trigger, left trigger (one of them tested this on a controller, the other names the motors differently). Bytes 32-41: trigger and stick range; the official app wrote the same value into all four. Curves byte 27: stick inversion.
- The official app writes the normal AND the shift pages of a profile together.

## Writing profiles: first test on our controller, 2026-12-25
`driver/write-test.sh` with the write patch, no WARN and no FAIL:
- Page 2b written back unchanged: accepted, all 12 pages the same.
- Page 24 (profile 3), brightness byte 44 set to 20%: read back as written, no other page changed, the light got dimmer.
- The change survived switching the controller off and on. So unlock, write, commit is enough; the `07 00` of the official app is not needed.
- Page 24 restored; afterwards all 12 pages equal the backup made before the test. Kernel log clean.
- This ran over the USB cable (firmware 5.17). Writing through the wireless adapter is not tested yet.
- Not tested yet: button and paddle bytes, curves with new values, writing the shift pages of a profile together with the normal ones.
- Correction to the first write test: no profile was marked `80` when we looked afterwards, so its "selected profile did not change" may have compared nothing with nothing. The first save of a button has to check this with a profile chosen.
- Mapping byte 0 is `10` on two profiles and `11` on one, all with changed paddles that work. So it is no "changed" mark that a writer must set; we leave it alone and refuse other values.
- With profile 2 chosen on the controller, pages 22 and 23 carry the mark `80` and no other. Earlier, after the off-and-on of the write test, there was none (which profile was chosen then is not known). Supports "80 = profile in use".

## First button saved from the app, 2026-12-25 (cable, profile 2 in use)
- Upper right paddle of profile 2 from Nothing to Y: helper ran through the password window, all 12 pages compared, one byte changed, nothing else. Kernel log clean.
- The change worked AT ONCE on the profile in use, without choosing it again. `07 00` is not needed for that either.
- The mark stayed on pages 22 and 23: the save did not change the selected profile.
- Still open: does a button change last after switching off, is the password asked for a second save right after the first, saving through the wireless adapter.
- A button change also lasts after switching the controller off and on (seen by hand).
- Triggers on profile 2, whose mapping bytes 32-41 hold `02`: RT jumps 0 to 1023, LT 0, 511, 1023. Fits the xbelite2 notes (a small value makes the trigger all or nothing). To compare with profile 3, which holds `ff`.
- Second save, 19 minutes after the first: upper left paddle of profile 2 from Nothing to X, one byte changed, nothing else. The helper started 6 s after the backup, so the password window was waiting again.

## Write test through the wireless adapter, 2026-12-25
`driver/write-test.sh`, connected by the dongle, a profile chosen: no WARN, no FAIL. Light of profile 3 dimmed (seen by hand), lasted after switching off and on, put back; afterwards only the two paddles saved earlier differ from the first backup. The app now allows saving over both.
- The mark follows the chosen profile there too, and is still there after switching off and on.
- Not tested yet: a button saved from the app through the wireless adapter.
- A button saved from the app through the wireless adapter works too: upper left paddle of profile 2 from X to Nothing, one byte changed.

## Switching the profile from the computer
No command for it was found: not in the notes of the two xbelite2 projects, not in xone or xpad. Microsoft describes only the profile button. Reading the mark `80` works at any time, so the app follows the controller instead.
- The profile button goes 1, 2, 3, none. In the last place no light is on and no page carries the mark: the controller uses its own default settings, which none of the known pages hold (seen by hand, 2026-12-25).
- Trigger range: profile 3 (bytes 32/34/38/40 = `ff`) climbs smoothly on the Test page, profile 2 (`02`) jumps. Seen by hand. The two other bytes may also limit the sticks, as one source says; not checked yet.
- Light color saved from the app, wireless, profile 3 in use: `#c2f654` to `#0040ff`, only the three color bytes changed; it works.
- Trigger range saved from the app (wireless, profile 3): 100% to 50%, only bytes 32/34/38/40 changed, `ff` to `80`. Tried by hand: full at about half way, both sticks still reach 100%.
- Vibration saved from the app (wireless, profile 3): byte 31 (labelled left trigger) 40 to 100, byte 30 (labelled right trigger) 39 to 10. The grip bytes 28/29 stayed at 40. Open: which bytes belong to the grips. If the left grip now feels clearly stronger on the Test page, the labels of 28/29 and 30/31 are swapped.
- With bytes 31/30 at 100/10 and 28/29 both at 40, the two grips feel about the same on the Test page. So 30/31 are not the grips, which fits the labels. Still to show: that 28/29 change the grips, and which of them is left.
