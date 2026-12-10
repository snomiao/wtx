//! The tables of @xterm/headless 6.0.0 that decide what a character becomes:
//! the Unicode version 6 widths of its default provider
//! (src/common/input/UnicodeV6.ts, the only one it ships), and the
//! character sets of ESC ( C and friends (src/common/data/Charsets.ts).
//!
//! Proven with the rest of crate::render against the real package
//! (rs/parity/render.ts, rs/src/testdata/render.json).

use std::sync::OnceLock;

const BMP_COMBINING: &[(u32, u32)] = &[
    (0x0300, 0x036F),
    (0x0483, 0x0486),
    (0x0488, 0x0489),
    (0x0591, 0x05BD),
    (0x05BF, 0x05BF),
    (0x05C1, 0x05C2),
    (0x05C4, 0x05C5),
    (0x05C7, 0x05C7),
    (0x0600, 0x0603),
    (0x0610, 0x0615),
    (0x064B, 0x065E),
    (0x0670, 0x0670),
    (0x06D6, 0x06E4),
    (0x06E7, 0x06E8),
    (0x06EA, 0x06ED),
    (0x070F, 0x070F),
    (0x0711, 0x0711),
    (0x0730, 0x074A),
    (0x07A6, 0x07B0),
    (0x07EB, 0x07F3),
    (0x0901, 0x0902),
    (0x093C, 0x093C),
    (0x0941, 0x0948),
    (0x094D, 0x094D),
    (0x0951, 0x0954),
    (0x0962, 0x0963),
    (0x0981, 0x0981),
    (0x09BC, 0x09BC),
    (0x09C1, 0x09C4),
    (0x09CD, 0x09CD),
    (0x09E2, 0x09E3),
    (0x0A01, 0x0A02),
    (0x0A3C, 0x0A3C),
    (0x0A41, 0x0A42),
    (0x0A47, 0x0A48),
    (0x0A4B, 0x0A4D),
    (0x0A70, 0x0A71),
    (0x0A81, 0x0A82),
    (0x0ABC, 0x0ABC),
    (0x0AC1, 0x0AC5),
    (0x0AC7, 0x0AC8),
    (0x0ACD, 0x0ACD),
    (0x0AE2, 0x0AE3),
    (0x0B01, 0x0B01),
    (0x0B3C, 0x0B3C),
    (0x0B3F, 0x0B3F),
    (0x0B41, 0x0B43),
    (0x0B4D, 0x0B4D),
    (0x0B56, 0x0B56),
    (0x0B82, 0x0B82),
    (0x0BC0, 0x0BC0),
    (0x0BCD, 0x0BCD),
    (0x0C3E, 0x0C40),
    (0x0C46, 0x0C48),
    (0x0C4A, 0x0C4D),
    (0x0C55, 0x0C56),
    (0x0CBC, 0x0CBC),
    (0x0CBF, 0x0CBF),
    (0x0CC6, 0x0CC6),
    (0x0CCC, 0x0CCD),
    (0x0CE2, 0x0CE3),
    (0x0D41, 0x0D43),
    (0x0D4D, 0x0D4D),
    (0x0DCA, 0x0DCA),
    (0x0DD2, 0x0DD4),
    (0x0DD6, 0x0DD6),
    (0x0E31, 0x0E31),
    (0x0E34, 0x0E3A),
    (0x0E47, 0x0E4E),
    (0x0EB1, 0x0EB1),
    (0x0EB4, 0x0EB9),
    (0x0EBB, 0x0EBC),
    (0x0EC8, 0x0ECD),
    (0x0F18, 0x0F19),
    (0x0F35, 0x0F35),
    (0x0F37, 0x0F37),
    (0x0F39, 0x0F39),
    (0x0F71, 0x0F7E),
    (0x0F80, 0x0F84),
    (0x0F86, 0x0F87),
    (0x0F90, 0x0F97),
    (0x0F99, 0x0FBC),
    (0x0FC6, 0x0FC6),
    (0x102D, 0x1030),
    (0x1032, 0x1032),
    (0x1036, 0x1037),
    (0x1039, 0x1039),
    (0x1058, 0x1059),
    (0x1160, 0x11FF),
    (0x135F, 0x135F),
    (0x1712, 0x1714),
    (0x1732, 0x1734),
    (0x1752, 0x1753),
    (0x1772, 0x1773),
    (0x17B4, 0x17B5),
    (0x17B7, 0x17BD),
    (0x17C6, 0x17C6),
    (0x17C9, 0x17D3),
    (0x17DD, 0x17DD),
    (0x180B, 0x180D),
    (0x18A9, 0x18A9),
    (0x1920, 0x1922),
    (0x1927, 0x1928),
    (0x1932, 0x1932),
    (0x1939, 0x193B),
    (0x1A17, 0x1A18),
    (0x1B00, 0x1B03),
    (0x1B34, 0x1B34),
    (0x1B36, 0x1B3A),
    (0x1B3C, 0x1B3C),
    (0x1B42, 0x1B42),
    (0x1B6B, 0x1B73),
    (0x1DC0, 0x1DCA),
    (0x1DFE, 0x1DFF),
    (0x200B, 0x200F),
    (0x202A, 0x202E),
    (0x2060, 0x2063),
    (0x206A, 0x206F),
    (0x20D0, 0x20EF),
    (0x302A, 0x302F),
    (0x3099, 0x309A),
    (0xA806, 0xA806),
    (0xA80B, 0xA80B),
    (0xA825, 0xA826),
    (0xFB1E, 0xFB1E),
    (0xFE00, 0xFE0F),
    (0xFE20, 0xFE23),
    (0xFEFF, 0xFEFF),
    (0xFFF9, 0xFFFB),
];

const HIGH_COMBINING: &[(u32, u32)] = &[
    (0x10A01, 0x10A03),
    (0x10A05, 0x10A06),
    (0x10A0C, 0x10A0F),
    (0x10A38, 0x10A3A),
    (0x10A3F, 0x10A3F),
    (0x1D167, 0x1D169),
    (0x1D173, 0x1D182),
    (0x1D185, 0x1D18B),
    (0x1D1AA, 0x1D1AD),
    (0x1D242, 0x1D244),
    (0xE0001, 0xE0001),
    (0xE0020, 0xE007F),
    (0xE0100, 0xE01EF),
];

/// The BMP lookup table UnicodeV6's constructor fills, in its order.
fn table() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = vec![1u8; 65536];
        let fill = |t: &mut Vec<u8>, v: u8, start: usize, end: usize| t[start..end].iter_mut().for_each(|x| *x = v);
        t[0] = 0;
        fill(&mut t, 0, 1, 32);
        fill(&mut t, 0, 0x7f, 0xa0);
        fill(&mut t, 2, 0x1100, 0x1160);
        t[0x2329] = 2;
        t[0x232a] = 2;
        fill(&mut t, 2, 0x2e80, 0xa4d0);
        t[0x303f] = 1;
        fill(&mut t, 2, 0xac00, 0xd7a4);
        fill(&mut t, 2, 0xf900, 0xfb00);
        fill(&mut t, 2, 0xfe10, 0xfe1a);
        fill(&mut t, 2, 0xfe30, 0xfe70);
        fill(&mut t, 2, 0xff00, 0xff61);
        fill(&mut t, 2, 0xffe0, 0xffe7);
        for &(a, b) in BMP_COMBINING {
            fill(&mut t, 0, a as usize, b as usize + 1);
        }
        t
    })
}

fn bisearch(ucs: u32, data: &[(u32, u32)]) -> bool {
    let mut min: i64 = 0;
    let mut max: i64 = data.len() as i64 - 1;
    if ucs < data[0].0 || ucs > data[max as usize].1 {
        return false;
    }
    while max >= min {
        let mid = (min + max) >> 1;
        if ucs > data[mid as usize].1 {
            min = mid + 1;
        } else if ucs < data[mid as usize].0 {
            max = mid - 1;
        } else {
            return true;
        }
    }
    false
}

/// `UnicodeV6.wcwidth`.
pub fn wcwidth(num: u32) -> u32 {
    if num < 32 {
        return 0;
    }
    if num < 127 {
        return 1;
    }
    if num < 65536 {
        return table()[num as usize] as u32;
    }
    if bisearch(num, HIGH_COMBINING) {
        return 0;
    }
    if (0x20000..=0x2fffd).contains(&num) || (0x30000..=0x3fffd).contains(&num) {
        return 2;
    }
    1
}

/// `UnicodeV6.charProperties`: `width << 1 | shouldJoin` (the kind is 0).
pub fn char_properties(codepoint: u32, preceding: u32) -> u32 {
    let mut width = wcwidth(codepoint);
    let mut should_join = width == 0 && preceding != 0;
    if should_join {
        let old_width = (preceding >> 1) & 3;
        if old_width == 0 {
            should_join = false;
        } else if old_width > width {
            width = old_width;
        }
    }
    ((width & 3) << 1) | should_join as u32
}

/// A character set of `CHARSETS` (the object, so that `C` and `5`, `E`
/// and `6`, `H` and `7` are one). `B` (US ASCII) is `undefined` there, which
/// is `None` here.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Charset {
    DecGraphics,
    Uk,
    Dutch,
    Finnish,
    French,
    FrenchCanadian,
    German,
    Italian,
    NorwegianDanish,
    Spanish,
    Swedish,
    Swiss,
}

/// The final bytes `CHARSETS` has a key for, in `for (const flag in
/// CHARSETS)` order (a handler is registered for each, `B` included).
pub const CHARSET_FLAGS: &[u8] = b"04567ABCRQKYEZH=";

/// `CHARSETS[flag]`.
pub fn charset_of(flag: u8) -> Option<Charset> {
    Some(match flag {
        b'0' => Charset::DecGraphics,
        b'A' => Charset::Uk,
        b'4' => Charset::Dutch,
        b'C' | b'5' => Charset::Finnish,
        b'R' => Charset::French,
        b'Q' => Charset::FrenchCanadian,
        b'K' => Charset::German,
        b'Y' => Charset::Italian,
        b'E' | b'6' => Charset::NorwegianDanish,
        b'Z' => Charset::Spanish,
        b'H' | b'7' => Charset::Swedish,
        b'=' => Charset::Swiss,
        _ => return None,
    })
}

/// `charset[String.fromCharCode(code)]`, and of what it is, `.charCodeAt(0)`.
pub fn charset_map(cs: Charset, code: u32) -> Option<u32> {
    let c = char::from_u32(code)?;
    let to: char = match cs {
        Charset::DecGraphics => match c {
            '`' => '\u{25c6}',
            'a' => '\u{2592}',
            'b' => '\u{2409}',
            'c' => '\u{240c}',
            'd' => '\u{240d}',
            'e' => '\u{240a}',
            'f' => '\u{00b0}',
            'g' => '\u{00b1}',
            'h' => '\u{2424}',
            'i' => '\u{240b}',
            'j' => '\u{2518}',
            'k' => '\u{2510}',
            'l' => '\u{250c}',
            'm' => '\u{2514}',
            'n' => '\u{253c}',
            'o' => '\u{23ba}',
            'p' => '\u{23bb}',
            'q' => '\u{2500}',
            'r' => '\u{23bc}',
            's' => '\u{23bd}',
            't' => '\u{251c}',
            'u' => '\u{2524}',
            'v' => '\u{2534}',
            'w' => '\u{252c}',
            'x' => '\u{2502}',
            'y' => '\u{2264}',
            'z' => '\u{2265}',
            '{' => '\u{03c0}',
            '|' => '\u{2260}',
            '}' => '\u{00a3}',
            '~' => '\u{00b7}',
            _ => return None,
        },
        Charset::Uk => match c {
            '#' => '£',
            _ => return None,
        },
        Charset::Dutch => match c {
            '#' => '£',
            '@' => '¾',
            '[' => 'i', // 'ij': its first code unit
            '\\' => '½',
            ']' => '|',
            '{' => '¨',
            '|' => 'f',
            '}' => '¼',
            '~' => '´',
            _ => return None,
        },
        Charset::Finnish => match c {
            '[' => 'Ä',
            '\\' => 'Ö',
            ']' => 'Å',
            '^' => 'Ü',
            '`' => 'é',
            '{' => 'ä',
            '|' => 'ö',
            '}' => 'å',
            '~' => 'ü',
            _ => return None,
        },
        Charset::French => match c {
            '#' => '£',
            '@' => 'à',
            '[' => '°',
            '\\' => 'ç',
            ']' => '§',
            '{' => 'é',
            '|' => 'ù',
            '}' => 'è',
            '~' => '¨',
            _ => return None,
        },
        Charset::FrenchCanadian => match c {
            '@' => 'à',
            '[' => 'â',
            '\\' => 'ç',
            ']' => 'ê',
            '^' => 'î',
            '`' => 'ô',
            '{' => 'é',
            '|' => 'ù',
            '}' => 'è',
            '~' => 'û',
            _ => return None,
        },
        Charset::German => match c {
            '@' => '§',
            '[' => 'Ä',
            '\\' => 'Ö',
            ']' => 'Ü',
            '{' => 'ä',
            '|' => 'ö',
            '}' => 'ü',
            '~' => 'ß',
            _ => return None,
        },
        Charset::Italian => match c {
            '#' => '£',
            '@' => '§',
            '[' => '°',
            '\\' => 'ç',
            ']' => 'é',
            '`' => 'ù',
            '{' => 'à',
            '|' => 'ò',
            '}' => 'è',
            '~' => 'ì',
            _ => return None,
        },
        Charset::NorwegianDanish => match c {
            '@' => 'Ä',
            '[' => 'Æ',
            '\\' => 'Ø',
            ']' => 'Å',
            '^' => 'Ü',
            '`' => 'ä',
            '{' => 'æ',
            '|' => 'ø',
            '}' => 'å',
            '~' => 'ü',
            _ => return None,
        },
        Charset::Spanish => match c {
            '#' => '£',
            '@' => '§',
            '[' => '¡',
            '\\' => 'Ñ',
            ']' => '¿',
            '{' => '°',
            '|' => 'ñ',
            '}' => 'ç',
            _ => return None,
        },
        Charset::Swedish => match c {
            '@' => 'É',
            '[' => 'Ä',
            '\\' => 'Ö',
            ']' => 'Å',
            '^' => 'Ü',
            '`' => 'é',
            '{' => 'ä',
            '|' => 'ö',
            '}' => 'å',
            '~' => 'ü',
            _ => return None,
        },
        Charset::Swiss => match c {
            '#' => 'ù',
            '@' => 'à',
            '[' => 'é',
            '\\' => 'ç',
            ']' => 'ê',
            '^' => 'î',
            '_' => 'è',
            '`' => 'ô',
            '{' => 'ä',
            '|' => 'ö',
            '}' => 'ü',
            '~' => 'û',
            _ => return None,
        },
    };
    Some(to as u32)
}
