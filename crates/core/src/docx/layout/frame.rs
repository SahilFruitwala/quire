//! The frame a page is analysed in: turned by quarters so that its text
//! reads upright, and scaled to fit the largest page Word takes. Everything
//! read from the page is moved into it; regions to draw are moved back.

use crate::content::{Matrix, concat};
use crate::tables::Rule;
use crate::text::TextPage;

use super::super::drawing::Drawing;

/// Word's largest page side, 22 inches.
pub(super) const MAX_SIDE: f64 = 1584.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Frame {
    /// Quarter turns clockwise.
    pub quarters: u8,
    pub scale: f64,
    /// The page as given.
    pub width: f64,
    pub height: f64,
}

#[allow(clippy::arithmetic_side_effects)] // f64 only
impl Frame {
    pub fn new(width: f64, height: f64, quarters: u8) -> Frame {
        let width = if width.is_finite() {
            width.clamp(1.0, 1e6)
        } else {
            612.0
        };
        let height = if height.is_finite() {
            height.clamp(1.0, 1e6)
        } else {
            792.0
        };
        Frame {
            quarters: quarters % 4,
            scale: (MAX_SIDE / width.max(height)).min(1.0),
            width,
            height,
        }
    }

    /// The page's size in the frame.
    pub fn size(&self) -> (f64, f64) {
        let (w, h) = (self.width * self.scale, self.height * self.scale);
        if self.quarters % 2 == 1 {
            (h, w)
        } else {
            (w, h)
        }
    }

    pub fn is_identity(&self) -> bool {
        self.quarters == 0 && self.scale == 1.0
    }

    fn matrix(&self) -> Matrix {
        let s = self.scale;
        let (w, h) = (self.width, self.height);
        match self.quarters {
            1 => [0.0, s, -s, 0.0, h * s, 0.0],
            2 => [-s, 0.0, 0.0, -s, w * s, h * s],
            3 => [0.0, -s, s, 0.0, 0.0, w * s],
            _ => [s, 0.0, 0.0, s, 0.0, 0.0],
        }
    }

    pub fn point(&self, x: f64, y: f64) -> (f64, f64) {
        crate::content::transform(&self.matrix(), x, y)
    }

    /// A direction, turned.
    pub fn direction(&self, (x, y): (f64, f64)) -> (f64, f64) {
        match self.quarters {
            1 => (-y, x),
            2 => (-x, -y),
            3 => (y, -x),
            _ => (x, y),
        }
    }

    pub fn rect(&self, r: [f64; 4]) -> [f64; 4] {
        let (ax, ay) = self.point(r[0], r[1]);
        let (bx, by) = self.point(r[2], r[3]);
        [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)]
    }

    /// A rectangle of the frame, on the page as given.
    pub fn back(&self, r: [f64; 4]) -> [f64; 4] {
        let s = self.scale;
        let (w, h) = (self.width * s, self.height * s);
        let point = |x: f64, y: f64| match self.quarters {
            1 => (y / s, (h - x) / s),
            2 => ((w - x) / s, (h - y) / s),
            3 => ((w - y) / s, x / s),
            _ => (x / s, y / s),
        };
        let (ax, ay) = point(r[0], r[1]);
        let (bx, by) = point(r[2], r[3]);
        [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)]
    }

    pub fn text(&self, text: &mut TextPage) {
        if self.is_identity() {
            return;
        }
        let (width, height) = self.size();
        text.width = width;
        text.height = height;
        for block in &mut text.blocks {
            for line in &mut block.lines {
                line.dir = self.direction(line.dir);
                for c in &mut line.chars {
                    c.origin = self.point(c.origin.0, c.origin.1);
                    c.quad = c.quad.map(|(x, y)| self.point(x, y));
                    c.size *= self.scale;
                }
            }
        }
    }

    pub fn drawing(&self, d: &mut Drawing) {
        if self.is_identity() {
            return;
        }
        let s = self.scale;
        for shape in &mut d.shapes {
            shape.bbox = self.rect(shape.bbox);
            if let Some((_, width)) = &mut shape.stroke {
                *width *= s;
            }
        }
        for line in &mut d.strokes {
            let ends = if line.horizontal {
                [line.from, line.at, line.to, line.at]
            } else {
                [line.at, line.from, line.at, line.to]
            };
            let r = self.rect(ends);
            line.horizontal ^= self.quarters % 2 == 1;
            (line.at, line.from, line.to) = if line.horizontal {
                (r[1], r[0], r[2])
            } else {
                (r[0], r[1], r[3])
            };
            line.width *= s;
        }
        for image in &mut d.images {
            image.bbox = self.rect(image.bbox);
            image.m = concat(&image.m, &self.matrix());
            image.upright = image.m[0] > 0.0
                && image.m[3] > 0.0
                && image.m[1].abs() <= 1e-3 * image.m[0]
                && image.m[2].abs() <= 1e-3 * image.m[3];
        }
        d.glyphs.map(|x, y| self.point(x, y));
        let old = std::mem::take(&mut d.ruled);
        let turn = |rules: Vec<Rule>, horizontal: bool, h: &mut Vec<Rule>, v: &mut Vec<Rule>| {
            for rule in rules {
                let ends = if horizontal {
                    [rule.from, rule.at, rule.to, rule.at]
                } else {
                    [rule.at, rule.from, rule.at, rule.to]
                };
                let r = self.rect(ends);
                if horizontal ^ (self.quarters % 2 == 1) {
                    h.push(Rule {
                        at: r[1],
                        from: r[0],
                        to: r[2],
                    });
                } else {
                    v.push(Rule {
                        at: r[0],
                        from: r[1],
                        to: r[3],
                    });
                }
            }
        };
        turn(old.h, true, &mut d.ruled.h, &mut d.ruled.v);
        turn(old.v, false, &mut d.ruled.h, &mut d.ruled.v);
        turn(
            old.edges_h,
            true,
            &mut d.ruled.edges_h,
            &mut d.ruled.edges_v,
        );
        turn(
            old.edges_v,
            false,
            &mut d.ruled.edges_h,
            &mut d.ruled.edges_v,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_undoes_the_turn() {
        for quarters in 0..4 {
            let f = Frame::new(400.0, 3000.0, quarters);
            let r = [10.0, 20.0, 50.0, 90.0];
            let back = f.back(f.rect(r));
            assert!(
                back.iter().zip(r).all(|(a, b)| (a - b).abs() < 1e-9),
                "{back:?}"
            );
            let (w, h) = f.size();
            assert!(w.max(h) <= MAX_SIDE + 1e-9);
        }
    }
}
