//! Plane geometry for the walk. The tolerances are the ones OpenSRO's
//! server code uses, so that a walk judged here ends where the server ends
//! it.

/// A point or a step on the ground plane: `x`, and `y` for the map's z.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct V2 {
    pub x: f64,
    pub y: f64,
}

/// A point in space.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct V3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

pub(crate) fn v2(x: f64, y: f64) -> V2 {
    V2 { x, y }
}

impl V2 {
    pub fn add(self, b: V2) -> V2 {
        v2(self.x + b.x, self.y + b.y)
    }
    pub fn sub(self, b: V2) -> V2 {
        v2(self.x - b.x, self.y - b.y)
    }
    pub fn mul(self, k: f64) -> V2 {
        v2(self.x * k, self.y * k)
    }
    pub fn dot(self, b: V2) -> f64 {
        self.x * b.x + self.y * b.y
    }
    pub fn cross(self, b: V2) -> f64 {
        self.x * b.y - self.y * b.x
    }
    pub fn len(self) -> f64 {
        self.x.hypot(self.y)
    }
    pub fn len2(self) -> f64 {
        self.x * self.x + self.y * self.y
    }
    pub fn dist(self, b: V2) -> f64 {
        self.sub(b).len()
    }
    pub fn dist2(self, b: V2) -> f64 {
        self.sub(b).len2()
    }
    pub fn norm(self) -> V2 {
        let l = self.len();
        if l == 0.0 {
            V2::default()
        } else {
            self.mul(1.0 / l)
        }
    }
}

impl V3 {
    pub fn plan(self) -> V2 {
        v2(self.x, self.z)
    }
}

const CMP_EPSILON: f64 = 0.00001;

fn is_equal_approx(a: f64, b: f64) -> bool {
    if a == b {
        return true;
    }
    let tolerance = (CMP_EPSILON * a.abs()).max(CMP_EPSILON);
    (a - b).abs() < tolerance
}

/// Where the segment `from_a..to_a` meets the segment `from_b..to_b`.
pub(crate) fn segment_intersect(from_a: V2, to_a: V2, from_b: V2, to_b: V2) -> Option<V2> {
    let b = to_a.sub(from_a);
    let mut c = from_b.sub(from_a);
    let mut d = to_b.sub(from_a);
    let ab_len = b.dot(b);
    if ab_len <= 0.0 {
        return None;
    }
    let bn = b.mul(1.0 / ab_len);
    c = v2(c.x * bn.x + c.y * bn.y, c.y * bn.x - c.x * bn.y);
    d = v2(d.x * bn.x + d.y * bn.y, d.y * bn.x - d.x * bn.y);
    if (c.y < -CMP_EPSILON && d.y < -CMP_EPSILON) || (c.y > CMP_EPSILON && d.y > CMP_EPSILON) {
        return None;
    }
    if is_equal_approx(c.y, d.y) {
        return None;
    }
    let ab_pos = d.x + (c.x - d.x) * d.y / (d.y - c.y);
    if !(0.0..=1.0).contains(&ab_pos) {
        return None;
    }
    Some(from_a.add(b.mul(ab_pos)))
}

/// The same, after a look at the two boxes.
pub(crate) fn segment_hit(from: V2, to: V2, a: V2, b: V2) -> Option<V2> {
    if a.x.max(b.x) < from.x.min(to.x) || a.x.min(b.x) > from.x.max(to.x) {
        return None;
    }
    if a.y.max(b.y) < from.y.min(to.y) || a.y.min(b.y) > from.y.max(to.y) {
        return None;
    }
    segment_intersect(from, to, a, b)
}

pub(crate) fn closest_on_segment(p: V2, a: V2, b: V2) -> V2 {
    let ab = b.sub(a);
    let l2 = ab.len2();
    if l2 <= 0.0 {
        return a;
    }
    let t = p.sub(a).dot(ab) / l2;
    if t <= 0.0 {
        a
    } else if t >= 1.0 {
        b
    } else {
        a.add(ab.mul(t))
    }
}

fn point_in_triangle(s: V2, a: V2, b: V2, c: V2) -> bool {
    let (an, bn, cn) = (a.sub(s), b.sub(s), c.sub(s));
    let orient = an.cross(bn) > 0.0;
    if (bn.cross(cn) > 0.0) != orient {
        return false;
    }
    (cn.cross(an) > 0.0) == orient
}

pub(crate) fn closest_in_triangle(a: V2, b: V2, c: V2, p: V2) -> V2 {
    if point_in_triangle(p, a, b, c) {
        return p;
    }
    let mut best = closest_on_segment(p, a, b);
    for q in [closest_on_segment(p, b, c), closest_on_segment(p, c, a)] {
        if q.dist2(p) < best.dist2(p) {
            best = q;
        }
    }
    best
}

/// The height of the triangle's plane over a point, inside it or not.
pub(crate) fn plane_height(a: V3, b: V3, c: V3, x: f64, z: f64) -> f64 {
    let (v0x, v0z) = (c.x - a.x, c.z - a.z);
    let (v1x, v1z) = (b.x - a.x, b.z - a.z);
    let den = v0x * v1z - v1x * v0z;
    if den.abs() < 0.000001 {
        return f64::NAN;
    }
    let u = ((x - a.x) * v1z - v1x * (z - a.z)) / den;
    let v = (v0x * (z - a.z) - (x - a.x) * v0z) / den;
    a.y + u * (c.y - a.y) + v * (b.y - a.y)
}

/// The height of the triangle over a point, or NaN outside it.
pub(crate) fn triangle_height(a: V3, b: V3, c: V3, x: f64, z: f64) -> f64 {
    let (v0x, v0z) = (c.x - a.x, c.z - a.z);
    let (v1x, v1z) = (b.x - a.x, b.z - a.z);
    let (v2x, v2z) = (x - a.x, z - a.z);
    let den = v0x * v1z - v1x * v0z;
    if den.abs() < 0.000001 {
        return f64::NAN;
    }
    let u = (v2x * v1z - v1x * v2z) / den;
    let v = (v0x * v2z - v2x * v0z) / den;
    const EPS: f64 = 0.0001;
    if u < -EPS || v < -EPS || u + v > 1.0 + EPS {
        return f64::NAN;
    }
    a.y + u * (c.y - a.y) + v * (b.y - a.y)
}

/// How far inside the triangle a point is, by its least barycentric part.
pub(crate) fn triangle_margin(a: V3, b: V3, c: V3, x: f64, z: f64) -> f64 {
    let (v0x, v0z) = (c.x - a.x, c.z - a.z);
    let (v1x, v1z) = (b.x - a.x, b.z - a.z);
    let den = v0x * v1z - v1x * v0z;
    if den.abs() < 0.000001 {
        return f64::NEG_INFINITY;
    }
    let u = ((x - a.x) * v1z - v1x * (z - a.z)) / den;
    let v = (v0x * (z - a.z) - (x - a.x) * v0z) / den;
    u.min(v).min(1.0 - u - v)
}

pub(crate) fn snapped(x: f64, step: f64) -> f64 {
    (x / step + 0.5).floor() * step
}

pub(crate) fn sign(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_meet_where_they_cross() {
        let hit = segment_hit(v2(0.0, 0.0), v2(10.0, 0.0), v2(4.0, -1.0), v2(4.0, 1.0));
        assert_eq!(hit, Some(v2(4.0, 0.0)));
        assert_eq!(
            segment_hit(v2(0.0, 0.0), v2(3.0, 0.0), v2(4.0, -1.0), v2(4.0, 1.0)),
            None
        );
        // Along one another: no single point.
        assert_eq!(
            segment_hit(v2(0.0, 0.0), v2(10.0, 0.0), v2(2.0, 0.0), v2(5.0, 0.0)),
            None
        );
    }

    #[test]
    fn triangle_heights() {
        let (a, b, c) = (
            V3 {
                x: 0.0,
                y: 1.0,
                z: 0.0,
            },
            V3 {
                x: 10.0,
                y: 1.0,
                z: 0.0,
            },
            V3 {
                x: 0.0,
                y: 11.0,
                z: 10.0,
            },
        );
        assert!((triangle_height(a, b, c, 2.0, 2.0) - 3.0).abs() < 1e-9);
        assert!(triangle_height(a, b, c, 9.0, 9.0).is_nan());
        assert!((plane_height(a, b, c, 9.0, 9.0) - 10.0).abs() < 1e-9);
        assert!(triangle_margin(a, b, c, 2.0, 2.0) > 0.0);
        assert!(triangle_margin(a, b, c, 9.0, 9.0) < 0.0);
        let near = closest_in_triangle(a.plan(), b.plan(), c.plan(), v2(-3.0, 4.0));
        assert_eq!(near, v2(0.0, 4.0));
    }
}
