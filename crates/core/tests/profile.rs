use controla_core::profile::{
    page_numbers, Button, Input, LightColor, Paddle, Profile, ProfileError, Slot, CURVES_LEN,
    MAPPING_LEN,
};

fn hex(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    digits
        .chunks(2)
        .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
        .collect()
}

/// Made-up pages from the ticket.
fn mapping() -> Vec<u8> {
    let page = hex(&format!(
        "10 00040005 04050607 08090a0b0c0d0e0f {} 14141414 ff00ff000000ff00ff000000 \
         64 00 c0f050 3030 00000000 00",
        "00".repeat(11)
    ));
    assert_eq!(page.len(), MAPPING_LEN);
    page
}

fn curves() -> Vec<u8> {
    let mut page = hex(&format!("10 {}", "2b2b7f7fbfbf".repeat(4)));
    page.resize(CURVES_LEN, 0);
    page
}

fn profile() -> Profile {
    Profile::from_pages(&mapping(), &curves()).unwrap()
}

fn changed(a: &[u8], b: &[u8]) -> Vec<usize> {
    assert_eq!(a.len(), b.len());
    (0..a.len()).filter(|&i| a[i] != b[i]).collect()
}

const PADDLES: [Paddle; 4] = [
    Paddle::RightInner,
    Paddle::RightOuter,
    Paddle::LeftInner,
    Paddle::LeftOuter,
];

const INPUTS: [Input; 12] = [
    Input::A,
    Input::B,
    Input::X,
    Input::Y,
    Input::Up,
    Input::Down,
    Input::Left,
    Input::Right,
    Input::LeftBumper,
    Input::RightBumper,
    Input::LeftStickPress,
    Input::RightStickPress,
];

#[test]
fn decodes_the_known_fields() {
    let p = profile();
    assert_eq!(
        PADDLES.map(|x| p.paddle(x)),
        [Button::Nothing, Button::A, Button::Nothing, Button::B]
    );
    assert_eq!(
        INPUTS.map(|x| p.button(x)),
        [
            Button::A,
            Button::B,
            Button::X,
            Button::Y,
            Button::Up,
            Button::Down,
            Button::Left,
            Button::Right,
            Button::LeftBumper,
            Button::RightBumper,
            Button::LeftStickPress,
            Button::RightStickPress,
        ]
    );
    assert_eq!(p.brightness(), 100);
    assert_eq!(p.color(), LightColor::Custom([0xc0, 0xf0, 0x50]));
    for curve in p.curves() {
        assert_eq!(curve, [(0x2b, 0x2b), (0x7f, 0x7f), (0xbf, 0xbf)]);
    }
}

#[test]
fn curves_are_in_page_order() {
    let mut page = curves();
    for (i, byte) in page[1..25].iter_mut().enumerate() {
        *byte = i as u8;
    }
    let p = Profile::from_pages(&mapping(), &page).unwrap();
    assert_eq!(p.curves()[0], [(0, 1), (2, 3), (4, 5)]);
    assert_eq!(p.curves()[3], [(18, 19), (20, 21), (22, 23)]);
}

#[test]
fn unchanged_profile_encodes_identically() {
    assert_eq!(profile().to_pages(), (mapping(), curves()));
}

#[test]
fn one_paddle_changes_one_byte() {
    for (i, paddle) in PADDLES.into_iter().enumerate() {
        let mut p = profile();
        p.set_paddle(paddle, Button::Y);
        assert_eq!(p.paddle(paddle), Button::Y);
        let (m, c) = p.to_pages();
        assert_eq!(changed(&mapping(), &m), [1 + i]);
        assert_eq!(c, curves());
    }
}

#[test]
fn one_button_changes_one_byte() {
    for (i, input) in INPUTS.into_iter().enumerate() {
        let mut p = profile();
        p.set_button(input, Button::Unknown(0xee));
        assert_eq!(changed(&mapping(), &p.to_pages().0), [5 + i]);
    }
}

#[test]
fn button_codes_and_unknown_codes() {
    for code in 0..=u8::MAX {
        let button = Button::from_code(code);
        assert_eq!(button.code(), code);
        let known = code == 0 || (0x04..=0x0f).contains(&code);
        assert_eq!(!matches!(button, Button::Unknown(_)), known, "{code:#x}");
    }
}

#[test]
fn brightness() {
    let mut p = profile();
    p.set_brightness(0).unwrap();
    assert_eq!(changed(&mapping(), &p.to_pages().0), [44]);
    assert_eq!(p.set_brightness(101), Err(ProfileError::Brightness(101)));
    assert_eq!(p.brightness(), 0);
}

#[test]
fn default_color_keeps_the_old_rgb() {
    let mut p = profile();
    p.set_default_color();
    assert_eq!(p.color(), LightColor::Default);
    assert_eq!(changed(&mapping(), &p.to_pages().0), [45]);
    p.set_custom_color([1, 2, 3]);
    assert_eq!(p.color(), LightColor::Custom([1, 2, 3]));
    assert_eq!(changed(&mapping(), &p.to_pages().0), [46, 47, 48]);
}

#[test]
fn unknown_color_mode_is_kept() {
    let mut m = mapping();
    m[45] = 0x7a;
    let p = Profile::from_pages(&m, &curves()).unwrap();
    assert_eq!(p.color(), LightColor::Unknown(0x7a));
    assert_eq!(p.to_pages().0, m);
}

#[test]
fn wrong_lengths_are_errors() {
    for len in (0..200).filter(|&n| n != MAPPING_LEN) {
        let error = Profile::from_pages(&vec![0; len], &curves()).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("mapping page has {len} bytes, expected 56")
        );
    }
    for len in (0..200).filter(|&n| n != CURVES_LEN) {
        let error = Profile::from_pages(&mapping(), &vec![0; len]).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("curves page has {len} bytes, expected 43")
        );
    }
}

/// xorshift64: enough for test bytes.
struct Random(u64);

impl Random {
    fn byte(&mut self) -> u8 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 24) as u8
    }

    fn page(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.byte()).collect()
    }
}

#[test]
fn random_pages_keep_every_byte() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for _ in 0..2000 {
        let (m, c) = (random.page(MAPPING_LEN), random.page(CURVES_LEN));
        let mut p = Profile::from_pages(&m, &c).unwrap();
        for paddle in PADDLES {
            p.set_paddle(paddle, p.paddle(paddle));
        }
        for input in INPUTS {
            p.set_button(input, p.button(input));
        }
        let _ = (p.brightness(), p.color(), p.curves());
        assert_eq!(p.to_pages(), (m.clone(), c.clone()));

        let paddle = PADDLES[usize::from(random.byte() % 4)];
        p.set_paddle(paddle, Button::from_code(random.byte()));
        p.set_brightness(random.byte() % 101).unwrap();
        p.set_custom_color([random.byte(), random.byte(), random.byte()]);
        let (new_m, new_c) = p.to_pages();
        let allowed = [1 + paddle as usize, 44, 45, 46, 47, 48];
        assert!(changed(&m, &new_m).iter().all(|i| allowed.contains(i)));
        assert_eq!(new_c, c);
    }
}

#[test]
fn page_numbers_per_profile_and_layer() {
    for (slot, shift, pages) in [
        (Slot::One, false, (0x20, 0x21)),
        (Slot::Two, false, (0x22, 0x23)),
        (Slot::Three, false, (0x24, 0x25)),
        (Slot::One, true, (0x26, 0x27)),
        (Slot::Two, true, (0x28, 0x29)),
        (Slot::Three, true, (0x2a, 0x2b)),
    ] {
        assert_eq!(page_numbers(slot, shift), pages);
    }
}
