//! Simple polygons in minimap coordinates. The closing edge is implicit.
//! Ordinary hunt targets on an edge count as inside, as on a circular area.

use crate::place;
use std::sync::Arc;

/// Vertices in walking order. Clones share the points across the travel and hunt behaviours.
pub type Polygon = Arc<[[f32; 2]]>;

/// Keep the pairwise intersection check bounded, including on profile imports.
pub const MAX_POINTS: usize = 256;

fn cross(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> f64 {
    let [ax, ay] = a.map(f64::from);
    let [bx, by] = b.map(f64::from);
    let [px, py] = p.map(f64::from);
    (bx - ax) * (py - ay) - (by - ay) * (px - ax)
}

fn between(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> bool {
    (0..2).all(|i| (a[i].min(b[i])..=a[i].max(b[i])).contains(&p[i]))
}

fn intersects(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> bool {
    let (u, v) = (cross(a, b, c), cross(a, b, d));
    let (w, t) = (cross(c, d, a), cross(c, d, b));
    (u == 0.0 && between(a, b, c))
        || (v == 0.0 && between(a, b, d))
        || (w == 0.0 && between(c, d, a))
        || (t == 0.0 && between(c, d, b))
        || (u * v < 0.0 && w * t < 0.0)
}

/// Check a profile before it can enable the boundary.
pub fn validate(points: &[[f32; 2]]) -> Result<(), &'static str> {
    let n = points.len();
    if !(3..=MAX_POINTS).contains(&n) {
        return Err("enter 3 to 256 polygon points");
    }
    if points
        .iter()
        .flatten()
        .any(|v| !(v * place::GAME_UNIT).is_finite())
    {
        return Err("polygon coordinates must be finite");
    }
    for (i, &a) in points.iter().enumerate() {
        if points[..i].contains(&a) {
            return Err("use each point once, including the first");
        }
    }
    for (i, &a) in points.iter().enumerate() {
        let b = points[(i + 1) % n];
        let c = points[(i + 2) % n];
        if cross(a, b, c) == 0.0 && !between(a, c, b) {
            return Err("polygon edges cannot double back");
        }
        for j in i + 2..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            if intersects(a, b, points[j], points[(j + 1) % n]) {
                return Err("polygon edges cannot cross or touch");
            }
        }
    }
    Ok(())
}

/// Even-odd rule with half-open crossings so vertices are counted only once.
pub(crate) fn contains(points: &[[f32; 2]], p: [f32; 2]) -> bool {
    let Some(mut a) = points.last().copied() else {
        return false;
    };
    let mut inside = false;
    for &b in points {
        let side = cross(a, b, p);
        if side == 0.0 && between(a, b, p) {
            return true;
        }
        if (a[1] > p[1]) != (b[1] > p[1]) && (side > 0.0) == (b[1] > a[1]) {
            inside = !inside;
        }
        a = b;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concave_edges_and_vertices_in_both_directions() {
        let mut points = [[-2., -2.], [2., -2.], [2., 2.], [0., 0.], [-2., 2.]];
        for _ in 0..2 {
            assert_eq!(validate(&points), Ok(()));
            for p in [
                [0., 0.],
                [0., -1.],
                [1., 1.],
                [2., 2.],
                [-2., 0.],
                [0., -2.],
            ] {
                assert!(contains(&points, p));
            }
            for p in [[0., 0.01], [3., 0.], [0., 3.]] {
                assert!(!contains(&points, p));
            }
            points.reverse();
        }
    }

    #[test]
    fn validates_imports_before_using_them() {
        for points in [
            vec![[0., 0.], [2., 0.]],
            vec![[0., 0.], [1., 0.], [2., 0.]],
            vec![[0., 0.], [2., 2.], [2., 0.], [0., 2.]],
            vec![[0., 0.], [2., 0.], [1., 0.], [1., 1.]],
            vec![[0., 0.], [1., 1.], [1., 0.], [0., 0.]],
            vec![[0., 0.], [1., f32::INFINITY], [2., 1.]],
            vec![[0., 0.]; MAX_POINTS + 1],
        ] {
            assert!(validate(&points).is_err());
        }
        assert!(validate(&[[0., 0.], [1., 0.], [2., 0.], [1., 1.]]).is_ok());
    }
}
