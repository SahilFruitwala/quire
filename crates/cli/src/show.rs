//! Formatting for people.

/// Round to two decimals, without a `-0`.
pub fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0 + 0.0
}

/// A number with at most two decimals.
pub fn num(v: f64) -> String {
    round2(v).to_string()
}

/// Text from a file, safe to put on one line of a terminal.
pub fn printable(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// `1 page`, `2 pages`.
pub fn count(n: usize, noun: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {noun}{s}")
}
