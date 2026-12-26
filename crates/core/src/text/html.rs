//! A page's text as HTML (#127).
//!
//! One `<div class="page">` sized like the displayed page. Each block is a
//! `<div>` placed at its box, each line a `<p>` inside it placed at the
//! line's box, and each span (one font, size and colour) a `<span>` with
//! its font family, size, weight, style and colour. Text is escaped;
//! nothing else from the PDF reaches the markup. Positions and sizes are
//! in points, so the page reads like the PDF at 100% and reflows nothing.

use std::fmt::Write;

use super::{TextPage, json_num, spans};

/// `&`, `<`, `>` and `"` escaped.
pub(crate) fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

/// `left:Xpt;top:Ypt;width:Wpt;height:Hpt` for a box, relative to `origin`.
fn place(out: &mut String, r: &crate::content::Rect, origin: (f64, f64)) {
    out.push_str("left:");
    json_num(out, r.x0 - origin.0);
    out.push_str("pt;top:");
    json_num(out, r.y0 - origin.1);
    out.push_str("pt;width:");
    json_num(out, r.x1 - r.x0);
    out.push_str("pt;height:");
    json_num(out, r.y1 - r.y0);
    out.push_str("pt");
}

impl TextPage {
    /// The page as an HTML fragment; see [`crate::text::html`].
    pub fn to_html(&self) -> String {
        let mut out = String::new();
        out.push_str("<div class=\"page\" style=\"position:relative;width:");
        json_num(&mut out, self.width);
        out.push_str("pt;height:");
        json_num(&mut out, self.height);
        out.push_str("pt\">\n");
        for b in &self.blocks {
            out.push_str("<div class=\"block\" style=\"position:absolute;");
            place(&mut out, &b.bbox, (0.0, 0.0));
            out.push_str("\">\n");
            for l in &b.lines {
                out.push_str("<p style=\"position:absolute;margin:0;white-space:pre;");
                place(&mut out, &l.bbox, (b.bbox.x0, b.bbox.y0));
                out.push_str("\">");
                for span in spans(&l.chars) {
                    let Some(first) = span.first() else { continue };
                    let font = self.fonts.get(first.font);
                    let st = font.map(|f| f.style).unwrap_or_default();
                    out.push_str("<span style=\"font-family:");
                    if let Some(f) = font.filter(|f| !f.name.is_empty()) {
                        out.push('\'');
                        // Quotes and backslashes can't close the name.
                        let name: String = f
                            .name
                            .chars()
                            .filter(|c| !matches!(c, '\'' | '\\' | '"' | ';' | '<' | '>' | '&'))
                            .collect();
                        out.push_str(&name);
                        out.push_str("',");
                    }
                    out.push_str(if st.mono {
                        "monospace"
                    } else if st.serif {
                        "serif"
                    } else {
                        "sans-serif"
                    });
                    out.push_str(";font-size:");
                    json_num(&mut out, first.size);
                    out.push_str("pt");
                    if st.bold {
                        out.push_str(";font-weight:bold");
                    }
                    if st.italic {
                        out.push_str(";font-style:italic");
                    }
                    let _ = write!(out, ";color:#{:06x}\">", first.colour & 0xFF_FFFF);
                    escape(&mut out, &span.iter().map(|c| c.c).collect::<String>());
                    out.push_str("</span>");
                }
                out.push_str("</p>\n");
            }
            out.push_str("</div>\n");
        }
        out.push_str("</div>\n");
        out
    }
}
