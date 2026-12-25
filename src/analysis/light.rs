//! The light stemmers and letter normalizers of Apache Lucene, translated from its Java by a script and otherwise
//! unchanged. Copyright The Apache Software Foundation, Apache License 2.0: see NOTICE.
//!
//! Each works on the letters of a word in place and returns how many are left.
#![allow(unused, clippy::all)]
#![cfg_attr(rustfmt, rustfmt_skip)]

fn is_letter(c: char) -> bool { crate::analysis::is_letter(c) }
fn is_format(c: char) -> bool { unicode_general_category::get_general_category(c) == unicode_general_category::GeneralCategory::Format }
fn starts_with(s: &[char], len: i32, start: &str) -> bool { let mut n = 0; start.chars().all(|c| { n += 1; n <= len && s[n as usize - 1] == c }) }
fn ends_with(s: &[char], len: i32, end: &str) -> bool { let mut n = len; end.chars().rev().all(|c| { n -= 1; n >= 0 && s[n as usize] == c }) }
fn ends_with_chars(s: &[char], len: i32, end: &[char]) -> bool { s[..len as usize].ends_with(end) }
fn has(list: &[&str], s: &[char], len: i32) -> bool { list.iter().any(|w| w.chars().eq(s[..len as usize].iter().copied())) }
fn delete(s: &mut [char], pos: i32, len: i32) -> i32 { delete_n(s, pos, len, 1) }
fn delete_n(s: &mut [char], pos: i32, len: i32, n: i32) -> i32 { s.copy_within((pos + n) as usize..len as usize, pos as usize); len - n }

pub mod arabic_letters {
    use super::*;
    const ALEF: char = 'ا';
    const ALEF_MADDA: char = 'آ';
    const ALEF_HAMZA_ABOVE: char = 'أ';
    const ALEF_HAMZA_BELOW: char = 'إ';
    const YEH: char = 'ي';
    const DOTLESS_YEH: char = 'ى';
    const TEH_MARBUTA: char = 'ة';
    const HEH: char = 'ه';
    const TATWEEL: char = 'ـ';
    const FATHATAN: char = '\u{64B}';
    const DAMMATAN: char = '\u{64C}';
    const KASRATAN: char = '\u{64D}';
    const FATHA: char = '\u{64E}';
    const DAMMA: char = '\u{64F}';
    const KASRA: char = '\u{650}';
    const SHADDA: char = '\u{651}';
    const SUKUN: char = '\u{652}';
    pub fn normalize(s: &mut [char], mut len: i32) -> i32 {
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    ALEF_MADDA | ALEF_HAMZA_ABOVE | ALEF_HAMZA_BELOW => {
                        s[i as usize] = ALEF;
                    }
                    DOTLESS_YEH => {
                        s[i as usize] = YEH;
                    }
                    TEH_MARBUTA => {
                        s[i as usize] = HEH;
                    }
                    TATWEEL | KASRATAN | DAMMATAN | FATHATAN | FATHA | DAMMA | KASRA | SHADDA | SUKUN => {
                        len = delete(s, i, len);
                        i -= 1;
                    }
                    _ => {
                    }
                }
                i += 1;
            }
        }
        len
    }
}
pub mod arabic {
    use super::*;
    const ALEF: char = 'ا';
    const BEH: char = 'ب';
    const TEH_MARBUTA: char = 'ة';
    const TEH: char = 'ت';
    const FEH: char = 'ف';
    const KAF: char = 'ك';
    const LAM: char = 'ل';
    const NOON: char = 'ن';
    const HEH: char = 'ه';
    const WAW: char = 'و';
    const YEH: char = 'ي';
    const PREFIXES: &[&[char]] = &[&['ا', 'ل'], &['و', 'ا', 'ل'], &['ب', 'ا', 'ل'], &['ك', 'ا', 'ل'], &['ف', 'ا', 'ل'], &['ل', 'ل'], &['و']];
    const SUFFIXES: &[&[char]] = &[&['ه', 'ا'], &['ا', 'ن'], &['ا', 'ت'], &['و', 'ن'], &['ي', 'ن'], &['ي', 'ه'], &['ي', 'ة'], &['ه'], &['ة'], &['ي']];
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        len = stem_prefix(s, len);
        len = stem_suffix(s, len);
        len
    }
    fn stem_prefix(s: &mut [char], mut len: i32) -> i32 {
        {
            let mut i: i32 = 0;
            while i < PREFIXES.len() as i32 {
                if starts_with_check_length(s, len, PREFIXES[i as usize]) {
                    return delete_n(s, 0, len, PREFIXES[i as usize].len() as i32);
                }
                i += 1;
            }
        }
        len
    }
    fn stem_suffix(s: &mut [char], mut len: i32) -> i32 {
        {
            let mut i: i32 = 0;
            while i < SUFFIXES.len() as i32 {
                if ends_with_check_length(s, len, SUFFIXES[i as usize]) {
                    len = delete_n(s, len - SUFFIXES[i as usize].len() as i32, len, SUFFIXES[i as usize].len() as i32);
                }
                i += 1;
            }
        }
        len
    }
    fn starts_with_check_length(s: &mut [char], mut len: i32, prefix: &[char]) -> bool {
        if prefix.len() as i32 == 1 && len < 4 {
            return false;
        } else if len < prefix.len() as i32 + 2 {
            return false;
        } else {
            {
                let mut i: i32 = 0;
                while i < prefix.len() as i32 {
                    if s[i as usize] != prefix[i as usize] {
                        return false;
                    }
                    i += 1;
                }
            }
            return true;
        }
    }
    fn ends_with_check_length(s: &mut [char], mut len: i32, suffix: &[char]) -> bool {
        if len < suffix.len() as i32 + 2 {
            return false;
        } else {
            {
                let mut i: i32 = 0;
                while i < suffix.len() as i32 {
                    if s[(len - suffix.len() as i32 + i) as usize] != suffix[i as usize] {
                        return false;
                    }
                    i += 1;
                }
            }
            return true;
        }
    }
}
pub mod bulgarian {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len < 4 {
            return len;
        }
        if len > 5 && ends_with(s, len, "ища") {
            return len - 3;
        }
        len = remove_article(s, len);
        len = remove_plural(s, len);
        if len > 3 {
            if ends_with(s, len, "я") {
                len -= 1;
            }
            if ends_with(s, len, "а") || ends_with(s, len, "о") || ends_with(s, len, "е") {
                len -= 1;
            }
        }
        if len > 4 && ends_with(s, len, "ен") {
            s[(len - 2) as usize] = 'н';
            len -= 1;
        }
        if len > 5 && s[(len - 2) as usize] == 'ъ' {
            s[(len - 2) as usize] = s[(len - 1) as usize];
            len -= 1;
        }
        len
    }
    fn remove_article(s: &mut [char], mut len: i32) -> i32 {
        if len > 6 && ends_with(s, len, "ият") {
            return len - 3;
        }
        if len > 5 {
            if ends_with(s, len, "ът") || ends_with(s, len, "то") || ends_with(s, len, "те") || ends_with(s, len, "та") || ends_with(s, len, "ия") {
                return len - 2;
            }
        }
        if len > 4 && ends_with(s, len, "ят") {
            return len - 2;
        }
        len
    }
    fn remove_plural(s: &mut [char], mut len: i32) -> i32 {
        if len > 6 {
            if ends_with(s, len, "овци") {
                return len - 3;
            }
            if ends_with(s, len, "ове") {
                return len - 3;
            }
            if ends_with(s, len, "еве") {
                s[(len - 3) as usize] = 'й';
                return len - 2;
            }
        }
        if len > 5 {
            if ends_with(s, len, "ища") {
                return len - 3;
            }
            if ends_with(s, len, "та") {
                return len - 2;
            }
            if ends_with(s, len, "ци") {
                s[(len - 2) as usize] = 'к';
                return len - 1;
            }
            if ends_with(s, len, "зи") {
                s[(len - 2) as usize] = 'г';
                return len - 1;
            }
            if s[(len - 3) as usize] == 'е' && s[(len - 1) as usize] == 'и' {
                s[(len - 3) as usize] = 'я';
                return len - 1;
            }
        }
        if len > 4 {
            if ends_with(s, len, "си") {
                s[(len - 2) as usize] = 'х';
                return len - 1;
            }
            if ends_with(s, len, "и") {
                return len - 1;
            }
        }
        len
    }
}
pub mod bengali_letters {
    use super::*;
    pub fn normalize(s: &mut [char], mut len: i32) -> i32 {
        {
            let mut i: i32 = 0;
            while i < len {
                'done1: {
                    match s[i as usize] {
                        '\u{981}' => {
                            len = delete(s, i, len);
                            i -= 1;
                        }
                        '\u{9C0}' => {
                            s[i as usize] = '\u{9BF}';
                        }
                        '\u{9C2}' => {
                            s[i as usize] = '\u{9C1}';
                        }
                        'ক' => {
                            if i + 2 < len && s[(i + 1) as usize] == '\u{9CD}' && s[(i + 2) as usize] == '\u{9BF}' {
                                if i == 0 {
                                    s[i as usize] = 'খ';
                                    len = delete(s, i + 2, len);
                                    len = delete(s, i + 1, len);
                                } else {
                                    s[(i + 1) as usize] = 'খ';
                                    len = delete(s, i + 2, len);
                                }
                            }
                        }
                        'ঙ' => {
                            s[i as usize] = '\u{982}';
                        }
                        'য' => {
                            if i - 2 == 0 && s[(i - 1) as usize] == '\u{9CD}' {
                                s[(i - 1) as usize] = '\u{9C7}';
                                if i + 1 < len && s[(i + 1) as usize] == '\u{9BE}' {
                                    len = delete(s, i + 1, len);
                                }
                                len = delete(s, i, len);
                                i -= 1;
                            } else if i - 1 >= 0 && s[(i - 1) as usize] == '\u{9CD}' {
                                len = delete(s, i, len);
                                len = delete(s, i - 1, len);
                                i -= 2;
                            }
                        }
                        'ব' => {
                            if (i >= 1 && s[(i - 1) as usize] != '\u{9CD}') || i == 0 {
                                break 'done1;
                            }
                            if i - 2 == 0 {
                                len = delete(s, i, len);
                                len = delete(s, i - 1, len);
                                i -= 2;
                            } else if i - 5 >= 0 && s[(i - 3) as usize] == '\u{9CD}' {
                                len = delete(s, i, len);
                                len = delete(s, i - 1, len);
                                i -= 2;
                            } else if i - 2 >= 0 {
                                s[(i - 1) as usize] = s[(i - 2) as usize];
                                len = delete(s, i, len);
                                i -= 1;
                            }
                        }
                        '\u{983}' => {
                            if i == len - 1 {
                                if len <= 3 {
                                    s[i as usize] = 'হ';
                                } else {
                                    len = delete(s, i, len);
                                }
                            } else {
                                s[i as usize] = s[(i + 1) as usize];
                            }
                        }
                        'শ' | 'ষ' => {
                            s[i as usize] = 'স';
                        }
                        'ণ' => {
                            s[i as usize] = 'ন';
                        }
                        'ড়' | 'ঢ়' => {
                            s[i as usize] = 'র';
                        }
                        'ৎ' => {
                            s[i as usize] = 'ত';
                        }
                        _ => {
                        }
                    }
                }
                i += 1;
            }
        }
        len
    }
}
pub mod bengali {
    use super::*;
    pub fn stem(buffer: &[char], mut len: i32) -> i32 {
        if len > 9 && (ends_with(buffer, len, "িয়াছিলাম") || ends_with(buffer, len, "িতেছিলাম") || ends_with(buffer, len, "িতেছিলেন") || ends_with(buffer, len, "ইতেছিলেন") || ends_with(buffer, len, "িয়াছিলেন") || ends_with(buffer, len, "ইয়াছিলেন")) {
            return len - 8;
        }
        if (len > 8) && (ends_with(buffer, len, "িতেছিলি") || ends_with(buffer, len, "িতেছিলে") || ends_with(buffer, len, "িয়াছিলা") || ends_with(buffer, len, "িয়াছিলে") || ends_with(buffer, len, "িতেছিলা") || ends_with(buffer, len, "িয়াছিলি") || ends_with(buffer, len, "য়েদেরকে")) {
            return len - 7;
        }
        if (len > 7) && (ends_with(buffer, len, "িতেছিস") || ends_with(buffer, len, "িতেছেন") || ends_with(buffer, len, "িয়াছিস") || ends_with(buffer, len, "িয়াছেন") || ends_with(buffer, len, "েছিলাম") || ends_with(buffer, len, "েছিলেন") || ends_with(buffer, len, "েদেরকে")) {
            return len - 6;
        }
        if (len > 6) && (ends_with(buffer, len, "িতেছি") || ends_with(buffer, len, "িতেছা") || ends_with(buffer, len, "িতেছে") || ends_with(buffer, len, "ছিলাম") || ends_with(buffer, len, "ছিলেন") || ends_with(buffer, len, "িয়াছি") || ends_with(buffer, len, "িয়াছা") || ends_with(buffer, len, "িয়াছে") || ends_with(buffer, len, "েছিলে") || ends_with(buffer, len, "েছিলা") || ends_with(buffer, len, "য়েদের") || ends_with(buffer, len, "দেরকে")) {
            return len - 5;
        }
        if (len > 5) && (ends_with(buffer, len, "িলাম") || ends_with(buffer, len, "িলেন") || ends_with(buffer, len, "িতাম") || ends_with(buffer, len, "িতেন") || ends_with(buffer, len, "িবেন") || ends_with(buffer, len, "ছিলি") || ends_with(buffer, len, "ছিলে") || ends_with(buffer, len, "ছিলা") || ends_with(buffer, len, "তেছে") || ends_with(buffer, len, "িতেছ") || ends_with(buffer, len, "খানা") || ends_with(buffer, len, "খানি") || ends_with(buffer, len, "গুলো") || ends_with(buffer, len, "গুলি") || ends_with(buffer, len, "য়েরা") || ends_with(buffer, len, "েদের")) {
            return len - 4;
        }
        if (len > 4) && (ends_with(buffer, len, "লাম") || ends_with(buffer, len, "িলি") || ends_with(buffer, len, "ইলি") || ends_with(buffer, len, "িলে") || ends_with(buffer, len, "ইলে") || ends_with(buffer, len, "লেন") || ends_with(buffer, len, "িলা") || ends_with(buffer, len, "ইলা") || ends_with(buffer, len, "তাম") || ends_with(buffer, len, "িতি") || ends_with(buffer, len, "ইতি") || ends_with(buffer, len, "িতে") || ends_with(buffer, len, "ইতে") || ends_with(buffer, len, "তেন") || ends_with(buffer, len, "িতা") || ends_with(buffer, len, "িবা") || ends_with(buffer, len, "ইবা") || ends_with(buffer, len, "িবি") || ends_with(buffer, len, "ইবি") || ends_with(buffer, len, "বেন") || ends_with(buffer, len, "িবে") || ends_with(buffer, len, "ইবে") || ends_with(buffer, len, "ছেন") || ends_with(buffer, len, "য়োন") || ends_with(buffer, len, "য়ের") || ends_with(buffer, len, "েরা") || ends_with(buffer, len, "দের")) {
            return len - 3;
        }
        if (len > 3) && (ends_with(buffer, len, "িস") || ends_with(buffer, len, "েন") || ends_with(buffer, len, "লি") || ends_with(buffer, len, "লে") || ends_with(buffer, len, "লা") || ends_with(buffer, len, "তি") || ends_with(buffer, len, "তে") || ends_with(buffer, len, "তা") || ends_with(buffer, len, "বি") || ends_with(buffer, len, "বে") || ends_with(buffer, len, "বা") || ends_with(buffer, len, "ছি") || ends_with(buffer, len, "ছা") || ends_with(buffer, len, "ছে") || ends_with(buffer, len, "ুন") || ends_with(buffer, len, "ুক") || ends_with(buffer, len, "টা") || ends_with(buffer, len, "টি") || ends_with(buffer, len, "নি") || ends_with(buffer, len, "ের") || ends_with(buffer, len, "তে") || ends_with(buffer, len, "রা") || ends_with(buffer, len, "কে")) {
            return len - 2;
        }
        if (len > 2) && (ends_with(buffer, len, "ি") || ends_with(buffer, len, "ী") || ends_with(buffer, len, "া") || ends_with(buffer, len, "ো") || ends_with(buffer, len, "ে") || ends_with(buffer, len, "ব") || ends_with(buffer, len, "ত")) {
            return len - 1;
        }
        len
    }
}
pub mod sorani_letters {
    use super::*;
    const YEH: char = 'ي';
    const DOTLESS_YEH: char = 'ى';
    const FARSI_YEH: char = 'ی';
    const KAF: char = 'ك';
    const KEHEH: char = 'ک';
    const HEH: char = 'ه';
    const AE: char = 'ە';
    const ZWNJ: char = '\u{200C}';
    const HEH_DOACHASHMEE: char = 'ھ';
    const TEH_MARBUTA: char = 'ة';
    const REH: char = 'ر';
    const RREH: char = 'ڕ';
    const RREH_ABOVE: char = 'ڒ';
    const TATWEEL: char = 'ـ';
    const FATHATAN: char = '\u{64B}';
    const DAMMATAN: char = '\u{64C}';
    const KASRATAN: char = '\u{64D}';
    const FATHA: char = '\u{64E}';
    const DAMMA: char = '\u{64F}';
    const KASRA: char = '\u{650}';
    const SHADDA: char = '\u{651}';
    const SUKUN: char = '\u{652}';
    pub fn normalize(s: &mut [char], mut len: i32) -> i32 {
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    YEH | DOTLESS_YEH => {
                        s[i as usize] = FARSI_YEH;
                    }
                    KAF => {
                        s[i as usize] = KEHEH;
                    }
                    ZWNJ => {
                        if i > 0 && s[(i - 1) as usize] == HEH {
                            s[(i - 1) as usize] = AE;
                        }
                        len = delete(s, i, len);
                        i -= 1;
                    }
                    HEH => {
                        if i == len - 1 {
                            s[i as usize] = AE;
                        }
                    }
                    TEH_MARBUTA => {
                        s[i as usize] = AE;
                    }
                    HEH_DOACHASHMEE => {
                        s[i as usize] = HEH;
                    }
                    REH => {
                        if i == 0 {
                            s[i as usize] = RREH;
                        }
                    }
                    RREH_ABOVE => {
                        s[i as usize] = RREH;
                    }
                    TATWEEL | KASRATAN | DAMMATAN | FATHATAN | FATHA | DAMMA | KASRA | SHADDA | SUKUN => {
                        len = delete(s, i, len);
                        i -= 1;
                    }
                    _ => {
                        if is_format(s[i as usize]) {
                            len = delete(s, i, len);
                            i -= 1;
                        }
                    }
                }
                i += 1;
            }
        }
        len
    }
}
pub mod sorani {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && ends_with(s, len, "دا") {
            len -= 2;
        } else if len > 4 && ends_with(s, len, "نا") {
            len -= 1;
        } else if len > 6 && ends_with(s, len, "ەوە") {
            len -= 3;
        }
        if len > 6 && (ends_with(s, len, "مان") || ends_with(s, len, "یان") || ends_with(s, len, "تان")) {
            len -= 3;
        }
        if len > 6 && ends_with(s, len, "ێکی") {
            return len - 3;
        } else if len > 7 && ends_with(s, len, "یەکی") {
            return len - 4;
        }
        if len > 5 && ends_with(s, len, "ێک") {
            return len - 2;
        } else if len > 6 && ends_with(s, len, "یەک") {
            return len - 3;
        } else if len > 6 && ends_with(s, len, "ەکە") {
            return len - 3;
        } else if len > 5 && ends_with(s, len, "کە") {
            return len - 2;
        } else if len > 7 && ends_with(s, len, "ەکان") {
            return len - 4;
        } else if len > 6 && ends_with(s, len, "کان") {
            return len - 3;
        } else if len > 7 && ends_with(s, len, "یانی") {
            return len - 4;
        } else if len > 6 && ends_with(s, len, "انی") {
            return len - 3;
        } else if len > 6 && ends_with(s, len, "یان") {
            return len - 3;
        } else if len > 5 && ends_with(s, len, "ان") {
            return len - 2;
        } else if len > 7 && ends_with(s, len, "یانە") {
            return len - 4;
        } else if len > 6 && ends_with(s, len, "انە") {
            return len - 3;
        } else if len > 5 && (ends_with(s, len, "ایە") || ends_with(s, len, "ەیە")) {
            return len - 2;
        } else if len > 4 && ends_with(s, len, "ە") {
            return len - 1;
        } else if len > 4 && ends_with(s, len, "ی") {
            return len - 1;
        }
        len
    }
}
pub mod czech {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        len = remove_case(s, len);
        len = remove_possessives(s, len);
        if len > 0 {
            len = normalize(s, len);
        }
        len
    }
    fn remove_case(s: &mut [char], mut len: i32) -> i32 {
        if len > 7 && ends_with(s, len, "atech") {
            return len - 5;
        }
        if len > 6 && (ends_with(s, len, "ětem") || ends_with(s, len, "etem") || ends_with(s, len, "atům")) {
            return len - 4;
        }
        if len > 5 && (ends_with(s, len, "ech") || ends_with(s, len, "ich") || ends_with(s, len, "ích") || ends_with(s, len, "ého") || ends_with(s, len, "ěmi") || ends_with(s, len, "emi") || ends_with(s, len, "ému") || ends_with(s, len, "ěte") || ends_with(s, len, "ete") || ends_with(s, len, "ěti") || ends_with(s, len, "eti") || ends_with(s, len, "ího") || ends_with(s, len, "iho") || ends_with(s, len, "ími") || ends_with(s, len, "ímu") || ends_with(s, len, "imu") || ends_with(s, len, "ách") || ends_with(s, len, "ata") || ends_with(s, len, "aty") || ends_with(s, len, "ých") || ends_with(s, len, "ama") || ends_with(s, len, "ami") || ends_with(s, len, "ové") || ends_with(s, len, "ovi") || ends_with(s, len, "ými")) {
            return len - 3;
        }
        if len > 4 && (ends_with(s, len, "em") || ends_with(s, len, "es") || ends_with(s, len, "ém") || ends_with(s, len, "ím") || ends_with(s, len, "ům") || ends_with(s, len, "at") || ends_with(s, len, "ám") || ends_with(s, len, "os") || ends_with(s, len, "us") || ends_with(s, len, "ým") || ends_with(s, len, "mi") || ends_with(s, len, "ou")) {
            return len - 2;
        }
        if len > 3 {
            match s[(len - 1) as usize] {
                'a' | 'e' | 'i' | 'o' | 'u' | 'ů' | 'y' | 'á' | 'é' | 'í' | 'ý' | 'ě' => {
                    return len - 1;
                }
                _ => {}
            }
        }
        len
    }
    fn remove_possessives(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && (ends_with(s, len, "ov") || ends_with(s, len, "in") || ends_with(s, len, "ův")) {
            return len - 2;
        }
        len
    }
    pub fn normalize(s: &mut [char], mut len: i32) -> i32 {
        if ends_with(s, len, "čt") {
            s[(len - 2) as usize] = 'c';
            s[(len - 1) as usize] = 'k';
            return len;
        }
        if ends_with(s, len, "št") {
            s[(len - 2) as usize] = 's';
            s[(len - 1) as usize] = 'k';
            return len;
        }
        match s[(len - 1) as usize] {
            'c' | 'č' => {
                s[(len - 1) as usize] = 'k';
                return len;
            }
            'z' | 'ž' => {
                s[(len - 1) as usize] = 'h';
                return len;
            }
            _ => {}
        }
        if len > 1 && s[(len - 2) as usize] == 'e' {
            s[(len - 2) as usize] = s[(len - 1) as usize];
            return len - 1;
        }
        if len > 2 && s[(len - 2) as usize] == 'ů' {
            s[(len - 2) as usize] = 'o';
            return len;
        }
        len
    }
}
pub mod german_light {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    'ä' | 'à' | 'á' | 'â' => {
                        s[i as usize] = 'a';
                    }
                    'ö' | 'ò' | 'ó' | 'ô' => {
                        s[i as usize] = 'o';
                    }
                    'ï' | 'ì' | 'í' | 'î' => {
                        s[i as usize] = 'i';
                    }
                    'ü' | 'ù' | 'ú' | 'û' => {
                        s[i as usize] = 'u';
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        len = step1(s, len);
        step2(s, len)
    }
    fn st_ending(mut ch: char) -> bool {
        match ch {
            'b' | 'd' | 'f' | 'g' | 'h' | 'k' | 'l' | 'm' | 'n' | 't' => {
                return true;
            }
            _ => {
                return false;
            }
        }
    }
    fn step1(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && s[(len - 3) as usize] == 'e' && s[(len - 2) as usize] == 'r' && s[(len - 1) as usize] == 'n' {
            return len - 3;
        }
        if len > 4 && s[(len - 2) as usize] == 'e' {
            match s[(len - 1) as usize] {
                'm' | 'n' | 'r' | 's' => {
                    return len - 2;
                }
                _ => {}
            }
        }
        if len > 3 && s[(len - 1) as usize] == 'e' {
            return len - 1;
        }
        if len > 3 && s[(len - 1) as usize] == 's' && st_ending(s[(len - 2) as usize]) {
            return len - 1;
        }
        len
    }
    fn step2(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && s[(len - 3) as usize] == 'e' && s[(len - 2) as usize] == 's' && s[(len - 1) as usize] == 't' {
            return len - 3;
        }
        if len > 4 && s[(len - 2) as usize] == 'e' && (s[(len - 1) as usize] == 'r' || s[(len - 1) as usize] == 'n') {
            return len - 2;
        }
        if len > 4 && s[(len - 2) as usize] == 's' && s[(len - 1) as usize] == 't' && st_ending(s[(len - 3) as usize]) {
            return len - 2;
        }
        len
    }
}
pub mod german_minimal {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len < 5 {
            return len;
        }
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    'ä' => {
                        s[i as usize] = 'a';
                    }
                    'ö' => {
                        s[i as usize] = 'o';
                    }
                    'ü' => {
                        s[i as usize] = 'u';
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        if len > 6 && s[(len - 3) as usize] == 'n' && s[(len - 2) as usize] == 'e' && s[(len - 1) as usize] == 'n' {
            return len - 3;
        }
        if len > 5 {
            'done1: {
                match s[(len - 1) as usize] {
                    'n' => {
                        if s[(len - 2) as usize] == 'e' {
                            return len - 2;
                        } else {
                            break 'done1;
                        }
                        if s[(len - 2) as usize] == 's' {
                            return len - 2;
                        } else {
                            break 'done1;
                        }
                        if s[(len - 2) as usize] == 'e' {
                            return len - 2;
                        } else {
                            break 'done1;
                        }
                        if s[(len - 2) as usize] == 'e' {
                            return len - 2;
                        } else {
                            break 'done1;
                        }
                    }
                    'e' => {
                        if s[(len - 2) as usize] == 's' {
                            return len - 2;
                        } else {
                            break 'done1;
                        }
                        if s[(len - 2) as usize] == 'e' {
                            return len - 2;
                        } else {
                            break 'done1;
                        }
                        if s[(len - 2) as usize] == 'e' {
                            return len - 2;
                        } else {
                            break 'done1;
                        }
                    }
                    's' => {
                        if s[(len - 2) as usize] == 'e' {
                            return len - 2;
                        } else {
                            break 'done1;
                        }
                        if s[(len - 2) as usize] == 'e' {
                            return len - 2;
                        } else {
                            break 'done1;
                        }
                    }
                    'r' => {
                        if s[(len - 2) as usize] == 'e' {
                            return len - 2;
                        } else {
                            break 'done1;
                        }
                    }
                    _ => {}
                }
            }
        }
        match s[(len - 1) as usize] {
            'n' | 'e' | 's' | 'r' => {
                return len - 1;
            }
            _ => {}
        }
        len
    }
}
pub mod greek {
    use super::*;
    const EXC4: &[&str] = &["θ", "δ", "ελ", "γαλ", "ν", "π", "ιδ", "παρ"];
    const EXC6: &[&str] = &["αλ", "αδ", "ενδ", "αμαν", "αμμοχαλ", "ηθ", "ανηθ", "αντιδ", "φυσ", "βρωμ", "γερ", "εξωδ", "καλπ", "καλλιν", "καταδ", "μουλ", "μπαν", "μπαγιατ", "μπολ", "μποσ", "νιτ", "ξικ", "συνομηλ", "πετσ", "πιτσ", "πικαντ", "πλιατσ", "ποστελν", "πρωτοδ", "σερτ", "συναδ", "τσαμ", "υποδ", "φιλον", "φυλοδ", "χασ"];
    const EXC7: &[&str] = &["αναπ", "αποθ", "αποκ", "αποστ", "βουβ", "ξεθ", "ουλ", "πεθ", "πικρ", "ποτ", "σιχ", "χ"];
    const EXC8A: &[&str] = &["τρ", "τσ"];
    const EXC8B: &[&str] = &["βετερ", "βουλκ", "βραχμ", "γ", "δραδουμ", "θ", "καλπουζ", "καστελ", "κορμορ", "λαοπλ", "μωαμεθ", "μ", "μουσουλμ", "ν", "ουλ", "π", "πελεκ", "πλ", "πολισ", "πορτολ", "σαρακατσ", "σουλτ", "τσαρλατ", "ορφ", "τσιγγ", "τσοπ", "φωτοστεφ", "χ", "ψυχοπλ", "αγ", "ορφ", "γαλ", "γερ", "δεκ", "διπλ", "αμερικαν", "ουρ", "πιθ", "πουριτ", "σ", "ζωντ", "ικ", "καστ", "κοπ", "λιχ", "λουθηρ", "μαιντ", "μελ", "σιγ", "σπ", "στεγ", "τραγ", "τσαγ", "φ", "ερ", "αδαπ", "αθιγγ", "αμηχ", "ανικ", "ανοργ", "απηγ", "απιθ", "ατσιγγ", "βασ", "βασκ", "βαθυγαλ", "βιομηχ", "βραχυκ", "διατ", "διαφ", "ενοργ", "θυσ", "καπνοβιομηχ", "καταγαλ", "κλιβ", "κοιλαρφ", "λιβ", "μεγλοβιομηχ", "μικροβιομηχ", "νταβ", "ξηροκλιβ", "ολιγοδαμ", "ολογαλ", "πενταρφ", "περηφ", "περιτρ", "πλατ", "πολυδαπ", "πολυμηχ", "στεφ", "ταβ", "τετ", "υπερηφ", "υποκοπ", "χαμηλοδαπ", "ψηλοταβ"];
    const EXC9: &[&str] = &["αβαρ", "βεν", "εναρ", "αβρ", "αδ", "αθ", "αν", "απλ", "βαρον", "ντρ", "σκ", "κοπ", "μπορ", "νιφ", "παγ", "παρακαλ", "σερπ", "σκελ", "συρφ", "τοκ", "υ", "δ", "εμ", "θαρρ", "θ"];
    const EXC12A: &[&str] = &["π", "απ", "συμπ", "ασυμπ", "ακαταπ", "αμεταμφ"];
    const EXC12B: &[&str] = &["αλ", "αρ", "εκτελ", "ζ", "μ", "ξ", "παρακαλ", "αρ", "προ", "νισ"];
    const EXC13: &[&str] = &["διαθ", "θ", "παρακαταθ", "προσθ", "συνθ"];
    const EXC14: &[&str] = &["φαρμακ", "χαδ", "αγκ", "αναρρ", "βρομ", "εκλιπ", "λαμπιδ", "λεχ", "μ", "πατ", "ρ", "λ", "μεδ", "μεσαζ", "υποτειν", "αμ", "αιθ", "ανηκ", "δεσποζ", "ενδιαφερ", "δε", "δευτερευ", "καθαρευ", "πλε", "τσα"];
    const EXC15A: &[&str] = &["αβαστ", "πολυφ", "αδηφ", "παμφ", "ρ", "ασπ", "αφ", "αμαλ", "αμαλλι", "ανυστ", "απερ", "ασπαρ", "αχαρ", "δερβεν", "δροσοπ", "ξεφ", "νεοπ", "νομοτ", "ολοπ", "ομοτ", "προστ", "προσωποπ", "συμπ", "συντ", "τ", "υποτ", "χαρ", "αειπ", "αιμοστ", "ανυπ", "αποτ", "αρτιπ", "διατ", "εν", "επιτ", "κροκαλοπ", "σιδηροπ", "λ", "ναυ", "ουλαμ", "ουρ", "π", "τρ", "μ"];
    const EXC15B: &[&str] = &["ψοφ", "ναυλοχ"];
    const EXC16: &[&str] = &["ν", "χερσον", "δωδεκαν", "ερημον", "μεγαλον", "επταν"];
    const EXC17: &[&str] = &["ασβ", "σβ", "αχρ", "χρ", "απλ", "αειμν", "δυσχρ", "ευχρ", "κοινοχρ", "παλιμψ"];
    const EXC18: &[&str] = &["ν", "ρ", "σπι", "στραβομουτσ", "κακομουτσ", "εξων"];
    const EXC19: &[&str] = &["παρασουσ", "φ", "χ", "ωριοπλ", "αζ", "αλλοσουσ", "ασουσ"];
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len < 4 {
            return len;
        }
        let mut orig_len: i32 = len;
        len = rule0(s, len);
        len = rule1(s, len);
        len = rule2(s, len);
        len = rule3(s, len);
        len = rule4(s, len);
        len = rule5(s, len);
        len = rule6(s, len);
        len = rule7(s, len);
        len = rule8(s, len);
        len = rule9(s, len);
        len = rule10(s, len);
        len = rule11(s, len);
        len = rule12(s, len);
        len = rule13(s, len);
        len = rule14(s, len);
        len = rule15(s, len);
        len = rule16(s, len);
        len = rule17(s, len);
        len = rule18(s, len);
        len = rule19(s, len);
        len = rule20(s, len);
        if len == orig_len {
            len = rule21(s, len);
        }
        rule22(s, len)
    }
    fn rule0(s: &mut [char], mut len: i32) -> i32 {
        if len > 9 && (ends_with(s, len, "καθεστωτοσ") || ends_with(s, len, "καθεστωτων")) {
            return len - 4;
        }
        if len > 8 && (ends_with(s, len, "γεγονοτοσ") || ends_with(s, len, "γεγονοτων")) {
            return len - 4;
        }
        if len > 8 && ends_with(s, len, "καθεστωτα") {
            return len - 3;
        }
        if len > 7 && (ends_with(s, len, "τατογιου") || ends_with(s, len, "τατογιων")) {
            return len - 4;
        }
        if len > 7 && ends_with(s, len, "γεγονοτα") {
            return len - 3;
        }
        if len > 7 && ends_with(s, len, "καθεστωσ") {
            return len - 2;
        }
        if len > 6 && (ends_with(s, len, "σκαγιου")) || ends_with(s, len, "σκαγιων") || ends_with(s, len, "ολογιου") || ends_with(s, len, "ολογιων") || ends_with(s, len, "κρεατοσ") || ends_with(s, len, "κρεατων") || ends_with(s, len, "περατοσ") || ends_with(s, len, "περατων") || ends_with(s, len, "τερατοσ") || ends_with(s, len, "τερατων") {
            return len - 4;
        }
        if len > 6 && ends_with(s, len, "τατογια") {
            return len - 3;
        }
        if len > 6 && ends_with(s, len, "γεγονοσ") {
            return len - 2;
        }
        if len > 5 && (ends_with(s, len, "φαγιου") || ends_with(s, len, "φαγιων") || ends_with(s, len, "σογιου") || ends_with(s, len, "σογιων")) {
            return len - 4;
        }
        if len > 5 && (ends_with(s, len, "σκαγια") || ends_with(s, len, "ολογια") || ends_with(s, len, "κρεατα") || ends_with(s, len, "περατα") || ends_with(s, len, "τερατα")) {
            return len - 3;
        }
        if len > 4 && (ends_with(s, len, "φαγια") || ends_with(s, len, "σογια") || ends_with(s, len, "φωτοσ") || ends_with(s, len, "φωτων")) {
            return len - 3;
        }
        if len > 4 && (ends_with(s, len, "κρεασ") || ends_with(s, len, "περασ") || ends_with(s, len, "τερασ")) {
            return len - 2;
        }
        if len > 3 && ends_with(s, len, "φωτα") {
            return len - 2;
        }
        if len > 2 && ends_with(s, len, "φωσ") {
            return len - 1;
        }
        len
    }
    fn rule1(s: &mut [char], mut len: i32) -> i32 {
        if len > 4 && (ends_with(s, len, "αδεσ") || ends_with(s, len, "αδων")) {
            len -= 4;
            if !(ends_with(s, len, "οκ") || ends_with(s, len, "μαμ") || ends_with(s, len, "μαν") || ends_with(s, len, "μπαμπ") || ends_with(s, len, "πατερ") || ends_with(s, len, "γιαγι") || ends_with(s, len, "νταντ") || ends_with(s, len, "κυρ") || ends_with(s, len, "θει") || ends_with(s, len, "πεθερ")) {
                len += 2;
            }
        }
        len
    }
    fn rule2(s: &mut [char], mut len: i32) -> i32 {
        if len > 4 && (ends_with(s, len, "εδεσ") || ends_with(s, len, "εδων")) {
            len -= 4;
            if ends_with(s, len, "οπ") || ends_with(s, len, "ιπ") || ends_with(s, len, "εμπ") || ends_with(s, len, "υπ") || ends_with(s, len, "γηπ") || ends_with(s, len, "δαπ") || ends_with(s, len, "κρασπ") || ends_with(s, len, "μιλ") {
                len += 2;
            }
        }
        len
    }
    fn rule3(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && (ends_with(s, len, "ουδεσ") || ends_with(s, len, "ουδων")) {
            len -= 5;
            if ends_with(s, len, "αρκ") || ends_with(s, len, "καλιακ") || ends_with(s, len, "πεταλ") || ends_with(s, len, "λιχ") || ends_with(s, len, "πλεξ") || ends_with(s, len, "σκ") || ends_with(s, len, "σ") || ends_with(s, len, "φλ") || ends_with(s, len, "φρ") || ends_with(s, len, "βελ") || ends_with(s, len, "λουλ") || ends_with(s, len, "χν") || ends_with(s, len, "σπ") || ends_with(s, len, "τραγ") || ends_with(s, len, "φε") {
                len += 3;
            }
        }
        len
    }
    fn rule4(s: &mut [char], mut len: i32) -> i32 {
        if len > 3 && (ends_with(s, len, "εωσ") || ends_with(s, len, "εων")) {
            len -= 3;
            if has(EXC4, s, len) {
                len += 1;
            }
        }
        len
    }
    fn rule5(s: &mut [char], mut len: i32) -> i32 {
        if len > 2 && ends_with(s, len, "ια") {
            len -= 2;
            if ends_with_vowel(s, len) {
                len += 1;
            }
        } else if len > 3 && (ends_with(s, len, "ιου") || ends_with(s, len, "ιων")) {
            len -= 3;
            if ends_with_vowel(s, len) {
                len += 1;
            }
        }
        len
    }
    fn rule6(s: &mut [char], mut len: i32) -> i32 {
        let mut removed: bool = false;
        if len > 3 && (ends_with(s, len, "ικα") || ends_with(s, len, "ικο")) {
            len -= 3;
            removed = true;
        } else if len > 4 && (ends_with(s, len, "ικου") || ends_with(s, len, "ικων")) {
            len -= 4;
            removed = true;
        }
        if removed {
            if ends_with_vowel(s, len) || has(EXC6, s, len) {
                len += 2;
            }
        }
        len
    }
    fn rule7(s: &mut [char], mut len: i32) -> i32 {
        if len == 5 && ends_with(s, len, "αγαμε") {
            return len - 1;
        }
        if len > 7 && ends_with(s, len, "ηθηκαμε") {
            len -= 7;
        } else if len > 6 && ends_with(s, len, "ουσαμε") {
            len -= 6;
        } else if len > 5 && (ends_with(s, len, "αγαμε") || ends_with(s, len, "ησαμε") || ends_with(s, len, "ηκαμε")) {
            len -= 5;
        }
        if len > 3 && ends_with(s, len, "αμε") {
            len -= 3;
            if has(EXC7, s, len) {
                len += 2;
            }
        }
        len
    }
    fn rule8(s: &mut [char], mut len: i32) -> i32 {
        let mut removed: bool = false;
        if len > 8 && ends_with(s, len, "ιουντανε") {
            len -= 8;
            removed = true;
        } else if len > 7 && ends_with(s, len, "ιοντανε") || ends_with(s, len, "ουντανε") || ends_with(s, len, "ηθηκανε") {
            len -= 7;
            removed = true;
        } else if len > 6 && ends_with(s, len, "ιοτανε") || ends_with(s, len, "οντανε") || ends_with(s, len, "ουσανε") {
            len -= 6;
            removed = true;
        } else if len > 5 && ends_with(s, len, "αγανε") || ends_with(s, len, "ησανε") || ends_with(s, len, "οτανε") || ends_with(s, len, "ηκανε") {
            len -= 5;
            removed = true;
        }
        if removed && has(EXC8A, s, len) {
            len += 4;
            s[(len - 4) as usize] = 'α';
            s[(len - 3) as usize] = 'γ';
            s[(len - 2) as usize] = 'α';
            s[(len - 1) as usize] = 'ν';
        }
        if len > 3 && ends_with(s, len, "ανε") {
            len -= 3;
            if ends_with_vowel_no_y(s, len) || has(EXC8B, s, len) {
                len += 2;
            }
        }
        len
    }
    fn rule9(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && ends_with(s, len, "ησετε") {
            len -= 5;
        }
        if len > 3 && ends_with(s, len, "ετε") {
            len -= 3;
            if has(EXC9, s, len) || ends_with_vowel_no_y(s, len) || ends_with(s, len, "οδ") || ends_with(s, len, "αιρ") || ends_with(s, len, "φορ") || ends_with(s, len, "ταθ") || ends_with(s, len, "διαθ") || ends_with(s, len, "σχ") || ends_with(s, len, "ενδ") || ends_with(s, len, "ευρ") || ends_with(s, len, "τιθ") || ends_with(s, len, "υπερθ") || ends_with(s, len, "ραθ") || ends_with(s, len, "ενθ") || ends_with(s, len, "ροθ") || ends_with(s, len, "σθ") || ends_with(s, len, "πυρ") || ends_with(s, len, "αιν") || ends_with(s, len, "συνδ") || ends_with(s, len, "συν") || ends_with(s, len, "συνθ") || ends_with(s, len, "χωρ") || ends_with(s, len, "πον") || ends_with(s, len, "βρ") || ends_with(s, len, "καθ") || ends_with(s, len, "ευθ") || ends_with(s, len, "εκθ") || ends_with(s, len, "νετ") || ends_with(s, len, "ρον") || ends_with(s, len, "αρκ") || ends_with(s, len, "βαρ") || ends_with(s, len, "βολ") || ends_with(s, len, "ωφελ") {
                len += 2;
            }
        }
        len
    }
    fn rule10(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && (ends_with(s, len, "οντασ") || ends_with(s, len, "ωντασ")) {
            len -= 5;
            if len == 3 && ends_with(s, len, "αρχ") {
                len += 3;
                s[(len - 3) as usize] = 'ο';
            }
            if ends_with(s, len, "κρε") {
                len += 3;
                s[(len - 3) as usize] = 'ω';
            }
        }
        len
    }
    fn rule11(s: &mut [char], mut len: i32) -> i32 {
        if len > 6 && ends_with(s, len, "ομαστε") {
            len -= 6;
            if len == 2 && ends_with(s, len, "ον") {
                len += 5;
            }
        } else if len > 7 && ends_with(s, len, "ιομαστε") {
            len -= 7;
            if len == 2 && ends_with(s, len, "ον") {
                len += 5;
                s[(len - 5) as usize] = 'ο';
                s[(len - 4) as usize] = 'μ';
                s[(len - 3) as usize] = 'α';
                s[(len - 2) as usize] = 'σ';
                s[(len - 1) as usize] = 'τ';
            }
        }
        len
    }
    fn rule12(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && ends_with(s, len, "ιεστε") {
            len -= 5;
            if has(EXC12A, s, len) {
                len += 4;
            }
        }
        if len > 4 && ends_with(s, len, "εστε") {
            len -= 4;
            if has(EXC12B, s, len) {
                len += 3;
            }
        }
        len
    }
    fn rule13(s: &mut [char], mut len: i32) -> i32 {
        if len > 6 && ends_with(s, len, "ηθηκεσ") {
            len -= 6;
        } else if len > 5 && (ends_with(s, len, "ηθηκα") || ends_with(s, len, "ηθηκε")) {
            len -= 5;
        }
        let mut removed: bool = false;
        if len > 4 && ends_with(s, len, "ηκεσ") {
            len -= 4;
            removed = true;
        } else if len > 3 && (ends_with(s, len, "ηκα") || ends_with(s, len, "ηκε")) {
            len -= 3;
            removed = true;
        }
        if removed && (has(EXC13, s, len) || ends_with(s, len, "σκωλ") || ends_with(s, len, "σκουλ") || ends_with(s, len, "ναρθ") || ends_with(s, len, "σφ") || ends_with(s, len, "οθ") || ends_with(s, len, "πιθ")) {
            len += 2;
        }
        len
    }
    fn rule14(s: &mut [char], mut len: i32) -> i32 {
        let mut removed: bool = false;
        if len > 5 && ends_with(s, len, "ουσεσ") {
            len -= 5;
            removed = true;
        } else if len > 4 && (ends_with(s, len, "ουσα") || ends_with(s, len, "ουσε")) {
            len -= 4;
            removed = true;
        }
        if removed && (has(EXC14, s, len) || ends_with_vowel(s, len) || ends_with(s, len, "ποδαρ") || ends_with(s, len, "βλεπ") || ends_with(s, len, "πανταχ") || ends_with(s, len, "φρυδ") || ends_with(s, len, "μαντιλ") || ends_with(s, len, "μαλλ") || ends_with(s, len, "κυματ") || ends_with(s, len, "λαχ") || ends_with(s, len, "ληγ") || ends_with(s, len, "φαγ") || ends_with(s, len, "ομ") || ends_with(s, len, "πρωτ")) {
            len += 3;
        }
        len
    }
    fn rule15(s: &mut [char], mut len: i32) -> i32 {
        let mut removed: bool = false;
        if len > 4 && ends_with(s, len, "αγεσ") {
            len -= 4;
            removed = true;
        } else if len > 3 && (ends_with(s, len, "αγα") || ends_with(s, len, "αγε")) {
            len -= 3;
            removed = true;
        }
        if removed {
            let mut cond1: bool = has(EXC15A, s, len) || ends_with(s, len, "οφ") || ends_with(s, len, "πελ") || ends_with(s, len, "χορτ") || ends_with(s, len, "λλ") || ends_with(s, len, "σφ") || ends_with(s, len, "ρπ") || ends_with(s, len, "φρ") || ends_with(s, len, "πρ") || ends_with(s, len, "λοχ") || ends_with(s, len, "σμην");
            let mut cond2: bool = has(EXC15B, s, len) || ends_with(s, len, "κολλ");
            if cond1 && !cond2 {
                len += 2;
            }
        }
        len
    }
    fn rule16(s: &mut [char], mut len: i32) -> i32 {
        let mut removed: bool = false;
        if len > 4 && ends_with(s, len, "ησου") {
            len -= 4;
            removed = true;
        } else if len > 3 && (ends_with(s, len, "ησε") || ends_with(s, len, "ησα")) {
            len -= 3;
            removed = true;
        }
        if removed && has(EXC16, s, len) {
            len += 2;
        }
        len
    }
    fn rule17(s: &mut [char], mut len: i32) -> i32 {
        if len > 4 && ends_with(s, len, "ηστε") {
            len -= 4;
            if has(EXC17, s, len) {
                len += 3;
            }
        }
        len
    }
    fn rule18(s: &mut [char], mut len: i32) -> i32 {
        let mut removed: bool = false;
        if len > 6 && (ends_with(s, len, "ησουνε") || ends_with(s, len, "ηθουνε")) {
            len -= 6;
            removed = true;
        } else if len > 4 && ends_with(s, len, "ουνε") {
            len -= 4;
            removed = true;
        }
        if removed && has(EXC18, s, len) {
            len += 3;
            s[(len - 3) as usize] = 'ο';
            s[(len - 2) as usize] = 'υ';
            s[(len - 1) as usize] = 'ν';
        }
        len
    }
    fn rule19(s: &mut [char], mut len: i32) -> i32 {
        let mut removed: bool = false;
        if len > 6 && (ends_with(s, len, "ησουμε") || ends_with(s, len, "ηθουμε")) {
            len -= 6;
            removed = true;
        } else if len > 4 && ends_with(s, len, "ουμε") {
            len -= 4;
            removed = true;
        }
        if removed && has(EXC19, s, len) {
            len += 3;
            s[(len - 3) as usize] = 'ο';
            s[(len - 2) as usize] = 'υ';
            s[(len - 1) as usize] = 'μ';
        }
        len
    }
    fn rule20(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && (ends_with(s, len, "ματων") || ends_with(s, len, "ματοσ")) {
            len -= 3;
        } else if len > 4 && ends_with(s, len, "ματα") {
            len -= 2;
        }
        len
    }
    fn rule21(s: &mut [char], mut len: i32) -> i32 {
        if len > 9 && ends_with(s, len, "ιοντουσαν") {
            return len - 9;
        }
        if len > 8 && (ends_with(s, len, "ιομασταν") || ends_with(s, len, "ιοσασταν") || ends_with(s, len, "ιουμαστε") || ends_with(s, len, "οντουσαν")) {
            return len - 8;
        }
        if len > 7 && (ends_with(s, len, "ιεμαστε") || ends_with(s, len, "ιεσαστε") || ends_with(s, len, "ιομουνα") || ends_with(s, len, "ιοσαστε") || ends_with(s, len, "ιοσουνα") || ends_with(s, len, "ιουνται") || ends_with(s, len, "ιουνταν") || ends_with(s, len, "ηθηκατε") || ends_with(s, len, "ομασταν") || ends_with(s, len, "οσασταν") || ends_with(s, len, "ουμαστε")) {
            return len - 7;
        }
        if len > 6 && (ends_with(s, len, "ιομουν") || ends_with(s, len, "ιονταν") || ends_with(s, len, "ιοσουν") || ends_with(s, len, "ηθειτε") || ends_with(s, len, "ηθηκαν") || ends_with(s, len, "ομουνα") || ends_with(s, len, "οσαστε") || ends_with(s, len, "οσουνα") || ends_with(s, len, "ουνται") || ends_with(s, len, "ουνταν") || ends_with(s, len, "ουσατε")) {
            return len - 6;
        }
        if len > 5 && (ends_with(s, len, "αγατε") || ends_with(s, len, "ιεμαι") || ends_with(s, len, "ιεται") || ends_with(s, len, "ιεσαι") || ends_with(s, len, "ιοταν") || ends_with(s, len, "ιουμα") || ends_with(s, len, "ηθεισ") || ends_with(s, len, "ηθουν") || ends_with(s, len, "ηκατε") || ends_with(s, len, "ησατε") || ends_with(s, len, "ησουν") || ends_with(s, len, "ομουν") || ends_with(s, len, "ονται") || ends_with(s, len, "ονταν") || ends_with(s, len, "οσουν") || ends_with(s, len, "ουμαι") || ends_with(s, len, "ουσαν")) {
            return len - 5;
        }
        if len > 4 && (ends_with(s, len, "αγαν") || ends_with(s, len, "αμαι") || ends_with(s, len, "ασαι") || ends_with(s, len, "αται") || ends_with(s, len, "ειτε") || ends_with(s, len, "εσαι") || ends_with(s, len, "εται") || ends_with(s, len, "ηδεσ") || ends_with(s, len, "ηδων") || ends_with(s, len, "ηθει") || ends_with(s, len, "ηκαν") || ends_with(s, len, "ησαν") || ends_with(s, len, "ησει") || ends_with(s, len, "ησεσ") || ends_with(s, len, "ομαι") || ends_with(s, len, "οταν")) {
            return len - 4;
        }
        if len > 3 && (ends_with(s, len, "αει") || ends_with(s, len, "εισ") || ends_with(s, len, "ηθω") || ends_with(s, len, "ησω") || ends_with(s, len, "ουν") || ends_with(s, len, "ουσ")) {
            return len - 3;
        }
        if len > 2 && (ends_with(s, len, "αν") || ends_with(s, len, "ασ") || ends_with(s, len, "αω") || ends_with(s, len, "ει") || ends_with(s, len, "εσ") || ends_with(s, len, "ησ") || ends_with(s, len, "οι") || ends_with(s, len, "οσ") || ends_with(s, len, "ου") || ends_with(s, len, "υσ") || ends_with(s, len, "ων")) {
            return len - 2;
        }
        if len > 1 && ends_with_vowel(s, len) {
            return len - 1;
        }
        len
    }
    fn rule22(s: &mut [char], mut len: i32) -> i32 {
        if ends_with(s, len, "εστερ") || ends_with(s, len, "εστατ") {
            return len - 5;
        }
        if ends_with(s, len, "οτερ") || ends_with(s, len, "οτατ") || ends_with(s, len, "υτερ") || ends_with(s, len, "υτατ") || ends_with(s, len, "ωτερ") || ends_with(s, len, "ωτατ") {
            return len - 4;
        }
        len
    }
    fn ends_with_vowel(s: &mut [char], mut len: i32) -> bool {
        if len == 0 {
            return false;
        }
        match s[(len - 1) as usize] {
            'α' | 'ε' | 'η' | 'ι' | 'ο' | 'υ' | 'ω' => {
                return true;
            }
            _ => {
                return false;
            }
        }
    }
    fn ends_with_vowel_no_y(s: &mut [char], mut len: i32) -> bool {
        if len == 0 {
            return false;
        }
        match s[(len - 1) as usize] {
            'α' | 'ε' | 'η' | 'ι' | 'ο' | 'ω' => {
                return true;
            }
            _ => {
                return false;
            }
        }
    }
}
pub mod english_minimal {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len < 3 || s[(len - 1) as usize] != 's' {
            return len;
        }
        match s[(len - 2) as usize] {
            'u' | 's' => {
                return len;
            }
            'e' => {
                if len > 3 && s[(len - 3) as usize] == 'i' && s[(len - 4) as usize] != 'a' && s[(len - 4) as usize] != 'e' {
                    s[(len - 3) as usize] = 'y';
                    return len - 2;
                }
                if s[(len - 3) as usize] == 'i' || s[(len - 3) as usize] == 'a' || s[(len - 3) as usize] == 'o' || s[(len - 3) as usize] == 'e' {
                    return len;
                }
                return len - 1;
            }
            _ => {
                return len - 1;
            }
        }
    }
}
pub mod spanish_light {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len < 5 {
            return len;
        }
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    'à' | 'á' | 'â' | 'ä' => {
                        s[i as usize] = 'a';
                    }
                    'ò' | 'ó' | 'ô' | 'ö' => {
                        s[i as usize] = 'o';
                    }
                    'è' | 'é' | 'ê' | 'ë' => {
                        s[i as usize] = 'e';
                    }
                    'ù' | 'ú' | 'û' | 'ü' => {
                        s[i as usize] = 'u';
                    }
                    'ì' | 'í' | 'î' | 'ï' => {
                        s[i as usize] = 'i';
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        match s[(len - 1) as usize] {
            'o' | 'a' | 'e' => {
                return len - 1;
            }
            's' => {
                if s[(len - 2) as usize] == 'e' && s[(len - 3) as usize] == 's' && s[(len - 4) as usize] == 'e' {
                    return len - 2;
                }
                if s[(len - 2) as usize] == 'e' && s[(len - 3) as usize] == 'c' {
                    s[(len - 3) as usize] = 'z';
                    return len - 2;
                }
                if s[(len - 2) as usize] == 'o' || s[(len - 2) as usize] == 'a' || s[(len - 2) as usize] == 'e' {
                    return len - 2;
                }
            }
            _ => {}
        }
        len
    }
}
pub mod spanish_plural {
    use super::*;
    const INVARIANTS: &[&str] = &["abrebotellas", "abrecartas", "abrelatas", "afueras", "albatros", "albricias", "aledaños", "alexis", "alicates", "analisis", "andurriales", "antitesis", "añicos", "apendicitis", "apocalipsis", "arcoiris", "aries", "bilis", "boletus", "boris", "brindis", "cactus", "canutas", "caries", "cascanueces", "cascarrabias", "ciempies", "cifosis", "cortaplumas", "corpus", "cosmos", "cosquillas", "creces", "crisis", "cuatrocientas", "cuatrocientos", "cuelgacapas", "cuentacuentos", "cuentapasos", "cumpleaños", "doscientas", "doscientos", "dosis", "enseres", "entonces", "esponsales", "estatus", "exequias", "fauces", "forceps", "fotosintesis", "gafas", "gafotas", "gargaras", "gris", "honorarios", "ictus", "jueves", "lapsus", "lavacoches", "lavaplatos", "limpiabotas", "lunes", "maitines", "martes", "mondadientes", "novecientas", "novecientos", "nupcias", "ochocientas", "ochocientos", "pais", "paris", "parabrisas", "paracaidas", "parachoques", "paraguas", "pararrayos", "pisapapeles", "piscis", "portaaviones", "portamaletas", "portamantas", "quinientas", "quinientos", "quitamanchas", "recogepelotas", "rictus", "rompeolas", "sacacorchos", "sacapuntas", "saltamontes", "salvavidas", "seis", "seiscientas", "seiscientos", "setecientas", "setecientos", "sintesis", "tenis", "tifus", "trabalenguas", "vacaciones", "venus", "versus", "viacrucis", "virus", "viveres", "volandas"];
    const SPECIAL_CASES: &[&str] = &["yoes", "noes", "sies", "clubes", "faralaes", "albalaes", "itemes", "albumes", "sandwiches", "relojes", "bojes", "contrarreloj", "carcajes"];
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len < 4 {
            return len;
        }
        remove_accents(s, len);
        if invariant(s, len) {
            return len;
        }
        if special(s, len) {
            return len - 2;
        }
        match s[(len - 1) as usize] {
            's' => {
                if !is_vowel(s[(len - 2) as usize]) {
                    return len - 1;
                }
                if s[(len - 4) as usize] == 'q' || (s[(len - 4) as usize] == 'g') && s[(len - 3) as usize] == 'u' && (s[(len - 2) as usize] == 'i' || s[(len - 2) as usize] == 'e') {
                    return len - 1;
                }
                if is_vowel(s[(len - 4) as usize]) && (s[(len - 3) as usize] == 'r') && s[(len - 2) as usize] == 'e' {
                    return len - 2;
                }
                if is_vowel(s[(len - 4) as usize]) && (s[(len - 3) as usize] == 'd' || s[(len - 3) as usize] == 'l' || s[(len - 3) as usize] == 'n' || s[(len - 3) as usize] == 'x') && s[(len - 2) as usize] == 'e' {
                    return len - 2;
                }
                if (s[(len - 3) as usize] == 'y' || s[(len - 3) as usize] == 'u') && s[(len - 2) as usize] == 'e' {
                    return len - 2;
                }
                if (s[(len - 4) as usize] == 'u' || s[(len - 4) as usize] == 'l' || s[(len - 4) as usize] == 'r' || s[(len - 4) as usize] == 't' || s[(len - 4) as usize] == 'n') && (s[(len - 3) as usize] == 'i') && s[(len - 2) as usize] == 'e' {
                    return len - 2;
                }
                if s[(len - 3) as usize] == 's' && s[(len - 2) as usize] == 'e' {
                    return len - 2;
                }
                if is_vowel(s[(len - 3) as usize]) && s[(len - 2) as usize] == 'i' {
                    s[(len - 2) as usize] = 'y';
                    return len - 1;
                }
                if s[(len - 3) as usize] == 'd' && s[(len - 2) as usize] == 'i' {
                    s[(len - 2) as usize] = 'y';
                    return len - 1;
                }
                if s[(len - 2) as usize] == 'e' && s[(len - 3) as usize] == 'c' {
                    s[(len - 3) as usize] = 'z';
                    return len - 2;
                }
                if is_vowel(s[(len - 2) as usize]) {
                    return len - 1;
                }
            }
            _ => {}
        }
        len
    }
    fn is_vowel(mut c: char) -> bool {
        let mut res: bool = false;
        if c == 'a' || c == 'e' || c == 'i' || c == 'o' || c == 'u' {
            res = true;
        }
        res
    }
    fn invariant(s: &mut [char], mut len: i32) -> bool {
        has(INVARIANTS, s, len)
    }
    fn special(s: &mut [char], mut len: i32) -> bool {
        has(SPECIAL_CASES, s, len)
    }
    fn remove_accents(s: &mut [char], mut len: i32) {
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    'à' | 'á' | 'â' | 'ä' => {
                        s[i as usize] = 'a';
                    }
                    'ò' | 'ó' | 'ô' | 'ö' => {
                        s[i as usize] = 'o';
                    }
                    'è' | 'é' | 'ê' | 'ë' => {
                        s[i as usize] = 'e';
                    }
                    'ù' | 'ú' | 'û' | 'ü' => {
                        s[i as usize] = 'u';
                    }
                    'ì' | 'í' | 'î' | 'ï' => {
                        s[i as usize] = 'i';
                    }
                    _ => {}
                }
                i += 1;
            }
        }
    }
}
pub mod persian_letters {
    use super::*;
    const YEH: char = 'ي';
    const FARSI_YEH: char = 'ی';
    const YEH_BARREE: char = 'ے';
    const KEHEH: char = 'ک';
    const KAF: char = 'ك';
    const HAMZA_ABOVE: char = '\u{654}';
    const HEH_YEH: char = 'ۀ';
    const HEH_GOAL: char = 'ہ';
    const HEH: char = 'ه';
    pub fn normalize(s: &mut [char], mut len: i32) -> i32 {
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    FARSI_YEH | YEH_BARREE => {
                        s[i as usize] = YEH;
                    }
                    KEHEH => {
                        s[i as usize] = KAF;
                    }
                    HEH_YEH | HEH_GOAL => {
                        s[i as usize] = HEH;
                    }
                    HAMZA_ABOVE => {
                        len = delete(s, i, len);
                        i -= 1;
                    }
                    _ => {
                    }
                }
                i += 1;
            }
        }
        len
    }
}
pub mod persian {
    use super::*;
    const ALEF: char = 'ا';
    const HEH: char = 'ه';
    const TEH: char = 'ت';
    const REH: char = 'ر';
    const NOON: char = 'ن';
    const YEH: char = 'ي';
    const ZWNJ: char = '\u{200C}';
    const SUFFIXES: &[&[char]] = &[&['ا', 'ت'], &['ا', 'ن'], &['ت', 'ر', 'ي', 'ن'], &['ت', 'ر'], &['ي', 'ي'], &['ي'], &['ه', 'ا'], &['\u{200C}']];
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        len = stem_suffix(s, len);
        len
    }
    fn stem_suffix(s: &mut [char], mut len: i32) -> i32 {
        for suffix in SUFFIXES.iter() {
            if ends_with_check_length(s, len, suffix) {
                len = delete_n(s, len - suffix.len() as i32, len, suffix.len() as i32);
            }
        }
        len
    }
    fn ends_with_check_length(s: &mut [char], mut len: i32, suffix: &[char]) -> bool {
        if len < suffix.len() as i32 + 2 {
            return false;
        }
        ends_with_chars(s, len, suffix)
    }
}
pub mod finnish_light {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len < 4 {
            return len;
        }
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    'ä' | 'å' => {
                        s[i as usize] = 'a';
                    }
                    'ö' => {
                        s[i as usize] = 'o';
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        len = step1(s, len);
        len = step2(s, len);
        len = step3(s, len);
        len = norm1(s, len);
        len = norm2(s, len);
        len
    }
    fn step1(s: &mut [char], mut len: i32) -> i32 {
        if len > 8 {
            if ends_with(s, len, "kin") {
                return step1(s, len - 3);
            }
            if ends_with(s, len, "ko") {
                return step1(s, len - 2);
            }
        }
        if len > 11 {
            if ends_with(s, len, "dellinen") {
                return len - 8;
            }
            if ends_with(s, len, "dellisuus") {
                return len - 9;
            }
        }
        len
    }
    fn step2(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 {
            if ends_with(s, len, "lla") || ends_with(s, len, "tse") || ends_with(s, len, "sti") {
                return len - 3;
            }
            if ends_with(s, len, "ni") {
                return len - 2;
            }
            if ends_with(s, len, "aa") {
                return len - 1;
            }
        }
        len
    }
    fn step3(s: &mut [char], mut len: i32) -> i32 {
        if len > 8 {
            if ends_with(s, len, "nnen") {
                s[(len - 4) as usize] = 's';
                return len - 3;
            }
            if ends_with(s, len, "ntena") {
                s[(len - 5) as usize] = 's';
                return len - 4;
            }
            if ends_with(s, len, "tten") {
                return len - 4;
            }
            if ends_with(s, len, "eiden") {
                return len - 5;
            }
        }
        if len > 6 {
            if ends_with(s, len, "neen") || ends_with(s, len, "niin") || ends_with(s, len, "seen") || ends_with(s, len, "teen") || ends_with(s, len, "inen") {
                return len - 4;
            }
            if s[(len - 3) as usize] == 'h' && is_vowel(s[(len - 2) as usize]) && s[(len - 1) as usize] == 'n' {
                return len - 3;
            }
            if ends_with(s, len, "den") {
                s[(len - 3) as usize] = 's';
                return len - 2;
            }
            if ends_with(s, len, "ksen") {
                s[(len - 4) as usize] = 's';
                return len - 3;
            }
            if ends_with(s, len, "ssa") || ends_with(s, len, "sta") || ends_with(s, len, "lla") || ends_with(s, len, "lta") || ends_with(s, len, "tta") || ends_with(s, len, "ksi") || ends_with(s, len, "lle") {
                return len - 3;
            }
        }
        if len > 5 {
            if ends_with(s, len, "na") || ends_with(s, len, "ne") {
                return len - 2;
            }
            if ends_with(s, len, "nei") {
                return len - 3;
            }
        }
        if len > 4 {
            if ends_with(s, len, "ja") || ends_with(s, len, "ta") {
                return len - 2;
            }
            if s[(len - 1) as usize] == 'a' {
                return len - 1;
            }
            if s[(len - 1) as usize] == 'n' && is_vowel(s[(len - 2) as usize]) {
                return len - 2;
            }
            if s[(len - 1) as usize] == 'n' {
                return len - 1;
            }
        }
        len
    }
    fn norm1(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && ends_with(s, len, "hde") {
            s[(len - 3) as usize] = 'k';
            s[(len - 2) as usize] = 's';
            s[(len - 1) as usize] = 'i';
        }
        if len > 4 {
            if ends_with(s, len, "ei") || ends_with(s, len, "at") {
                return len - 2;
            }
        }
        if len > 3 {
            match s[(len - 1) as usize] {
                't' | 's' | 'j' | 'e' | 'a' | 'i' => {
                    return len - 1;
                }
                _ => {}
            }
        }
        len
    }
    fn norm2(s: &mut [char], mut len: i32) -> i32 {
        if len > 8 {
            if s[(len - 1) as usize] == 'e' || s[(len - 1) as usize] == 'o' || s[(len - 1) as usize] == 'u' {
                len -= 1;
            }
        }
        if len > 4 {
            if s[(len - 1) as usize] == 'i' {
                len -= 1;
            }
            if len > 4 {
                let mut ch: char = s[0 as usize];
                {
                    let mut i: i32 = 1;
                    while i < len {
                        if s[i as usize] == ch && (ch == 'k' || ch == 'p' || ch == 't') {
                            len = delete(s, { i -= 1; i + 1 }, len);
                        } else {
                            ch = s[i as usize];
                        }
                        i += 1;
                    }
                }
            }
        }
        len
    }
    fn is_vowel(mut ch: char) -> bool {
        match ch {
            'a' | 'e' | 'i' | 'o' | 'u' | 'y' => {
                return true;
            }
            _ => {
                return false;
            }
        }
    }
}
pub mod french_light {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len > 5 && s[(len - 1) as usize] == 'x' {
            if s[(len - 3) as usize] == 'a' && s[(len - 2) as usize] == 'u' && s[(len - 4) as usize] != 'e' {
                s[(len - 2) as usize] = 'l';
            }
            len -= 1;
        }
        if len > 3 && s[(len - 1) as usize] == 'x' {
            len -= 1;
        }
        if len > 3 && s[(len - 1) as usize] == 's' {
            len -= 1;
        }
        if len > 9 && ends_with(s, len, "issement") {
            len -= 6;
            s[(len - 1) as usize] = 'r';
            return norm(s, len);
        }
        if len > 8 && ends_with(s, len, "issant") {
            len -= 4;
            s[(len - 1) as usize] = 'r';
            return norm(s, len);
        }
        if len > 6 && ends_with(s, len, "ement") {
            len -= 4;
            if len > 3 && ends_with(s, len, "ive") {
                len -= 1;
                s[(len - 1) as usize] = 'f';
            }
            return norm(s, len);
        }
        if len > 11 && ends_with(s, len, "ficatrice") {
            len -= 5;
            s[(len - 2) as usize] = 'e';
            s[(len - 1) as usize] = 'r';
            return norm(s, len);
        }
        if len > 10 && ends_with(s, len, "ficateur") {
            len -= 4;
            s[(len - 2) as usize] = 'e';
            s[(len - 1) as usize] = 'r';
            return norm(s, len);
        }
        if len > 9 && ends_with(s, len, "catrice") {
            len -= 3;
            s[(len - 4) as usize] = 'q';
            s[(len - 3) as usize] = 'u';
            s[(len - 2) as usize] = 'e';
            return norm(s, len);
        }
        if len > 8 && ends_with(s, len, "cateur") {
            len -= 2;
            s[(len - 4) as usize] = 'q';
            s[(len - 3) as usize] = 'u';
            s[(len - 2) as usize] = 'e';
            s[(len - 1) as usize] = 'r';
            return norm(s, len);
        }
        if len > 8 && ends_with(s, len, "atrice") {
            len -= 4;
            s[(len - 2) as usize] = 'e';
            s[(len - 1) as usize] = 'r';
            return norm(s, len);
        }
        if len > 7 && ends_with(s, len, "ateur") {
            len -= 3;
            s[(len - 2) as usize] = 'e';
            s[(len - 1) as usize] = 'r';
            return norm(s, len);
        }
        if len > 6 && ends_with(s, len, "trice") {
            len -= 1;
            s[(len - 3) as usize] = 'e';
            s[(len - 2) as usize] = 'u';
            s[(len - 1) as usize] = 'r';
        }
        if len > 5 && ends_with(s, len, "ième") {
            return norm(s, len - 4);
        }
        if len > 7 && ends_with(s, len, "teuse") {
            len -= 2;
            s[(len - 1) as usize] = 'r';
            return norm(s, len);
        }
        if len > 6 && ends_with(s, len, "teur") {
            len -= 1;
            s[(len - 1) as usize] = 'r';
            return norm(s, len);
        }
        if len > 5 && ends_with(s, len, "euse") {
            return norm(s, len - 2);
        }
        if len > 8 && ends_with(s, len, "ère") {
            len -= 1;
            s[(len - 2) as usize] = 'e';
            return norm(s, len);
        }
        if len > 7 && ends_with(s, len, "ive") {
            len -= 1;
            s[(len - 1) as usize] = 'f';
            return norm(s, len);
        }
        if len > 4 && (ends_with(s, len, "folle") || ends_with(s, len, "molle")) {
            len -= 2;
            s[(len - 1) as usize] = 'u';
            return norm(s, len);
        }
        if len > 9 && ends_with(s, len, "nnelle") {
            return norm(s, len - 5);
        }
        if len > 9 && ends_with(s, len, "nnel") {
            return norm(s, len - 3);
        }
        if len > 4 && ends_with(s, len, "ète") {
            len -= 1;
            s[(len - 2) as usize] = 'e';
        }
        if len > 8 && ends_with(s, len, "ique") {
            len -= 4;
        }
        if len > 8 && ends_with(s, len, "esse") {
            return norm(s, len - 3);
        }
        if len > 7 && ends_with(s, len, "inage") {
            return norm(s, len - 3);
        }
        if len > 9 && ends_with(s, len, "isation") {
            len -= 7;
            if len > 5 && ends_with(s, len, "ual") {
                s[(len - 2) as usize] = 'e';
            }
            return norm(s, len);
        }
        if len > 9 && ends_with(s, len, "isateur") {
            return norm(s, len - 7);
        }
        if len > 8 && ends_with(s, len, "ation") {
            return norm(s, len - 5);
        }
        if len > 8 && ends_with(s, len, "ition") {
            return norm(s, len - 5);
        }
        norm(s, len)
    }
    fn norm(s: &mut [char], mut len: i32) -> i32 {
        if len > 4 {
            {
                let mut i: i32 = 0;
                while i < len {
                    match s[i as usize] {
                        'à' | 'á' | 'â' => {
                            s[i as usize] = 'a';
                        }
                        'ô' => {
                            s[i as usize] = 'o';
                        }
                        'è' | 'é' | 'ê' => {
                            s[i as usize] = 'e';
                        }
                        'ù' | 'û' => {
                            s[i as usize] = 'u';
                        }
                        'î' => {
                            s[i as usize] = 'i';
                        }
                        'ç' => {
                            s[i as usize] = 'c';
                        }
                        _ => {}
                    }
                    i += 1;
                }
            }
            let mut ch: char = s[0 as usize];
            {
                let mut i: i32 = 1;
                while i < len {
                    if s[i as usize] == ch && is_letter(ch) {
                        len = delete(s, { i -= 1; i + 1 }, len);
                    } else {
                        ch = s[i as usize];
                    }
                    i += 1;
                }
            }
        }
        if len > 4 && ends_with(s, len, "ie") {
            len -= 2;
        }
        if len > 4 {
            if s[(len - 1) as usize] == 'r' {
                len -= 1;
            }
            if s[(len - 1) as usize] == 'e' {
                len -= 1;
            }
            if s[(len - 1) as usize] == 'e' {
                len -= 1;
            }
            if s[(len - 1) as usize] == s[(len - 2) as usize] && is_letter(s[(len - 1) as usize]) {
                len -= 1;
            }
        }
        len
    }
}
pub mod french_minimal {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len < 6 {
            return len;
        }
        if s[(len - 1) as usize] == 'x' {
            if s[(len - 3) as usize] == 'a' && s[(len - 2) as usize] == 'u' {
                s[(len - 2) as usize] = 'l';
            }
            return len - 1;
        }
        if s[(len - 1) as usize] == 's' {
            len -= 1;
        }
        if s[(len - 1) as usize] == 'r' {
            len -= 1;
        }
        if s[(len - 1) as usize] == 'e' {
            len -= 1;
        }
        if s[(len - 1) as usize] == 'é' {
            len -= 1;
        }
        if s[(len - 1) as usize] == s[(len - 2) as usize] && is_letter(s[(len - 1) as usize]) {
            len -= 1;
        }
        len
    }
}
pub mod hindi_letters {
    use super::*;
    pub fn normalize(s: &mut [char], mut len: i32) -> i32 {
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    'न' => {
                        if i + 1 < len && s[(i + 1) as usize] == '\u{94D}' {
                            s[i as usize] = '\u{902}';
                            len = delete(s, i + 1, len);
                        }
                    }
                    '\u{901}' => {
                        s[i as usize] = '\u{902}';
                    }
                    '\u{93C}' => {
                        len = delete(s, i, len);
                        i -= 1;
                    }
                    'ऩ' => {
                        s[i as usize] = 'न';
                    }
                    'ऱ' => {
                        s[i as usize] = 'र';
                    }
                    'ऴ' => {
                        s[i as usize] = 'ळ';
                    }
                    'क़' => {
                        s[i as usize] = 'क';
                    }
                    'ख़' => {
                        s[i as usize] = 'ख';
                    }
                    'ग़' => {
                        s[i as usize] = 'ग';
                    }
                    'ज़' => {
                        s[i as usize] = 'ज';
                    }
                    'ड़' => {
                        s[i as usize] = 'ड';
                    }
                    'ढ़' => {
                        s[i as usize] = 'ढ';
                    }
                    'फ़' => {
                        s[i as usize] = 'फ';
                    }
                    'य़' => {
                        s[i as usize] = 'य';
                    }
                    '\u{200D}' | '\u{200C}' => {
                        len = delete(s, i, len);
                        i -= 1;
                    }
                    '\u{94D}' => {
                        len = delete(s, i, len);
                        i -= 1;
                    }
                    '\u{945}' | '\u{946}' => {
                        s[i as usize] = '\u{947}';
                    }
                    '\u{949}' | '\u{94A}' => {
                        s[i as usize] = '\u{94B}';
                    }
                    'ऍ' | 'ऎ' => {
                        s[i as usize] = 'ए';
                    }
                    'ऑ' | 'ऒ' => {
                        s[i as usize] = 'ओ';
                    }
                    'ॲ' => {
                        s[i as usize] = 'अ';
                    }
                    'आ' => {
                        s[i as usize] = 'अ';
                    }
                    'ई' => {
                        s[i as usize] = 'इ';
                    }
                    'ऊ' => {
                        s[i as usize] = 'उ';
                    }
                    'ॠ' => {
                        s[i as usize] = 'ऋ';
                    }
                    'ॡ' => {
                        s[i as usize] = 'ऌ';
                    }
                    'ऐ' => {
                        s[i as usize] = 'ए';
                    }
                    'औ' => {
                        s[i as usize] = 'ओ';
                    }
                    '\u{940}' => {
                        s[i as usize] = '\u{93F}';
                    }
                    '\u{942}' => {
                        s[i as usize] = '\u{941}';
                    }
                    '\u{944}' => {
                        s[i as usize] = '\u{943}';
                    }
                    '\u{963}' => {
                        s[i as usize] = '\u{962}';
                    }
                    '\u{948}' => {
                        s[i as usize] = '\u{947}';
                    }
                    '\u{94C}' => {
                        s[i as usize] = '\u{94B}';
                    }
                    _ => {
                    }
                }
                i += 1;
            }
        }
        len
    }
}
pub mod hindi {
    use super::*;
    pub fn stem(buffer: &[char], mut len: i32) -> i32 {
        if (len > 6) && (ends_with(buffer, len, "ाएंगी") || ends_with(buffer, len, "ाएंगे") || ends_with(buffer, len, "ाऊंगी") || ends_with(buffer, len, "ाऊंगा") || ends_with(buffer, len, "ाइयाँ") || ends_with(buffer, len, "ाइयों") || ends_with(buffer, len, "ाइयां")) {
            return len - 5;
        }
        if (len > 5) && (ends_with(buffer, len, "ाएगी") || ends_with(buffer, len, "ाएगा") || ends_with(buffer, len, "ाओगी") || ends_with(buffer, len, "ाओगे") || ends_with(buffer, len, "एंगी") || ends_with(buffer, len, "ेंगी") || ends_with(buffer, len, "एंगे") || ends_with(buffer, len, "ेंगे") || ends_with(buffer, len, "ूंगी") || ends_with(buffer, len, "ूंगा") || ends_with(buffer, len, "ातीं") || ends_with(buffer, len, "नाओं") || ends_with(buffer, len, "नाएं") || ends_with(buffer, len, "ताओं") || ends_with(buffer, len, "ताएं") || ends_with(buffer, len, "ियाँ") || ends_with(buffer, len, "ियों") || ends_with(buffer, len, "ियां")) {
            return len - 4;
        }
        if (len > 4) && (ends_with(buffer, len, "ाकर") || ends_with(buffer, len, "ाइए") || ends_with(buffer, len, "ाईं") || ends_with(buffer, len, "ाया") || ends_with(buffer, len, "ेगी") || ends_with(buffer, len, "ेगा") || ends_with(buffer, len, "ोगी") || ends_with(buffer, len, "ोगे") || ends_with(buffer, len, "ाने") || ends_with(buffer, len, "ाना") || ends_with(buffer, len, "ाते") || ends_with(buffer, len, "ाती") || ends_with(buffer, len, "ाता") || ends_with(buffer, len, "तीं") || ends_with(buffer, len, "ाओं") || ends_with(buffer, len, "ाएं") || ends_with(buffer, len, "ुओं") || ends_with(buffer, len, "ुएं") || ends_with(buffer, len, "ुआं")) {
            return len - 3;
        }
        if (len > 3) && (ends_with(buffer, len, "कर") || ends_with(buffer, len, "ाओ") || ends_with(buffer, len, "िए") || ends_with(buffer, len, "ाई") || ends_with(buffer, len, "ाए") || ends_with(buffer, len, "ने") || ends_with(buffer, len, "नी") || ends_with(buffer, len, "ना") || ends_with(buffer, len, "ते") || ends_with(buffer, len, "ीं") || ends_with(buffer, len, "ती") || ends_with(buffer, len, "ता") || ends_with(buffer, len, "ाँ") || ends_with(buffer, len, "ां") || ends_with(buffer, len, "ों") || ends_with(buffer, len, "ें")) {
            return len - 2;
        }
        if (len > 2) && (ends_with(buffer, len, "ो") || ends_with(buffer, len, "े") || ends_with(buffer, len, "ू") || ends_with(buffer, len, "ु") || ends_with(buffer, len, "ी") || ends_with(buffer, len, "ि") || ends_with(buffer, len, "ा")) {
            return len - 1;
        }
        len
    }
}
pub mod hungarian_light {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    'á' => {
                        s[i as usize] = 'a';
                    }
                    'ë' | 'é' => {
                        s[i as usize] = 'e';
                    }
                    'í' => {
                        s[i as usize] = 'i';
                    }
                    'ó' | 'ő' | 'õ' | 'ö' => {
                        s[i as usize] = 'o';
                    }
                    'ú' | 'ű' | 'ũ' | 'û' | 'ü' => {
                        s[i as usize] = 'u';
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        len = remove_case(s, len);
        len = remove_possessive(s, len);
        len = remove_plural(s, len);
        normalize(s, len)
    }
    fn remove_case(s: &mut [char], mut len: i32) -> i32 {
        if len > 6 && ends_with(s, len, "kent") {
            return len - 4;
        }
        if len > 5 {
            if ends_with(s, len, "nak") || ends_with(s, len, "nek") || ends_with(s, len, "val") || ends_with(s, len, "vel") || ends_with(s, len, "ert") || ends_with(s, len, "rol") || ends_with(s, len, "ban") || ends_with(s, len, "ben") || ends_with(s, len, "bol") || ends_with(s, len, "nal") || ends_with(s, len, "nel") || ends_with(s, len, "hoz") || ends_with(s, len, "hez") || ends_with(s, len, "tol") {
                return len - 3;
            }
            if ends_with(s, len, "al") || ends_with(s, len, "el") {
                if !is_vowel(s[(len - 3) as usize]) && s[(len - 3) as usize] == s[(len - 4) as usize] {
                    return len - 3;
                }
            }
        }
        if len > 4 {
            if ends_with(s, len, "at") || ends_with(s, len, "et") || ends_with(s, len, "ot") || ends_with(s, len, "va") || ends_with(s, len, "ve") || ends_with(s, len, "ra") || ends_with(s, len, "re") || ends_with(s, len, "ba") || ends_with(s, len, "be") || ends_with(s, len, "ul") || ends_with(s, len, "ig") {
                return len - 2;
            }
            if (ends_with(s, len, "on") || ends_with(s, len, "en")) && !is_vowel(s[(len - 3) as usize]) {
                return len - 2;
            }
            match s[(len - 1) as usize] {
                't' | 'n' => {
                    return len - 1;
                }
                'a' | 'e' => {
                    if s[(len - 2) as usize] == s[(len - 3) as usize] && !is_vowel(s[(len - 2) as usize]) {
                        return len - 2;
                    }
                }
                _ => {}
            }
        }
        len
    }
    fn remove_possessive(s: &mut [char], mut len: i32) -> i32 {
        if len > 6 {
            if !is_vowel(s[(len - 5) as usize]) && (ends_with(s, len, "atok") || ends_with(s, len, "otok") || ends_with(s, len, "etek")) {
                return len - 4;
            }
            if ends_with(s, len, "itek") || ends_with(s, len, "itok") {
                return len - 4;
            }
        }
        if len > 5 {
            if !is_vowel(s[(len - 4) as usize]) && (ends_with(s, len, "unk") || ends_with(s, len, "tok") || ends_with(s, len, "tek")) {
                return len - 3;
            }
            if is_vowel(s[(len - 4) as usize]) && ends_with(s, len, "juk") {
                return len - 3;
            }
            if ends_with(s, len, "ink") {
                return len - 3;
            }
        }
        if len > 4 {
            if !is_vowel(s[(len - 3) as usize]) && (ends_with(s, len, "am") || ends_with(s, len, "em") || ends_with(s, len, "om") || ends_with(s, len, "ad") || ends_with(s, len, "ed") || ends_with(s, len, "od") || ends_with(s, len, "uk")) {
                return len - 2;
            }
            if is_vowel(s[(len - 3) as usize]) && (ends_with(s, len, "nk") || ends_with(s, len, "ja") || ends_with(s, len, "je")) {
                return len - 2;
            }
            if ends_with(s, len, "im") || ends_with(s, len, "id") || ends_with(s, len, "ik") {
                return len - 2;
            }
        }
        if len > 3 {
            match s[(len - 1) as usize] {
                'a' | 'e' => {
                    if !is_vowel(s[(len - 2) as usize]) {
                        return len - 1;
                    }
                }
                'm' | 'd' => {
                    if is_vowel(s[(len - 2) as usize]) {
                        return len - 1;
                    }
                }
                'i' => {
                    return len - 1;
                }
                _ => {}
            }
        }
        len
    }
    fn remove_plural(s: &mut [char], mut len: i32) -> i32 {
        if len > 3 && s[(len - 1) as usize] == 'k' {
            match s[(len - 2) as usize] {
                'a' | 'o' | 'e' => {
                    if len > 4 {
                        return len - 2;
                    }
                    return len - 1;
                }
                _ => {
                    return len - 1;
                }
            }
        }
        len
    }
    pub fn normalize(s: &mut [char], mut len: i32) -> i32 {
        if len > 3 {
            match s[(len - 1) as usize] {
                'a' | 'e' | 'i' | 'o' => {
                    return len - 1;
                }
                _ => {}
            }
        }
        len
    }
    fn is_vowel(mut ch: char) -> bool {
        match ch {
            'a' | 'e' | 'i' | 'o' | 'u' | 'y' => {
                return true;
            }
            _ => {
                return false;
            }
        }
    }
}
pub mod indonesian {
    use super::*;
    const REMOVED_KE: i32 = 1;
    const REMOVED_PENG: i32 = 2;
    const REMOVED_DI: i32 = 4;
    const REMOVED_MENG: i32 = 8;
    const REMOVED_TER: i32 = 16;
    const REMOVED_BER: i32 = 32;
    const REMOVED_PE: i32 = 64;
    #[derive(Default)]
    pub struct Stemmer {
        pub num_syllables: i32,
        pub flags: i32,
    }
    impl Stemmer {
        pub fn stem(&mut self, text: &mut [char], mut length: i32, mut stem_derivational: bool) -> i32 {
            self.flags = 0;
            self.num_syllables = 0;
            {
                let mut i: i32 = 0;
                while i < length {
                    if self.is_vowel(text[i as usize]) {
                        self.num_syllables += 1;
                    }
                    i += 1;
                }
            }
            if self.num_syllables > 2 {
                length = self.remove_particle(text, length);
            }
            if self.num_syllables > 2 {
                length = self.remove_possessive_pronoun(text, length);
            }
            if stem_derivational {
                length = self.stem_derivational(text, length);
            }
            length
        }
        fn stem_derivational(&mut self, text: &mut [char], mut length: i32) -> i32 {
            let mut old_length: i32 = length;
            if self.num_syllables > 2 {
                length = self.remove_first_order_prefix(text, length);
            }
            if old_length != length {
                old_length = length;
                if self.num_syllables > 2 {
                    length = self.remove_suffix(text, length);
                }
                if old_length != length {
                    if self.num_syllables > 2 {
                        length = self.remove_second_order_prefix(text, length);
                    }
                }
            } else {
                if self.num_syllables > 2 {
                    length = self.remove_second_order_prefix(text, length);
                }
                if self.num_syllables > 2 {
                    length = self.remove_suffix(text, length);
                }
            }
            length
        }
        fn is_vowel(&mut self, mut ch: char) -> bool {
            match ch {
                'a' | 'e' | 'i' | 'o' | 'u' => {
                    return true;
                }
                _ => {
                    return false;
                }
            }
        }
        fn remove_particle(&mut self, text: &mut [char], mut length: i32) -> i32 {
            if ends_with(text, length, "kah") || ends_with(text, length, "lah") || ends_with(text, length, "pun") {
                self.num_syllables -= 1;
                return length - 3;
            }
            length
        }
        fn remove_possessive_pronoun(&mut self, text: &mut [char], mut length: i32) -> i32 {
            if ends_with(text, length, "ku") || ends_with(text, length, "mu") {
                self.num_syllables -= 1;
                return length - 2;
            }
            if ends_with(text, length, "nya") {
                self.num_syllables -= 1;
                return length - 3;
            }
            length
        }
        fn remove_first_order_prefix(&mut self, text: &mut [char], mut length: i32) -> i32 {
            if starts_with(text, length, "meng") {
                self.flags |= REMOVED_MENG;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 4);
            }
            if starts_with(text, length, "meny") && length > 4 && self.is_vowel(text[4 as usize]) {
                self.flags |= REMOVED_MENG;
                text[3 as usize] = 's';
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if starts_with(text, length, "men") {
                self.flags |= REMOVED_MENG;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if starts_with(text, length, "mem") {
                self.flags |= REMOVED_MENG;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if starts_with(text, length, "me") {
                self.flags |= REMOVED_MENG;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 2);
            }
            if starts_with(text, length, "peng") {
                self.flags |= REMOVED_PENG;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 4);
            }
            if starts_with(text, length, "peny") && length > 4 && self.is_vowel(text[4 as usize]) {
                self.flags |= REMOVED_PENG;
                text[3 as usize] = 's';
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if starts_with(text, length, "peny") {
                self.flags |= REMOVED_PENG;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 4);
            }
            if starts_with(text, length, "pen") && length > 3 && self.is_vowel(text[3 as usize]) {
                self.flags |= REMOVED_PENG;
                text[2 as usize] = 't';
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 2);
            }
            if starts_with(text, length, "pen") {
                self.flags |= REMOVED_PENG;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if starts_with(text, length, "pem") {
                self.flags |= REMOVED_PENG;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if starts_with(text, length, "di") {
                self.flags |= REMOVED_DI;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 2);
            }
            if starts_with(text, length, "ter") {
                self.flags |= REMOVED_TER;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if starts_with(text, length, "ke") {
                self.flags |= REMOVED_KE;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 2);
            }
            length
        }
        fn remove_second_order_prefix(&mut self, text: &mut [char], mut length: i32) -> i32 {
            if starts_with(text, length, "ber") {
                self.flags |= REMOVED_BER;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if length == 7 && starts_with(text, length, "belajar") {
                self.flags |= REMOVED_BER;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if starts_with(text, length, "be") && length > 4 && !self.is_vowel(text[2 as usize]) && text[3 as usize] == 'e' && text[4 as usize] == 'r' {
                self.flags |= REMOVED_BER;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 2);
            }
            if starts_with(text, length, "per") {
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if length == 7 && starts_with(text, length, "pelajar") {
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 3);
            }
            if starts_with(text, length, "pe") {
                self.flags |= REMOVED_PE;
                self.num_syllables -= 1;
                return delete_n(text, 0, length, 2);
            }
            length
        }
        fn remove_suffix(&mut self, text: &mut [char], mut length: i32) -> i32 {
            if ends_with(text, length, "kan") && (self.flags & REMOVED_KE) == 0 && (self.flags & REMOVED_PENG) == 0 && (self.flags & REMOVED_PE) == 0 {
                self.num_syllables -= 1;
                return length - 3;
            }
            if ends_with(text, length, "an") && (self.flags & REMOVED_DI) == 0 && (self.flags & REMOVED_MENG) == 0 && (self.flags & REMOVED_TER) == 0 {
                self.num_syllables -= 1;
                return length - 2;
            }
            if ends_with(text, length, "i") && !ends_with(text, length, "si") && (self.flags & REMOVED_BER) == 0 && (self.flags & REMOVED_KE) == 0 && (self.flags & REMOVED_PENG) == 0 {
                self.num_syllables -= 1;
                return length - 1;
            }
            length
        }
    }
}
pub mod italian_light {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len < 6 {
            return len;
        }
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    'à' | 'á' | 'â' | 'ä' => {
                        s[i as usize] = 'a';
                    }
                    'ò' | 'ó' | 'ô' | 'ö' => {
                        s[i as usize] = 'o';
                    }
                    'è' | 'é' | 'ê' | 'ë' => {
                        s[i as usize] = 'e';
                    }
                    'ù' | 'ú' | 'û' | 'ü' => {
                        s[i as usize] = 'u';
                    }
                    'ì' | 'í' | 'î' | 'ï' => {
                        s[i as usize] = 'i';
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        match s[(len - 1) as usize] {
            'e' => {
                if s[(len - 2) as usize] == 'i' || s[(len - 2) as usize] == 'h' {
                    return len - 2;
                } else {
                    return len - 1;
                }
            }
            'i' => {
                if s[(len - 2) as usize] == 'h' || s[(len - 2) as usize] == 'i' {
                    return len - 2;
                } else {
                    return len - 1;
                }
            }
            'a' => {
                if s[(len - 2) as usize] == 'i' {
                    return len - 2;
                } else {
                    return len - 1;
                }
            }
            'o' => {
                if s[(len - 2) as usize] == 'i' {
                    return len - 2;
                } else {
                    return len - 1;
                }
            }
            _ => {}
        }
        len
    }
}
pub mod latvian {
    use super::*;
    struct Affix { affix: &'static [char], vc: i32, palatalizes: bool }
    const AFFIXES: &[Affix] = &[Affix { affix: &['a', 'j', 'i', 'e', 'm'], vc: 3, palatalizes: false }, Affix { affix: &['a', 'j', 'a', 'i'], vc: 3, palatalizes: false }, Affix { affix: &['a', 'j', 'a', 'm'], vc: 2, palatalizes: false }, Affix { affix: &['a', 'j', 'ā', 'm'], vc: 2, palatalizes: false }, Affix { affix: &['a', 'j', 'o', 's'], vc: 2, palatalizes: false }, Affix { affix: &['a', 'j', 'ā', 's'], vc: 2, palatalizes: false }, Affix { affix: &['i', 'e', 'm'], vc: 2, palatalizes: true }, Affix { affix: &['a', 'j', 'ā'], vc: 2, palatalizes: false }, Affix { affix: &['a', 'i', 's'], vc: 2, palatalizes: false }, Affix { affix: &['a', 'i'], vc: 2, palatalizes: false }, Affix { affix: &['e', 'i'], vc: 2, palatalizes: false }, Affix { affix: &['ā', 'm'], vc: 1, palatalizes: false }, Affix { affix: &['a', 'm'], vc: 1, palatalizes: false }, Affix { affix: &['ē', 'm'], vc: 1, palatalizes: false }, Affix { affix: &['ī', 'm'], vc: 1, palatalizes: false }, Affix { affix: &['i', 'm'], vc: 1, palatalizes: false }, Affix { affix: &['u', 'm'], vc: 1, palatalizes: false }, Affix { affix: &['u', 's'], vc: 1, palatalizes: true }, Affix { affix: &['a', 's'], vc: 1, palatalizes: false }, Affix { affix: &['ā', 's'], vc: 1, palatalizes: false }, Affix { affix: &['e', 's'], vc: 1, palatalizes: false }, Affix { affix: &['o', 's'], vc: 1, palatalizes: true }, Affix { affix: &['i', 'j'], vc: 1, palatalizes: false }, Affix { affix: &['ī', 's'], vc: 1, palatalizes: false }, Affix { affix: &['ē', 's'], vc: 1, palatalizes: false }, Affix { affix: &['i', 's'], vc: 1, palatalizes: false }, Affix { affix: &['i', 'e'], vc: 1, palatalizes: false }, Affix { affix: &['u'], vc: 1, palatalizes: true }, Affix { affix: &['a'], vc: 1, palatalizes: true }, Affix { affix: &['i'], vc: 1, palatalizes: true }, Affix { affix: &['e'], vc: 1, palatalizes: false }, Affix { affix: &['ā'], vc: 1, palatalizes: false }, Affix { affix: &['ē'], vc: 1, palatalizes: false }, Affix { affix: &['ī'], vc: 1, palatalizes: false }, Affix { affix: &['ū'], vc: 1, palatalizes: false }, Affix { affix: &['o'], vc: 1, palatalizes: false }, Affix { affix: &['s'], vc: 0, palatalizes: false }, Affix { affix: &['š'], vc: 0, palatalizes: false }];
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        let mut num_vowels: i32 = num_vowels(s, len);
        {
            let mut i: i32 = 0;
            while i < AFFIXES.len() as i32 {
                let mut affix = &AFFIXES[i as usize];
                if num_vowels > affix.vc && len >= affix.affix.len() as i32 + 3 && ends_with_chars(s, len, affix.affix) {
                    len -= affix.affix.len() as i32;
                    return if affix.palatalizes { unpalatalize(s, len) } else { len };
                }
                i += 1;
            }
        }
        len
    }
    fn unpalatalize(s: &mut [char], mut len: i32) -> i32 {
        if s[len as usize] == 'u' {
            if ends_with(s, len, "kš") {
                len += 1;
                s[(len - 2) as usize] = 's';
                s[(len - 1) as usize] = 't';
                return len;
            }
            if ends_with(s, len, "ņņ") {
                s[(len - 2) as usize] = 'n';
                s[(len - 1) as usize] = 'n';
                return len;
            }
        }
        if ends_with(s, len, "pj") || ends_with(s, len, "bj") || ends_with(s, len, "mj") || ends_with(s, len, "vj") {
            return len - 1;
        } else if ends_with(s, len, "šņ") {
            s[(len - 2) as usize] = 's';
            s[(len - 1) as usize] = 'n';
            return len;
        } else if ends_with(s, len, "žņ") {
            s[(len - 2) as usize] = 'z';
            s[(len - 1) as usize] = 'n';
            return len;
        } else if ends_with(s, len, "šļ") {
            s[(len - 2) as usize] = 's';
            s[(len - 1) as usize] = 'l';
            return len;
        } else if ends_with(s, len, "žļ") {
            s[(len - 2) as usize] = 'z';
            s[(len - 1) as usize] = 'l';
            return len;
        } else if ends_with(s, len, "ļņ") {
            s[(len - 2) as usize] = 'l';
            s[(len - 1) as usize] = 'n';
            return len;
        } else if ends_with(s, len, "ļļ") {
            s[(len - 2) as usize] = 'l';
            s[(len - 1) as usize] = 'l';
            return len;
        } else if s[(len - 1) as usize] == 'č' {
            s[(len - 1) as usize] = 'c';
            return len;
        } else if s[(len - 1) as usize] == 'ļ' {
            s[(len - 1) as usize] = 'l';
            return len;
        } else if s[(len - 1) as usize] == 'ņ' {
            s[(len - 1) as usize] = 'n';
            return len;
        }
        len
    }
    fn num_vowels(s: &mut [char], mut len: i32) -> i32 {
        let mut n: i32 = 0;
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    'a' | 'e' | 'i' | 'o' | 'u' | 'ā' | 'ī' | 'ē' | 'ū' => {
                        n += 1;
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        n
    }
}
pub mod norwegian_light {
    use super::*;
    const BOKMAAL: i32 = 1;
    const NYNORSK: i32 = 2;
    #[derive(Default)]
    pub struct Stemmer {
        pub use_bokmaal: bool,
        pub use_nynorsk: bool,
    }
    impl Stemmer {
        pub fn stem(&mut self, s: &mut [char], mut len: i32) -> i32 {
            if len > 4 && s[(len - 1) as usize] == 's' {
                len -= 1;
            }
            if len > 7 && ((ends_with(s, len, "heter") && self.use_bokmaal) || (ends_with(s, len, "heten") && self.use_bokmaal) || (ends_with(s, len, "heita") && self.use_nynorsk)) {
                return len - 5;
            }
            if len > 8 && self.use_nynorsk && (ends_with(s, len, "heiter") || ends_with(s, len, "leiken") || ends_with(s, len, "leikar")) {
                return len - 6;
            }
            if len > 5 && (ends_with(s, len, "dom") || (ends_with(s, len, "het") && self.use_bokmaal)) {
                return len - 3;
            }
            if len > 6 && self.use_nynorsk && (ends_with(s, len, "heit") || ends_with(s, len, "semd") || ends_with(s, len, "leik")) {
                return len - 4;
            }
            if len > 7 && (ends_with(s, len, "elser") || ends_with(s, len, "elsen")) {
                return len - 5;
            }
            if len > 6 && ((ends_with(s, len, "ende") && self.use_bokmaal) || (ends_with(s, len, "ande") && self.use_nynorsk) || ends_with(s, len, "else") || (ends_with(s, len, "este") && self.use_bokmaal) || (ends_with(s, len, "aste") && self.use_nynorsk) || (ends_with(s, len, "eren") && self.use_bokmaal) || (ends_with(s, len, "aren") && self.use_nynorsk)) {
                return len - 4;
            }
            if len > 5 && ((ends_with(s, len, "ere") && self.use_bokmaal) || (ends_with(s, len, "are") && self.use_nynorsk) || (ends_with(s, len, "est") && self.use_bokmaal) || (ends_with(s, len, "ast") && self.use_nynorsk) || ends_with(s, len, "ene") || (ends_with(s, len, "ane") && self.use_nynorsk)) {
                return len - 3;
            }
            if len > 4 && (ends_with(s, len, "er") || ends_with(s, len, "en") || ends_with(s, len, "et") || (ends_with(s, len, "ar") && self.use_nynorsk) || (ends_with(s, len, "st") && self.use_bokmaal) || ends_with(s, len, "te")) {
                return len - 2;
            }
            if len > 3 {
                match s[(len - 1) as usize] {
                    'a' | 'e' | 'n' => {
                        return len - 1;
                    }
                    _ => {}
                }
            }
            len
        }
    }
}
pub mod norwegian_minimal {
    use super::*;
    #[derive(Default)]
    pub struct Stemmer {
        pub use_bokmaal: bool,
        pub use_nynorsk: bool,
    }
    impl Stemmer {
        pub fn stem(&mut self, s: &mut [char], mut len: i32) -> i32 {
            if len > 4 && s[(len - 1) as usize] == 's' {
                len -= 1;
            }
            if len > 5 && (ends_with(s, len, "ene") || (ends_with(s, len, "ane") && self.use_nynorsk)) {
                return len - 3;
            }
            if len > 4 && (ends_with(s, len, "er") || ends_with(s, len, "en") || ends_with(s, len, "et") || (ends_with(s, len, "ar") && self.use_nynorsk)) {
                return len - 2;
            }
            if len > 3 {
                match s[(len - 1) as usize] {
                    'a' | 'e' => {
                        return len - 1;
                    }
                    _ => {}
                }
            }
            len
        }
    }
}
pub mod portuguese_light {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len < 4 {
            return len;
        }
        len = remove_suffix(s, len);
        if len > 3 && s[(len - 1) as usize] == 'a' {
            len = norm_feminine(s, len);
        }
        if len > 4 {
            match s[(len - 1) as usize] {
                'e' | 'a' | 'o' => {
                    len -= 1;
                }
                _ => {}
            }
        }
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    'à' | 'á' | 'â' | 'ä' | 'ã' => {
                        s[i as usize] = 'a';
                    }
                    'ò' | 'ó' | 'ô' | 'ö' | 'õ' => {
                        s[i as usize] = 'o';
                    }
                    'è' | 'é' | 'ê' | 'ë' => {
                        s[i as usize] = 'e';
                    }
                    'ù' | 'ú' | 'û' | 'ü' => {
                        s[i as usize] = 'u';
                    }
                    'ì' | 'í' | 'î' | 'ï' => {
                        s[i as usize] = 'i';
                    }
                    'ç' => {
                        s[i as usize] = 'c';
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        len
    }
    fn remove_suffix(s: &mut [char], mut len: i32) -> i32 {
        if len > 4 && ends_with(s, len, "es") {
            match s[(len - 3) as usize] {
                'r' | 's' | 'l' | 'z' => {
                    return len - 2;
                }
                _ => {}
            }
        }
        if len > 3 && ends_with(s, len, "ns") {
            s[(len - 2) as usize] = 'm';
            return len - 1;
        }
        if len > 4 && (ends_with(s, len, "eis") || ends_with(s, len, "éis")) {
            s[(len - 3) as usize] = 'e';
            s[(len - 2) as usize] = 'l';
            return len - 1;
        }
        if len > 4 && ends_with(s, len, "ais") {
            s[(len - 2) as usize] = 'l';
            return len - 1;
        }
        if len > 4 && ends_with(s, len, "óis") {
            s[(len - 3) as usize] = 'o';
            s[(len - 2) as usize] = 'l';
            return len - 1;
        }
        if len > 4 && ends_with(s, len, "is") {
            s[(len - 1) as usize] = 'l';
            return len;
        }
        if len > 3 && (ends_with(s, len, "ões") || ends_with(s, len, "ães")) {
            len -= 1;
            s[(len - 2) as usize] = 'ã';
            s[(len - 1) as usize] = 'o';
            return len;
        }
        if len > 6 && ends_with(s, len, "mente") {
            return len - 5;
        }
        if len > 3 && s[(len - 1) as usize] == 's' {
            return len - 1;
        }
        len
    }
    fn norm_feminine(s: &mut [char], mut len: i32) -> i32 {
        if len > 7 && (ends_with(s, len, "inha") || ends_with(s, len, "iaca") || ends_with(s, len, "eira")) {
            s[(len - 1) as usize] = 'o';
            return len;
        }
        if len > 6 {
            if ends_with(s, len, "osa") || ends_with(s, len, "ica") || ends_with(s, len, "ida") || ends_with(s, len, "ada") || ends_with(s, len, "iva") || ends_with(s, len, "ama") {
                s[(len - 1) as usize] = 'o';
                return len;
            }
            if ends_with(s, len, "ona") {
                s[(len - 3) as usize] = 'ã';
                s[(len - 2) as usize] = 'o';
                return len - 1;
            }
            if ends_with(s, len, "ora") {
                return len - 1;
            }
            if ends_with(s, len, "esa") {
                s[(len - 3) as usize] = 'ê';
                return len - 1;
            }
            if ends_with(s, len, "na") {
                s[(len - 1) as usize] = 'o';
                return len;
            }
        }
        len
    }
}
pub mod romanian_letters {
    use super::*;
    const CAPITAL_S_WITH_COMMA_BELOW: char = 'Ș';
    const SMALL_S_WITH_COMMA_BELOW: char = 'ș';
    const CAPITAL_T_WITH_COMMA_BELOW: char = 'Ț';
    const SMALL_T_WITH_COMMA_BELOW: char = 'ț';
    const CAPITAL_S_WITH_CEDILLA: char = 'Ş';
    const SMALL_S_WITH_CEDILLA: char = 'ş';
    const CAPITAL_T_WITH_CEDILLA: char = 'Ţ';
    const SMALL_T_WITH_CEDILLA: char = 'ţ';
    pub fn normalize(s: &mut [char], mut len: i32) -> i32 {
        {
            let mut i: i32 = 0;
            while i < len {
                match s[i as usize] {
                    CAPITAL_S_WITH_CEDILLA => {
                        s[i as usize] = CAPITAL_S_WITH_COMMA_BELOW;
                    }
                    SMALL_S_WITH_CEDILLA => {
                        s[i as usize] = SMALL_S_WITH_COMMA_BELOW;
                    }
                    CAPITAL_T_WITH_CEDILLA => {
                        s[i as usize] = CAPITAL_T_WITH_COMMA_BELOW;
                    }
                    SMALL_T_WITH_CEDILLA => {
                        s[i as usize] = SMALL_T_WITH_COMMA_BELOW;
                    }
                    _ => {
                    }
                }
                i += 1;
            }
        }
        len
    }
}
pub mod russian_light {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        len = remove_case(s, len);
        normalize(s, len)
    }
    pub fn normalize(s: &mut [char], mut len: i32) -> i32 {
        if len > 3 {
            match s[(len - 1) as usize] {
                'ь' | 'и' => {
                    return len - 1;
                }
                'н' => {
                    if s[(len - 2) as usize] == 'н' {
                        return len - 1;
                    }
                }
                _ => {}
            }
        }
        len
    }
    fn remove_case(s: &mut [char], mut len: i32) -> i32 {
        if len > 6 && (ends_with(s, len, "иями") || ends_with(s, len, "оями")) {
            return len - 4;
        }
        if len > 5 && (ends_with(s, len, "иям") || ends_with(s, len, "иях") || ends_with(s, len, "оях") || ends_with(s, len, "ями") || ends_with(s, len, "оям") || ends_with(s, len, "оьв") || ends_with(s, len, "ами") || ends_with(s, len, "его") || ends_with(s, len, "ему") || ends_with(s, len, "ери") || ends_with(s, len, "ими") || ends_with(s, len, "ого") || ends_with(s, len, "ому") || ends_with(s, len, "ыми") || ends_with(s, len, "оев")) {
            return len - 3;
        }
        if len > 4 && (ends_with(s, len, "ая") || ends_with(s, len, "яя") || ends_with(s, len, "ях") || ends_with(s, len, "юю") || ends_with(s, len, "ах") || ends_with(s, len, "ею") || ends_with(s, len, "их") || ends_with(s, len, "ия") || ends_with(s, len, "ию") || ends_with(s, len, "ьв") || ends_with(s, len, "ою") || ends_with(s, len, "ую") || ends_with(s, len, "ям") || ends_with(s, len, "ых") || ends_with(s, len, "ея") || ends_with(s, len, "ам") || ends_with(s, len, "ем") || ends_with(s, len, "ей") || ends_with(s, len, "ём") || ends_with(s, len, "ев") || ends_with(s, len, "ий") || ends_with(s, len, "им") || ends_with(s, len, "ое") || ends_with(s, len, "ой") || ends_with(s, len, "ом") || ends_with(s, len, "ов") || ends_with(s, len, "ые") || ends_with(s, len, "ый") || ends_with(s, len, "ым") || ends_with(s, len, "ми")) {
            return len - 2;
        }
        if len > 3 {
            match s[(len - 1) as usize] {
                'а' | 'е' | 'и' | 'о' | 'у' | 'й' | 'ы' | 'я' | 'ь' => {
                    return len - 1;
                }
                _ => {}
            }
        }
        len
    }
}
pub mod swedish_light {
    use super::*;
    pub fn stem(s: &mut [char], mut len: i32) -> i32 {
        if len > 4 && s[(len - 1) as usize] == 's' {
            len -= 1;
        }
        if len > 7 && (ends_with(s, len, "elser") || ends_with(s, len, "heten")) {
            return len - 5;
        }
        if len > 6 && (ends_with(s, len, "arne") || ends_with(s, len, "erna") || ends_with(s, len, "ande") || ends_with(s, len, "else") || ends_with(s, len, "aste") || ends_with(s, len, "orna") || ends_with(s, len, "aren")) {
            return len - 4;
        }
        if len > 5 && (ends_with(s, len, "are") || ends_with(s, len, "ast") || ends_with(s, len, "het")) {
            return len - 3;
        }
        if len > 4 && (ends_with(s, len, "ar") || ends_with(s, len, "er") || ends_with(s, len, "or") || ends_with(s, len, "en") || ends_with(s, len, "at") || ends_with(s, len, "te") || ends_with(s, len, "et")) {
            return len - 2;
        }
        if len > 3 {
            match s[(len - 1) as usize] {
                't' | 'a' | 'e' | 'n' => {
                    return len - 1;
                }
                _ => {}
            }
        }
        len
    }
}

