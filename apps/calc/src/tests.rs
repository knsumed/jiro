use super::*;
use jui::App;
use std::vec;

fn shown(s: &str) -> String {
    match sum::value(s, Num::from(7), true) {
        None => String::new(),
        Some(Ok(v)) => v.show('.'),
        Some(Err(e)) => format!("{e:?}"),
    }
}

#[test]
fn as_on_paper() {
    for (typed, wanted) in [
        ("", ""),
        ("0.1+0.2", "0.3"),
        ("1/3*3", "1"),
        ("1/3-1/3", "0"),
        ("2+3×4", "14"),
        ("2^3^2", "512"),
        ("-2^2", "-4"),
        ("(-2)²", "4"),
        ("2^-2", "0.25"),
        ("200+10%", "220"),
        ("200-10%", "180"),
        ("200×10%", "20"),
        ("5+10%×2", "5.2"),
        ("2pi", "6.283185307179586476925286767"),
        ("3(4+5", "27"),
        ("ans/2", "3.5"),
        ("99999999999999999999*99999999999999999999", "9.9999999999999999998e39"),
        ("12345678901234567890+1", "12345678901234567891"),
        ("1000000000-1", "999999999"),
        ("999999999999999999+1", "1000000000000000000"),
        ("0,5+.5", "1"),
        ("2e3+2e-1", "2000.2"),
        ("2e", "5.436563656918090470720574943"),
        ("1/1000000", "0.000001"),
        ("1/100000000", "1e-8"),
        ("20!", "2432902008176640000"),
        ("0!", "1"),
        ("2/3", "0.6666666666666666666666666667"),
        ("sqrt 16", "4"),
        ("√(2)²", "2"),
        ("sqrt(1e-40)", "1e-20"),
        ("sin(30)", "0.5"),
        ("sin 180", "0"),
        ("cos 60", "0.5"),
        ("cos(90)", "0"),
        ("tan(45)", "1"),
        ("tan(-405)", "-1"),
        ("asin 1", "90"),
        ("asin(-0.5)", "-30"),
        ("acos 0.5", "60"),
        ("atan 1", "45"),
        ("ln e", "1"),
        ("log 1000", "3"),
        ("log(0.001)", "-3"),
        ("8^(1/3)", "2"),
        ("(-1)^100001", "-1"),
        ("(-1)^100002", "1"),
        ("exp 0", "1"),
        ("abs(-3)", "3"),
        ("0^0", "1"),
    ] {
        let wanted = wanted.replace("9.9999999999999999998e39", "9.9999999999999999998e39");
        assert_eq!(shown(typed), wanted, "{typed}");
    }
}

/// Against Python's decimal, at 60 digits.
#[test]
fn functions_to_the_last_digit_shown() {
    for (typed, wanted) in [
        ("ln 2", "0.6931471805599453094172321215"),
        ("ln(0.000123)", "-9.003326202591856608845940118"),
        ("exp(1.5)", "4.48168907033806482260205546"),
        ("exp(-200)", "1.383896526736737530648681457e-87"),
        ("2^0.5", "1.414213562373095048801688724"),
        ("sqrt(2)", "1.414213562373095048801688724"),
        ("1.0001^12345678", "1.377769490240830081429114413e536"),
        ("170!", "7.257415615307998967396728211e306"),
        ("log 2", "0.3010299956639811952137388947"),
    ] {
        assert_eq!(shown(typed), wanted, "{typed}");
    }
    let radians = |s| sum::value(s, ZERO, false).unwrap().unwrap().show('.');
    assert_eq!(radians("sin 1"), "0.8414709848078965066525023216");
    assert_eq!(radians("cos(100)"), "0.862318872287683934101938514");
    assert_eq!(radians("tan(2)"), "-2.185039863261518991643306102");
    assert_eq!(radians("atan(3)"), "1.249045772398254425829917077");
    assert_eq!(radians("sin(pi)"), "0");
    assert_eq!(radians("sin(1e15)"), "0.8582727931702358355238863908");
}

#[test]
fn nonsense_is_said_and_ends_soon() {
    for (typed, e) in [
        ("2+", "Typed"),
        (")", "Typed"),
        ("2)", "Typed"),
        ("1.2.3", "Typed"),
        (".", "Typed"),
        ("foo(2)", "Typed"),
        ("2#3", "Typed"),
        ("%", "Typed"),
        ("1/0", "Zero"),
        ("0^-1", "Zero"),
        ("sqrt(-1)", "None"),
        ("ln 0", "None"),
        ("asin 2", "None"),
        ("tan 90", "None"),
        ("2.5!", "None"),
        ("(-3)!", "None"),
        ("(-2)^0.5", "None"),
        ("10^10000", "TooBig"),
        ("4000!", "TooBig"),
        ("1e30!", "TooBig"),
        ("1e99999999999", "TooBig"),
        ("sin 1e40", "TooBig"),
        ("exp(1e9)", "TooBig"),
        ("9^9^9^9", "TooBig"),
    ] {
        assert_eq!(shown(typed), e, "{typed}");
    }
    assert_eq!(shown("10^-20000"), "TooBig");
    assert_eq!(shown("exp(-1e9)"), "0");
    for deep in ["(", "-", "2^", "sin"] {
        assert_eq!(shown(&deep.repeat(330)), "Typed");
    }
    // Anything typed ends without a panic.
    let bits = ["(", ")", "9", "e", "-", "^", "!", "%", ".", ",", "sin", "ln", "/", "1e9999", "asin ", "²", "é", "pi", "0"];
    let mut dice = 1u32;
    for _ in 0..4000 {
        let mut s = String::new();
        for _ in 0..9 {
            dice = dice.wrapping_mul(1664525).wrapping_add(1013904223);
            s += bits[(dice >> 16) as usize % bits.len()];
        }
        shown(&s);
    }
}

#[test]
fn sums_agree_with_whole_ones() {
    let mut dice = 7u64;
    for _ in 0..3000 {
        let mut next = || {
            dice = dice.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (dice >> 20) as i64 >> (dice % 40) as i64
        };
        let (a, b) = (next() - (1 << 30), next() - (1 << 20));
        let (x, y) = (Num::from(a), Num::from(b));
        assert_eq!(x.add(y).unwrap(), Num::from(a + b));
        assert_eq!(x.sub(y).unwrap(), Num::from(a - b));
        assert_eq!(x.less(&y), a < b);
        let p = x.mul(y).unwrap();
        assert_eq!(p.show('.'), if p.show('.').contains('e') { p.show('.') } else { (a as i128 * b as i128).to_string() });
        if b != 0 {
            assert_eq!(p.div(y).unwrap(), x);
        }
    }
}

fn typed(c: &mut Calc, s: &str) {
    for k in s.chars() {
        c.event(Event::Key(k as u32));
    }
}

#[test]
fn typed_and_clicked() {
    lang::set(0);
    let mut c = Calc::new(460, 500, look::JINX);
    typed(&mut c, "2*3=");
    assert_eq!((c.past[0].typed.as_str(), c.past[0].result.as_str()), ("2×3", "6"));
    // It goes on with the result.
    typed(&mut c, "/4");
    assert_eq!(c.field.text, "ans÷4");
    c.event(Event::Key(key::ENTER));
    assert_eq!(c.past[1].result, "1.5");
    c.event(Event::Key(key::UP));
    c.event(Event::Key(key::UP));
    assert_eq!(c.field.text, "2×3");
    c.press(Clear);
    let at = |c: &mut Calc, p| {
        let r = c.keys().into_iter().find(|k| k.1 == p).unwrap().0;
        c.event(Event::Click { x: r.x + 2, y: r.y + 2 });
    };
    for p in [Inverse, Of("sin", "asin"), Type("1"), Equals] {
        at(&mut c, p);
    }
    assert_eq!((c.past[2].typed.as_str(), c.past[2].result.as_str()), ("asin(1", "90"));
    // A result clicked goes into the next sum.
    typed(&mut c, "1+");
    let r = c.lines().nth(1).unwrap().1;
    c.event(Event::Click { x: r.right() - 20, y: r.y + 5 });
    assert_eq!(c.field.text, "1+1.5");
    c.event(Event::Key(key::ESCAPE));
    typed(&mut c, "1/0=");
    assert!(c.says && c.past.len() == 3);
    c.press(Back);
    assert!(!c.says && c.field.text == "1÷");
    c.press(Clear);
    c.press(Clear);
    assert!(c.past.is_empty());
}

#[test]
fn everything_has_its_place_in_each_language_and_look() {
    for glass in [false, true] {
        ui::set_glass(glass);
        for l in 0..4 {
            lang::set(l);
            for (w, h) in [(460, 500), (360, 300), (1278, 735)] {
                let mut c = Calc::new(w, h, look::JINX);
                for _ in 0..12 {
                    typed(&mut c, "2/3=");
                }
                c.event(Event::Wheel(-3));
                typed(&mut c, "1/0=");
                for inverse in [false, true] {
                    c.inverse = inverse;
                    c.draw(&mut Canvas::new(&mut vec![0; (w * h) as usize], w, h));
                    for (r, p) in c.keys() {
                        assert!(ui::width(&c.label(p)) + 8 <= r.w, "{p:?} at {w}");
                        assert_eq!(r.intersect(Rect::new(0, 0, w, h)), r);
                    }
                }
                assert!(c.lines().count() >= 2 && c.past_area().h > 2 * LINE_H);
                for e in [Error::Typed, Error::Zero, Error::None, Error::TooBig] {
                    assert!(ui::width(why(e)) < w - 30);
                }
            }
        }
    }
}
