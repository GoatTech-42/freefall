//! Public #3571 (public PR #494): copy's 8-pixel minimum is checked in
//! pixels on the 0-1000 grid too, as the Python parser does.

use freefall_lines::commands::{LineParser, Parsed, parse_line};

fn grid(text: &str) -> Vec<Parsed> {
    let mut p = LineParser::new(Some(1280), Some(720), "norm1000", None, false).unwrap();
    let mut out = p.feed(text);
    out.extend(p.flush());
    out
}

#[test]
fn grid_copy_rejects_a_region_too_small_in_pixels() {
    let out = grid("click 500 500\ncopy 100 100 20 10\n"); // 26 x 7 pixels
    assert!(matches!(&out[0], Parsed::Command(c) if c.index == 0));
    match &out[1] {
        Parsed::Rejected(r) => {
            assert_eq!(r.reason, "copy needs W and H of at least 8");
            assert_eq!(r.raw, "copy 100 100 20 10");
            assert_eq!(r.index, 1);
        }
        other => panic!("expected a rejection, got {other:?}"),
    }
}

#[test]
fn grid_copy_accepts_regions_at_least_eight_pixels_across() {
    for (line, expected) in [
        ("copy 100 100 20 11", "copy 128 72 26 8"),
        ("copy 100 100 7 20", "copy 128 72 9 14"),
    ] {
        match &grid(line)[..] {
            [Parsed::Command(c)] => {
                assert_eq!(c.raw, expected);
                assert_eq!(c.as_written(), line);
                let again = parse_line(&c.raw, Some(1280), Some(720), 0, None, false);
                assert!(matches!(again, Some(Parsed::Command(p)) if p.args == c.args));
            }
            other => panic!("{line}: {other:?}"),
        }
    }
}

#[test]
fn pixel_copy_still_rejects_a_seven_pixel_width() {
    for (w, h) in [(Some(1280), Some(720)), (Some(1001), Some(1001)), (None, None)] {
        let got = parse_line("copy 100 100 7 20", w, h, 0, None, false);
        assert!(matches!(got, Some(Parsed::Rejected(_))), "{got:?}");
    }
}
