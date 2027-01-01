//! Pure text logic ported from the Python version's textlogic.py:
//! encoding detection, smart reflow, natural sort (incl. Chinese
//! chapter numerals). No platform dependencies; unit-tested.


// ------------------------------------------------------------ natural sort
fn cn_digit(ch: char) -> Option<i64> {
    Some(match ch {
        '零' | '〇' => 0,
        '一' => 1,
        '二' | '两' => 2,
        '三' => 3,
        '四' => 4,
        '五' => 5,
        '六' => 6,
        '七' => 7,
        '八' => 8,
        '九' => 9,
        _ => return None,
    })
}

fn cn_unit(ch: char) -> Option<i64> {
    Some(match ch {
        '十' => 10,
        '百' => 100,
        '千' => 1000,
        _ => return None,
    })
}

fn cn_to_int(s: &[char]) -> i64 {
    let (mut total, mut num) = (0i64, 0i64);
    for &ch in s {
        if let Some(d) = cn_digit(ch) {
            num = d;
        } else if let Some(u) = cn_unit(ch) {
            total += if num == 0 { 1 } else { num } * u;
            num = 0;
        }
    }
    total + num
}

/// Replace 第十二章-style numerals with digits, like the Python version.
fn normalize_cn_numerals(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '第' {
            let mut j = i + 1;
            while j < chars.len() && (cn_digit(chars[j]).is_some() || cn_unit(chars[j]).is_some()) {
                j += 1;
            }
            if j > i + 1 {
                out.push('第');
                out.push_str(&cn_to_int(&chars[i + 1..j]).to_string());
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Num(u64),
    Text(String),
}

fn natural_parts(name: &str) -> Vec<Part> {
    let norm = normalize_cn_numerals(name);
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut cur_num: Option<u64> = None;
    for ch in norm.chars() {
        if let Some(d) = ch.to_digit(10) {
            if cur_num.is_none() {
                parts.push(Part::Text(cur.to_lowercase()));
                cur.clear();
                cur_num = Some(0);
            }
            let n = cur_num.unwrap();
            cur_num = Some(n.saturating_mul(10).saturating_add(d as u64));
        } else {
            if let Some(n) = cur_num.take() {
                parts.push(Part::Num(n));
            }
            cur.push(ch);
        }
    }
    if let Some(n) = cur_num {
        parts.push(Part::Num(n));
        parts.push(Part::Text(String::new()));
    } else {
        parts.push(Part::Text(cur.to_lowercase()));
    }
    parts
}

/// Precomputed sort key: build it once per name, not per comparison.
pub type NaturalKey = Vec<Part>;

pub fn natural_key(name: &str) -> NaturalKey {
    natural_parts(name)
}

#[cfg(test)]
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    natural_key(a).cmp(&natural_key(b))
}

// ------------------------------------------------------------ encoding
const COMMON: &str = "的一是不了人我在有他这中大来上国个到说们为子和你地出道也时年得就那要下以生会自着去之过家学对可她里后小么心多天而能好都然没日于起还发成事只作当想看文无开手十用主行方又如前所本见经头面公同三已老从动两长知民样现分将外但身些与高意进把法此实回二理美点月明其种声全工话儿者向情部正名定女问力机给等几很业最间新什這來國個說們為時會著過學對裡後麼無開見經頭動兩長樣現將與進實點種聲話兒幾業間";

fn bad_ratio(s: &str) -> f64 {
    let sample: Vec<char> = s.chars().take(200_000).collect();
    if sample.is_empty() {
        return 0.0;
    }
    let bad = sample
        .iter()
        .filter(|&&ch| {
            let o = ch as u32;
            o == 0xFFFD
                || (0xE000..=0xF8FF).contains(&o)
                || (0x3400..=0x4DBF).contains(&o)
                || o >= 0x20000
                || (o < 32 && !matches!(ch, '\r' | '\n' | '\t' | '\u{0c}'))
        })
        .count();
    bad as f64 / sample.len() as f64
}

fn cn_ratio(s: &str) -> f64 {
    let nonascii: Vec<char> = s.chars().take(50_000).filter(|&c| (c as u32) > 0x2E7F).collect();
    if nonascii.is_empty() {
        return 0.0;
    }
    let hit = nonascii.iter().filter(|c| COMMON.contains(**c)).count();
    hit as f64 / nonascii.len() as f64
}

fn decode_strict(enc: &'static encoding_rs::Encoding, raw: &[u8]) -> Option<String> {
    enc.decode_without_bom_handling_and_without_replacement(raw)
        .map(|c| c.into_owned())
}

fn decode_lossy(enc: &'static encoding_rs::Encoding, raw: &[u8]) -> String {
    enc.decode_without_bom_handling(raw).0.into_owned()
}

/// Returns (text, encoding name). Port of decode_bytes in textlogic.py.
/// `forced` is "auto" or an encoding label like "gb18030" / "utf-16".
pub fn decode_bytes(raw: &[u8], forced: &str) -> (String, String) {
    if !forced.is_empty() && forced != "auto" {
        if forced == "utf-16" || forced == "utf-16le" || forced == "utf-16be" {
            return (decode_utf16(raw, forced.ends_with("be")), forced.to_string());
        }
        if let Some(enc) = encoding_rs::Encoding::for_label(forced.as_bytes()) {
            let text = decode_lossy(enc, raw);
            let text = text.strip_prefix('\u{feff}').map(|s| s.to_string()).unwrap_or(text);
            return (text, forced.to_string());
        }
    }
    if raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return (String::from_utf8_lossy(&raw[3..]).into_owned(), "UTF-8 (BOM)".into());
    }
    if raw.starts_with(&[0xFF, 0xFE]) || raw.starts_with(&[0xFE, 0xFF]) {
        return (decode_utf16(raw, raw[0] == 0xFE), "UTF-16".into());
    }
    if let Ok(s) = std::str::from_utf8(raw) {
        return (s.to_string(), "UTF-8".into());
    }
    let head = &raw[..raw.len().min(4096)];
    if !head.is_empty() && head.iter().filter(|&&b| b == 0).count() > head.len() / 4 {
        let odd_zeros = head.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
        let even_zeros = head.iter().step_by(2).filter(|&&b| b == 0).count();
        return (decode_utf16(raw, even_zeros > odd_zeros), "UTF-16".into());
    }
    let candidates: [(&'static encoding_rs::Encoding, &str); 4] = [
        (encoding_rs::GB18030, "GB18030"),
        (encoding_rs::BIG5, "Big5"),
        (encoding_rs::SHIFT_JIS, "Shift-JIS"),
        (encoding_rs::EUC_KR, "EUC-KR"),
    ];
    let mut decoded: Vec<Option<String>> =
        candidates.iter().map(|(enc, _)| decode_strict(enc, raw)).collect();
    if decoded.iter().all(|d| d.is_none()) {
        return (decode_lossy(encoding_rs::GB18030, raw), "GB18030 (容错)".into());
    }
    // 1) Chinese: common-char hit rate separates GB18030 from Big5.
    let cn: Vec<(usize, f64)> = [0usize, 1]
        .into_iter()
        .filter_map(|i| decoded[i].as_ref().map(|s| (i, cn_ratio(s))))
        .collect();
    if !cn.is_empty() {
        let (best_i, best_r) = cn
            .into_iter()
            .max_by(|a, b| {
                let ka = ((a.1 * 1000.0).round() as i64, a.0 == 0);
                let kb = ((b.1 * 1000.0).round() as i64, b.0 == 0);
                ka.cmp(&kb)
            })
            .unwrap();
        if best_r >= 0.06 {
            return (decoded[best_i].take().unwrap(), candidates[best_i].1.into());
        }
    }
    // 2) Japanese kana ratio; 3) Korean hangul ratio.
    if let Some(s) = &decoded[2] {
        let smp: Vec<char> = s.chars().take(50_000).collect();
        let kana = smp.iter().filter(|&&c| ('\u{3040}'..='\u{30ff}').contains(&c)).count();
        if kana as f64 > smp.len() as f64 * 0.03 {
            return (decoded[2].take().unwrap(), "Shift-JIS".into());
        }
    }
    if let Some(s) = &decoded[3] {
        let smp: Vec<char> = s.chars().take(50_000).collect();
        let hangul = smp.iter().filter(|&&c| ('\u{ac00}'..='\u{d7af}').contains(&c)).count();
        if hangul as f64 > smp.len() as f64 * 0.1 {
            return (decoded[3].take().unwrap(), "EUC-KR".into());
        }
    }
    // 4) Least mojibake-looking candidate wins.
    let mut best: Option<(usize, f64)> = None;
    for (i, d) in decoded.iter().enumerate() {
        if let Some(s) = d {
            let r = bad_ratio(s);
            if best.map(|(_, br)| r < br).unwrap_or(true) {
                best = Some((i, r));
            }
        }
    }
    let i = best.unwrap().0;
    (decoded[i].take().unwrap(), candidates[i].1.into())
}

fn decode_utf16(raw: &[u8], big_endian: bool) -> String {
    let mut units: Vec<u16> = Vec::with_capacity(raw.len() / 2);
    let mut i = 0;
    // Skip BOM.
    if raw.len() >= 2 && ((raw[0] == 0xFF && raw[1] == 0xFE) || (raw[0] == 0xFE && raw[1] == 0xFF)) {
        i = 2;
    }
    while i + 1 < raw.len() {
        units.push(if big_endian {
            u16::from_be_bytes([raw[i], raw[i + 1]])
        } else {
            u16::from_le_bytes([raw[i], raw[i + 1]])
        });
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

pub fn split_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect()
}

// ------------------------------------------------------------ smart reflow
fn is_terminal(ch: char) -> bool {
    matches!(
        ch,
        '。' | '！' | '？' | '…' | '”' | '」' | '』' | '）' | ')' | '!' | '?' | '：' | ':'
            | '；' | ';' | '"' | '\'' | '.' | '~' | '—'
    )
}

fn is_heading(t: &str) -> bool {
    let t = t.trim();
    if t.chars().count() > 40 {
        return false;
    }
    for kw in ["序章", "序言", "楔子", "引子", "尾声", "后记", "番外", "正文", "目录"] {
        if t.starts_with(kw) {
            return true;
        }
    }
    let lower = t.to_lowercase();
    if let Some(rest) = lower.strip_prefix("chapter") {
        let rest = rest.trim_start();
        if rest.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false) {
            return true;
        }
    }
    // 第<数字><章节回卷集部篇话>
    let chars: Vec<char> = t.chars().collect();
    if chars.first() == Some(&'第') {
        let mut j = 1;
        while j < chars.len()
            && (chars[j].is_ascii_digit() || cn_digit(chars[j]).is_some() || cn_unit(chars[j]).is_some())
        {
            j += 1;
        }
        if j > 1 && j < chars.len() && "章节回卷集部篇话".contains(chars[j]) {
            return true;
        }
    }
    false
}

fn has_indent(s: &str) -> bool {
    s.starts_with('\u{3000}') || s.starts_with("  ") || s.starts_with("\t\t") || s.starts_with(" \t")
}

/// Merge hard-wrapped lines into natural paragraphs (port of smart_reflow).
pub fn smart_reflow(lines: &[String]) -> Vec<String> {
    let nonblank: Vec<&String> = lines.iter().filter(|l| !l.trim().is_empty()).collect();
    if nonblank.is_empty() {
        return lines.to_vec();
    }
    let mut lens: Vec<usize> = nonblank.iter().map(|l| l.trim().chars().count()).collect();
    lens.sort_unstable();
    let wrap_w = lens[((lens.len() as f64 * 0.9) as usize).min(lens.len() - 1)] as f64;
    let indent_mode =
        nonblank.iter().filter(|l| has_indent(l)).count() as f64 / nonblank.len() as f64 > 0.3;
    // Few blank lines: they are paragraph breaks. Many: alternate-line layout.
    let blank_breaks = ((lines.len() - nonblank.len()) as f64 / lines.len() as f64) < 0.3;

    let mut out: Vec<String> = Vec::new();
    let mut cur: Option<String> = None;
    let mut last_len = 0usize;
    for raw in lines {
        if raw.trim().is_empty() {
            if blank_breaks {
                if let Some(c) = cur.take() {
                    out.push(c);
                }
                if out.last().map(|s| !s.is_empty()).unwrap_or(false) {
                    out.push(String::new());
                }
            }
            continue;
        }
        let s = raw.trim_end();
        let st = s.trim();
        let Some(cur_s) = cur.as_mut() else {
            cur = Some(s.to_string());
            last_len = st.chars().count();
            continue;
        };
        let brk = if indent_mode && has_indent(s) {
            true
        } else if is_heading(cur_s) || is_heading(st) {
            true
        } else if (last_len as f64) < wrap_w * 0.72 {
            true
        } else {
            !indent_mode && cur_s.chars().last().map(is_terminal).unwrap_or(false)
        };
        if brk {
            out.push(cur.take().unwrap());
            cur = Some(s.to_string());
        } else {
            let a = cur_s.chars().last().unwrap_or(' ');
            let b = st.chars().next().unwrap_or(' ');
            if a.is_ascii_alphanumeric() && b.is_ascii_alphanumeric() {
                cur_s.push(' ');
            }
            cur_s.push_str(st);
        }
        last_len = st.chars().count();
    }
    if let Some(c) = cur {
        out.push(c);
    }
    while out.last().map(|s| s.is_empty()).unwrap_or(false) {
        out.pop();
    }
    out
}

// ------------------------------------------------------------ search helpers
/// Case-insensitive (ASCII) substring search returning char ranges.
/// Chinese terms match exactly; ASCII letters fold case like the
/// Python version's re.IGNORECASE for the common cases.
pub fn find_ranges(line: &str, terms: &[String]) -> Vec<(usize, usize)> {
    let line_chars: Vec<char> = line.chars().collect();
    let mut ranges = Vec::new();
    for term in terms {
        let t: Vec<char> = term.chars().collect();
        if t.is_empty() || t.len() > line_chars.len() {
            continue;
        }
        let mut i = 0;
        while i + t.len() <= line_chars.len() {
            let hit = (0..t.len()).all(|k| {
                let (a, b) = (line_chars[i + k], t[k]);
                a == b || (a.is_ascii() && b.is_ascii() && a.eq_ignore_ascii_case(&b))
            });
            if hit {
                ranges.push((i, i + t.len()));
                i += t.len();
            } else {
                i += 1;
            }
        }
    }
    ranges.sort_unstable();
    // Merge overlaps (longest term first wins in Python via alternation;
    // merging is visually equivalent for highlight rects).
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for r in ranges {
        if let Some(last) = merged.last_mut() {
            if r.0 < last.1 {
                last.1 = last.1.max(r.1);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

pub fn line_matches(line: &str, terms: &[String]) -> bool {
    // Allocation-free: UTF-8 is self-synchronising, so a byte window
    // with ASCII case folding matches exactly what find_ranges does.
    terms.iter().filter(|t| !t.is_empty()).any(|t| {
        if t.bytes().any(|b| b.is_ascii_alphabetic()) {
            line.as_bytes().windows(t.len()).any(|w| w.eq_ignore_ascii_case(t.as_bytes()))
        } else {
            line.contains(t.as_str())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_matches_agrees_with_ranges() {
        let lines = ["", "灯火 Hello", "ABC中文abc", "é É", "第1章"];
        let terms = ["灯", "hello", "HELLO", "c中", "É", "é", "1章", "无", "abcd"];
        for l in lines {
            for t in terms {
                let t = vec![t.to_string()];
                assert_eq!(line_matches(l, &t), !find_ranges(l, &t).is_empty(), "{l} {t:?}");
            }
        }
    }

    #[test]
    fn natural_chinese_chapters() {
        let mut v = vec!["第十二章.txt", "第2章.txt", "第1章.txt", "第10章.txt"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["第1章.txt", "第2章.txt", "第10章.txt", "第十二章.txt"]);
    }

    #[test]
    fn decode_gb_and_utf8() {
        let (t, e) = decode_bytes("第一章 山雨欲来，他站在廊下。".as_bytes(), "auto");
        assert_eq!(e, "UTF-8");
        assert!(t.contains("山雨"));
        let gb = encoding_rs::GB18030.encode("第一章 山雨欲来，他站在廊下想着明天的路。").0;
        let (t, e) = decode_bytes(&gb, "auto");
        assert_eq!(e, "GB18030");
        assert!(t.contains("山雨"));
    }

    #[test]
    fn reflow_merges_hard_wrap() {
        let lines: Vec<String> = vec![
            "　　风从山口吹进来，带着潮湿的".into(),
            "泥土气息，远处的灯火一明一暗。".into(),
            "　　她站在廊下。".into(),
        ];
        let out = smart_reflow(&lines);
        assert_eq!(out.len(), 2);
        assert!(out[0].contains("潮湿的泥土"));
    }

    #[test]
    fn find_ranges_case_insensitive() {
        assert_eq!(find_ranges("Hello hello 灯火", &["hello".into(), "灯火".into()]),
                   vec![(0, 5), (6, 11), (12, 14)]);
    }
}
