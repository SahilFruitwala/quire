//! Text, lengths and link targets as WordprocessingML takes them.

use std::fmt::Write as _;

pub(super) const DECLARATION: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

/// Word's largest length in twips, 22 inches.
const MAX_TWIPS: i64 = 31_680;
/// The same in EMU.
const MAX_EMU: i64 = 20_116_800;

/// Whether XML 1.0 can hold the character (section 2.2, `Char`).
pub(super) fn allowed(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' '..='\u{FFFD}' | '\u{10000}'..)
}

fn escape(out: &mut String, text: &str, in_attribute: bool) {
    for c in text.chars().filter(|&c| allowed(c)) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            // A reader would turn these into spaces or line feeds.
            '\t' if in_attribute => out.push_str("&#9;"),
            '\n' if in_attribute => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
}

/// Append `text` as the content of an element.
pub(super) fn text(out: &mut String, text: &str) {
    escape(out, text, false);
}

/// `value` as the content of an attribute.
pub(super) fn attr(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    escape(&mut out, value, true);
    out
}

/// `points` in units of `1 / per` point, kept in `low..=high`; a number that
/// is none counts as 0.
#[allow(clippy::arithmetic_side_effects)] // f64 only
fn scaled(points: f64, per: f64, low: i64, high: i64) -> i64 {
    let v = if points.is_finite() {
        (points * per).round()
    } else {
        0.0
    };
    // The cast saturates.
    (v as i64).clamp(low, high)
}

/// A length that may be negative, such as an indent, in twips.
pub(super) fn twips(points: f64) -> i64 {
    scaled(points, 20.0, -MAX_TWIPS, MAX_TWIPS)
}

/// A length that can't be negative, in twips.
pub(super) fn length(points: f64) -> i64 {
    scaled(points, 20.0, 0, MAX_TWIPS)
}

/// A side of a page, 0.1 to 22 inches, in twips.
pub(super) fn side(points: f64) -> i64 {
    scaled(points, 20.0, 144, MAX_TWIPS)
}

/// A font size, 1 to 1638 points, in half-points.
pub(super) fn half_points(points: f64) -> i64 {
    scaled(points, 2.0, 2, 3276)
}

/// A position in English Metric Units.
pub(super) fn emu(points: f64) -> i64 {
    scaled(points, 12_700.0, -MAX_EMU, MAX_EMU)
}

/// The size of a drawing in EMU, never nothing.
pub(super) fn extent(points: f64) -> i64 {
    scaled(points, 12_700.0, 1, MAX_EMU)
}

/// A border's width in eighths of a point.
pub(super) fn eighths(points: f64) -> i64 {
    scaled(points, 8.0, 2, 96)
}

/// A turn clockwise in 60,000ths of a degree, under a full one.
#[allow(clippy::arithmetic_side_effects)] // f64 and a remainder
pub(super) fn angle(degrees: f64) -> i64 {
    let turn = if degrees.is_finite() {
        degrees.rem_euclid(360.0)
    } else {
        0.0
    };
    scaled(turn, 60_000.0, 0, 21_600_000) % 21_600_000
}

/// `0xRRGGBB` as six hexadecimal digits.
pub(super) fn colour(colour: u32) -> String {
    format!("{:06X}", colour & 0x00FF_FFFF)
}

/// Whether Word can read the host and port of a web address; it calls a file
/// corrupt over one it can't.
fn authority(text: &str) -> bool {
    let (user, host_port) = text.rsplit_once('@').unwrap_or(("", text));
    // What RFC 3986 lets a user name hold (section 3.2.1), `%` aside.
    let plain = |c: char| c.is_ascii_alphanumeric() || "-._~!$&'()*+,;=:".contains(c);
    if !user.chars().all(plain) {
        return false;
    }
    let (host, port) = match host_port.strip_prefix('[') {
        Some(rest) => {
            let Some((address, port)) = rest.split_once(']') else {
                return false;
            };
            let hex = |c: char| c.is_ascii_hexdigit() || c == ':' || c == '.';
            if address.is_empty() || !address.chars().all(hex) {
                return false;
            }
            (None, port.strip_prefix(':').unwrap_or(port))
        }
        None => {
            let (host, port) = host_port.split_once(':').unwrap_or((host_port, ""));
            (Some(host), port)
        }
    };
    let letter = |c: char| c.is_alphanumeric() || matches!(c, '-' | '.' | '_');
    // No label between dots is empty; one dot may end the name.
    let named = |h: &str| {
        let h = h.strip_suffix('.').unwrap_or(h);
        h.chars().all(letter) && h.split('.').all(|label| !label.is_empty())
    };
    host.is_none_or(named) && (port.is_empty() || port.parse::<u16>().is_ok())
}

/// The target of an external relationship: an `http`, `https` or `mailto`
/// address with what a URI can't hold (RFC 3986) written as `%XX`. `None`
/// for anything else, which stays plain text.
pub(super) fn web_target(uri: &str) -> Option<String> {
    let uri = uri.trim();
    if !crate::markdown::web_or_mail(uri) || uri.len() > 4000 {
        return None;
    }
    let (scheme, rest) = uri.split_once(':')?;
    let (mut out, rest) = if scheme.eq_ignore_ascii_case("mailto") {
        if rest.is_empty() {
            return None;
        }
        (format!("{scheme}:"), rest)
    } else {
        let after = rest.strip_prefix("//")?;
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let (host, path) = after.split_at_checked(end)?;
        if !authority(host) {
            return None;
        }
        // Letters of other scripts stay as they are in a host.
        (format!("{scheme}://{host}"), path)
    };
    let mut fragment = false;
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        let next = chars.as_str().as_bytes();
        let keep = match c {
            '%' => {
                next.first().is_some_and(u8::is_ascii_hexdigit)
                    && next.get(1).is_some_and(u8::is_ascii_hexdigit)
            }
            '#' => !std::mem::replace(&mut fragment, true),
            '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '|' | '}' => false,
            _ => c.is_ascii_graphic(),
        };
        if keep {
            out.push(c);
        } else {
            for byte in c.encode_utf8(&mut [0; 4]).bytes() {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    Some(out)
}
