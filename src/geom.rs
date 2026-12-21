//! 2D affine transforms in PDF convention: `[a b c d e f]`, row vectors.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Affine {
    pub const IDENTITY: Affine = Affine::new(1.0, 0.0, 0.0, 1.0, 0.0, 0.0);

    pub const fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self { a, b, c, d, e, f }
    }

    pub const fn translate(x: f64, y: f64) -> Self {
        Self::new(1.0, 0.0, 0.0, 1.0, x, y)
    }

    pub const fn scale(x: f64, y: f64) -> Self {
        Self::new(x, 0.0, 0.0, y, 0.0, 0.0)
    }

    /// Counter-clockwise rotation (PDF y axis points up).
    pub fn rotate_deg(deg: f64) -> Self {
        // Exact values for right angles, so four 90° turns are a true no-op.
        let (s, c) = match deg.rem_euclid(360.0) {
            0.0 => (0.0, 1.0),
            90.0 => (1.0, 0.0),
            180.0 => (0.0, -1.0),
            270.0 => (-1.0, 0.0),
            d => d.to_radians().sin_cos(),
        };
        Self::new(c, s, -s, c, 0.0, 0.0)
    }

    /// Apply `self` first, then `next`.
    pub fn then(&self, next: &Affine) -> Affine {
        Affine::new(
            self.a * next.a + self.b * next.c,
            self.a * next.b + self.b * next.d,
            self.c * next.a + self.d * next.c,
            self.c * next.b + self.d * next.d,
            self.e * next.a + self.f * next.c + next.e,
            self.e * next.b + self.f * next.d + next.f,
        )
    }

    /// The same transform, performed around the point `p`.
    pub fn around(&self, p: Point) -> Affine {
        Affine::translate(-p.0, -p.1).then(self).then(&Affine::translate(p.0, p.1))
    }

    /// Express `self` (given in the coordinates `space` maps *to*) in the
    /// coordinates `space` maps *from*.
    pub fn in_space(&self, space: &Affine) -> Option<Affine> {
        Some(space.then(self).then(&space.invert()?))
    }

    pub fn det(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }

    pub fn invert(&self) -> Option<Affine> {
        let det = self.det();
        if !det.is_finite() || det.abs() < 1e-12 {
            return None;
        }
        Some(Affine::new(
            self.d / det,
            -self.b / det,
            -self.c / det,
            self.a / det,
            (self.c * self.f - self.d * self.e) / det,
            (self.b * self.e - self.a * self.f) / det,
        ))
    }

    pub fn apply(&self, (x, y): Point) -> Point {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }

    /// Transform a direction (no translation).
    pub fn apply_vec(&self, (x, y): Point) -> Point {
        (self.a * x + self.c * y, self.b * x + self.d * y)
    }

    /// Direction of the x axis in degrees, counter-clockwise, in (-180, 180].
    pub fn angle_deg(&self) -> f64 {
        self.b.atan2(self.a).to_degrees()
    }
}

/// Horizontal and vertical position, or a distance in these directions.
pub type Point = (f64, f64);

/// Corners of an element: bottom-left, bottom-right, top-right, top-left in
/// the element's own orientation.
pub type Quad = [Point; 4];

pub fn quad_of(m: &Affine, x0: f64, y0: f64, x1: f64, y1: f64) -> Quad {
    [m.apply((x0, y0)), m.apply((x1, y0)), m.apply((x1, y1)), m.apply((x0, y1))]
}

pub fn quad_center(q: &Quad) -> Point {
    ((q[0].0 + q[2].0) / 2.0, (q[0].1 + q[2].1) / 2.0)
}

/// Point-in-convex-quad test, for either winding, with `slack` units of margin.
pub fn quad_contains(q: &Quad, p: Point, slack: f64) -> bool {
    let area: f64 =
        (0..4).map(|i| (q[i], q[(i + 1) % 4])).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
    let sign = if area >= 0.0 { 1.0 } else { -1.0 };
    (0..4).all(|i| {
        let (a, b) = (q[i], q[(i + 1) % 4]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = dx.hypot(dy);
        len < 1e-9 || sign * (dx * (p.1 - a.1) - dy * (p.0 - a.0)) / len >= -slack
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_and_right_angles_are_exact() {
        let m = Affine::rotate_deg(33.3).then(&Affine::new(2.0, 0.1, 0.0, 3.0, 5.0, 7.0));
        let p = m.invert().unwrap().apply(m.apply((3.0, 4.0)));
        assert!((p.0 - 3.0).abs() < 1e-9 && (p.1 - 4.0).abs() < 1e-9);
        let r = Affine::rotate_deg(90.0);
        assert_eq!(r.then(&r).then(&r).then(&r), Affine::IDENTITY);
        assert!((Affine::rotate_deg(-12.5).angle_deg() + 12.5).abs() < 1e-9);
    }

    #[test]
    fn quad_hit_test_ignores_winding() {
        let q = quad_of(&Affine::rotate_deg(45.0), 0.0, 0.0, 10.0, 2.0);
        let mirrored = [q[3], q[2], q[1], q[0]];
        for q in [q, mirrored] {
            assert!(quad_contains(&q, quad_center(&q), 0.0));
            assert!(!quad_contains(&q, (8.0, 0.0), 0.0));
        }
    }
}
