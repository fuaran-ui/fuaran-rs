//! The knot rule a `Curve` form field's value is held to (Phase 2755,
//! WIRE_FORMAT.md §3.6.39).
//!
//! A curve value is the knot list an `Interpolate` expression reads, so the one
//! rule it answers to is that expression's: at least two knots, every
//! coordinate finite, `x` strictly increasing, and every gap, rise and secant
//! between neighbours finite. Each refusal names the knot the way the compute
//! layer's `InvalidKnots` does, word for word.

/// A declared scale a curve can be drawn in: both ends finite, `min` below `max`.
pub fn is_curve_scale(min: f64, max: f64) -> bool {
    min.is_finite() && max.is_finite() && min < max
}

/// The knot rule: `None` when the knots pass, otherwise the detail
/// `InvalidKnots` carries after its `interpolate: ` prefix.
pub fn check_knots(knots: &[(f64, f64)]) -> Option<String> {
    let n = knots.len();
    if n < 2 {
        return Some(format!("{n} knot(s); a curve needs at least two"));
    }
    for (k, &(x, y)) in knots.iter().enumerate() {
        if !(x.is_finite() && y.is_finite()) {
            return Some(format!("knot {k} is not finite"));
        }
        if k > 0 {
            let (px, py) = knots[k - 1];
            // Both ends are finite here (checked above), so `<=` is the negation.
            if x <= px {
                return Some(format!(
                    "knot {k}'s x does not strictly increase on knot {}'s",
                    k - 1
                ));
            }
            let (dx, dy) = (x - px, y - py);
            if !(dx.is_finite() && dy.is_finite() && (dy / dx).is_finite()) {
                return Some(format!(
                    "the segment from knot {} to knot {k} overflows",
                    k - 1
                ));
            }
        }
    }
    None
}

/// "No curve shaped yet": the straight line across the declared scales, the
/// auto-bind placeholder.
pub fn seeded_curve(x: (f64, f64), y: (f64, f64)) -> Vec<(f64, f64)> {
    vec![(x.0, y.0), (x.1, y.1)]
}

/// The monotone cubic's tangents — the compute layer's pinned slope rule
/// (Fritsch–Carlson): the end segments' secants at the ends, the mean of two
/// secants of one strict sign inside and zero otherwise; then a flat segment
/// zeroes both its tangents and a tangent over three times its secant is brought
/// down to three times it.
pub fn curve_slopes(knots: &[(f64, f64)]) -> Vec<f64> {
    let n = knots.len();
    let mut m = vec![0.0; n];
    if n < 2 {
        return m;
    }
    let d: Vec<f64> = (0..n - 1)
        .map(|k| (knots[k + 1].1 - knots[k].1) / (knots[k + 1].0 - knots[k].0))
        .collect();
    m[0] = d[0];
    m[n - 1] = d[n - 2];
    for k in 1..n - 1 {
        if (d[k - 1] > 0.0 && d[k] > 0.0) || (d[k - 1] < 0.0 && d[k] < 0.0) {
            m[k] = (d[k - 1] + d[k]) / 2.0;
        }
    }
    for k in 0..n - 1 {
        if d[k] == 0.0 {
            m[k] = 0.0;
            m[k + 1] = 0.0;
        } else {
            if m[k] / d[k] > 3.0 {
                m[k] = 3.0 * d[k];
            }
            if m[k + 1] / d[k] > 3.0 {
                m[k + 1] = 3.0 * d[k];
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rule_states_each_refusal_in_the_compute_layers_words() {
        assert_eq!(
            check_knots(&[(0.0, 0.0)]).as_deref(),
            Some("1 knot(s); a curve needs at least two")
        );
        assert_eq!(
            check_knots(&[(0.0, 0.0), (0.0, 1.0)]).as_deref(),
            Some("knot 1's x does not strictly increase on knot 0's")
        );
        assert_eq!(
            check_knots(&[(0.0, f64::NAN), (1.0, 1.0)]).as_deref(),
            Some("knot 0 is not finite")
        );
        assert_eq!(check_knots(&[(0.0, 0.0), (1.0, 1.0)]), None);
        assert!(is_curve_scale(0.0, 1.0) && !is_curve_scale(1.0, 1.0));
        assert_eq!(
            curve_slopes(&[(0.0, 0.0), (1.0, 1.0), (2.0, 0.0)]),
            vec![1.0, 0.0, -1.0]
        );
    }
}
