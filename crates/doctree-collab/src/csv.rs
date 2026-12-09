//! CSV for databases, as `packages/doctree-model/src/csv.ts` reads it:
//! RFC 4180 (as Excel, Google Sheets, Notion and Airtable write it), and the
//! field type a column's values suggest. The two must agree; the tests below
//! use the TypeScript side's cases.

use std::collections::HashSet;

/// Read CSV text into rows of cells. Takes commas, semicolons or tabs,
/// whichever the first line uses most; quoted cells may hold the separator,
/// quotes ("") and line breaks. Blank lines are dropped.
pub fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let src = text.strip_prefix('\u{feff}').unwrap_or(text);
    let sep = guess_separator(src);
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut chars = src.chars().peekable();
    let end_row = |row: &mut Vec<String>, cell: &mut String, rows: &mut Vec<Vec<String>>| {
        row.push(std::mem::take(cell));
        let r = std::mem::take(row);
        if r.len() > 1 || !r[0].is_empty() {
            rows.push(r);
        }
    };
    while let Some(c) = chars.next() {
        if quoted {
            if c != '"' {
                cell.push(c);
            } else if chars.peek() == Some(&'"') {
                cell.push('"');
                chars.next();
            } else {
                quoted = false;
            }
            continue;
        }
        if c == '"' && !started {
            quoted = true;
            started = true;
        } else if c == sep {
            row.push(std::mem::take(&mut cell));
            started = false;
        } else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            end_row(&mut row, &mut cell, &mut rows);
            started = false;
        } else {
            cell.push(c);
            started = true;
        }
    }
    if started || !cell.is_empty() || !row.is_empty() {
        end_row(&mut row, &mut cell, &mut rows);
    }
    rows
}

fn guess_separator(src: &str) -> char {
    let mut best = ',';
    let mut most = 0;
    for sep in [',', ';', '\t'] {
        let mut n = 0;
        let mut quoted = false;
        for c in src.chars() {
            if c == '"' {
                quoted = !quoted;
            } else if !quoted && (c == '\n' || c == '\r') {
                break;
            } else if !quoted && c == sep {
                n += 1;
            }
        }
        if n > most {
            most = n;
            best = sep;
        }
    }
    best
}

fn formula_start(c: Option<char>) -> bool {
    matches!(c, Some('=' | '+' | '-' | '@' | '\t' | '\r'))
}

/// A `'` written before a formula character (so spreadsheets do not run it) is taken off.
pub fn unguard(text: &str) -> &str {
    match text.strip_prefix('\'') {
        Some(rest) if formula_start(rest.chars().next()) => rest,
        _ => text,
    }
}

fn is_plain_number(text: &str) -> bool {
    let t = text.trim();
    let t = t.strip_prefix(['-', '+']).unwrap_or(t);
    let (mantissa, exp) = match t.find(['e', 'E']) {
        Some(i) => (&t[..i], Some(&t[i + 1..])),
        None => (t, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        Some((a, b)) => (digits(a) && (b.is_empty() || digits(b))) || (a.is_empty() && digits(b)),
        None => digits(mantissa),
    };
    let exp_ok = exp.is_none_or(|e| digits(e.strip_prefix(['-', '+']).unwrap_or(e)));
    mantissa_ok && exp_ok
}

/// A number as people write it ("1,234.5", "$ 12", "-3e2"); None if it is not one.
pub fn csv_number(text: &str) -> Option<f64> {
    let t = text.trim();
    let (sign, rest) = match t.strip_prefix(['-', '+']) {
        Some(r) => (&t[..1], r),
        None => ("", t),
    };
    let rest = rest
        .strip_prefix(['$', '€', '£', '¥', '₹'])
        .map(|r| r.strip_prefix(char::is_whitespace).unwrap_or(r))
        .unwrap_or(rest);
    let cleaned: String = format!("{sign}{rest}")
        .chars()
        .filter(|c| !matches!(c, ',' | '_') && !c.is_whitespace())
        .collect();
    if is_plain_number(&cleaned) {
        cleaned.parse().ok()
    } else {
        None
    }
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

fn month_of(word: &str) -> Option<u32> {
    let w = word.trim_end_matches('.').to_lowercase();
    if w.len() < 3 {
        return None;
    }
    let i = MONTHS.iter().position(|m| w.starts_with(m))?;
    // "march", "mar" and "sept" are fine; "marble" is not.
    let full = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ][i];
    (full.starts_with(&w) || w == "sept").then_some(i as u32 + 1)
}

fn day_ok(y: i32, m: u32, d: u32) -> bool {
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&d)
}

/// A day (YYYY-MM-DD) from an ISO date or time, 2026/12/09, or a date in words
/// ("Dec 9, 2026", "9 December 2026", "December 9, 2026 3:00 PM"); None otherwise.
/// Dates like 01/02/2026 are not guessed: which is the day?
pub fn csv_date(text: &str) -> Option<String> {
    let t = text.trim();
    let b = t.as_bytes();
    // ISO: 4 digits, - or /, 1-2 digits, - or /, 1-2 digits, then end, T or space.
    if b.len() >= 8 && b[..4].iter().all(u8::is_ascii_digit) && matches!(b[4], b'-' | b'/') {
        let rest = &t[5..];
        let (m, rest) = rest.split_at(rest.find(['-', '/'])?);
        let rest = &rest[1..];
        let end = rest.find(['T', ' ']).unwrap_or(rest.len());
        let d = &rest[..end];
        let num = |s: &str| {
            (!s.is_empty() && s.len() <= 2 && s.bytes().all(|c| c.is_ascii_digit()))
                .then(|| s.parse::<u32>().ok())
                .flatten()
        };
        let (y, m, d) = (t[..4].parse::<i32>().ok()?, num(m)?, num(d)?);
        return (1..=12)
            .contains(&m)
            .then_some(())
            .filter(|_| (1..=31).contains(&d))
            .map(|_| format!("{y}-{m:02}-{d:02}"));
    }
    // Words: a month name, a day and a four-digit year, in either order.
    let words: Vec<&str> = t
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .collect();
    let (mut year, mut month, mut day) = (None, None, None);
    for w in words.iter().take(4) {
        if let Some(m) = month_of(w) {
            month.get_or_insert(m);
        } else if w.len() == 4 && w.bytes().all(|c| c.is_ascii_digit()) {
            year.get_or_insert(w.parse::<i32>().ok()?);
        } else {
            let digits = w.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            if !digits.is_empty() && digits.len() <= 2 && digits.bytes().all(|c| c.is_ascii_digit())
            {
                day.get_or_insert(digits.parse::<u32>().ok()?);
            }
        }
    }
    let (y, m, d) = (year?, month?, day?);
    day_ok(y, m, d).then(|| format!("{y}-{m:02}-{d:02}"))
}

fn is_url(t: &str) -> bool {
    let lower = t.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && t.len() > 8
        && !t.chars().any(char::is_whitespace)
}

/// Items of a comma-separated list, trimmed, empty ones dropped.
pub fn split_list(t: &str) -> Vec<String> {
    t.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

const BOOL_WORDS: [&str; 6] = ["yes", "no", "true", "false", "checked", "unchecked"];
const TRUE_WORDS: [&str; 9] = ["yes", "y", "true", "1", "x", "checked", "✓", "✔", "on"];

/// A checkbox's value from text.
pub fn csv_bool(text: &str) -> bool {
    TRUE_WORDS.contains(&text.trim().to_lowercase().as_str())
}

/// The most fitting field type for a column, from its values: text, checkbox,
/// number, date, url, select or multiSelect.
pub fn infer_field_type<S: AsRef<str>>(values: &[S]) -> &'static str {
    let vals: Vec<&str> = values
        .iter()
        .map(|v| unguard(v.as_ref()).trim())
        .filter(|v| !v.is_empty())
        .collect();
    if vals.is_empty() {
        return "text";
    }
    if vals
        .iter()
        .all(|v| BOOL_WORDS.contains(&v.to_lowercase().as_str()))
    {
        return "checkbox";
    }
    if vals.iter().all(|v| csv_number(v).is_some()) {
        return "number";
    }
    if vals.iter().all(|v| csv_date(v).is_some()) {
        return "date";
    }
    if vals.iter().all(|v| is_url(v)) {
        return "url";
    }
    // A few short values, each used again and again: choices.
    let few_repeated = |items: &[String]| {
        let distinct: HashSet<String> = items.iter().map(|s| s.to_lowercase()).collect();
        distinct.len() <= 20
            && items.len() >= 2 * distinct.len()
            && items
                .iter()
                .all(|s| s.chars().count() <= 50 && !s.contains('\n'))
    };
    if vals.iter().any(|v| v.contains(',')) {
        let items: Vec<String> = vals.iter().flat_map(|v| split_list(v)).collect();
        if few_repeated(&items) {
            return "multiSelect";
        }
    }
    let whole: Vec<String> = vals.iter().map(|v| (*v).to_owned()).collect();
    if few_repeated(&whole) {
        return "select";
    }
    "text"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_quotes_separators_and_line_breaks() {
        let rows = parse_csv(
            "\u{feff}Name,Notes\r\n\"Lamp, big\",\"say \"\"hi\"\"\nthen go\"\r\n\r\nDesk,\n",
        );
        assert_eq!(
            rows,
            vec![
                vec!["Name", "Notes"],
                vec!["Lamp, big", "say \"hi\"\nthen go"],
                vec!["Desk", ""],
            ]
        );
        assert_eq!(parse_csv("a;b\n1;2"), vec![vec!["a", "b"], vec!["1", "2"]]);
        assert_eq!(
            parse_csv("a\tb\n1\t2"),
            vec![vec!["a", "b"], vec!["1", "2"]]
        );
    }

    #[test]
    fn reads_numbers_and_dates_as_people_write_them() {
        assert_eq!(csv_number("1,234.5"), Some(1234.5));
        assert_eq!(csv_number("$ 12"), Some(12.0));
        assert_eq!(csv_number("-3e2"), Some(-300.0));
        assert_eq!(csv_number("-$5"), Some(-5.0));
        assert_eq!(csv_number(".5"), Some(0.5));
        assert_eq!(csv_number("12 apples"), None);
        assert_eq!(csv_number(""), None);
        assert_eq!(csv_date("2026-12-09"), Some("2026-12-09".into()));
        assert_eq!(csv_date("2026/1/9 10:00"), Some("2026-01-09".into()));
        assert_eq!(csv_date("2026-13-01"), None);
        assert_eq!(csv_date("December 9, 2026"), Some("2026-12-09".into()));
        assert_eq!(csv_date("Dec 9, 2026 3:00 PM"), Some("2026-12-09".into()));
        assert_eq!(csv_date("9 Sept 2026"), Some("2026-09-09".into()));
        assert_eq!(csv_date("February 30, 2026"), None);
        assert_eq!(csv_date("01/02/2026"), None);
        assert_eq!(csv_date("Marble 9, 2026"), None);
    }

    #[test]
    fn infers_field_types() {
        assert_eq!(infer_field_type(&["Yes", "no", ""]), "checkbox");
        assert_eq!(infer_field_type(&["1", "2.5", "$3"]), "number");
        assert_eq!(infer_field_type(&["2026-01-02", "March 3, 2026"]), "date");
        assert_eq!(
            infer_field_type(&["https://a.com", "http://b.org/x"]),
            "url"
        );
        assert_eq!(
            infer_field_type(&["Open", "Done", "open", "Done"]),
            "select"
        );
        assert_eq!(infer_field_type(&["a, b", "b", "a", "a, b"]), "multiSelect");
        assert_eq!(infer_field_type(&["one", "two"]), "text");
        assert_eq!(infer_field_type::<&str>(&[]), "text");
        assert_eq!(unguard("'=SUM(A1)"), "=SUM(A1)");
        assert_eq!(unguard("'quoted"), "'quoted");
    }
}
