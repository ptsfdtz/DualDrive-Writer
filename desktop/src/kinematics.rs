//! Differential kinematics of the V3 external-elbow assembly.
//! All shaft values are AFTER the reducer. Paper coordinates use positive Y down.
use crate::motion::{ARM_MM, BASES, CENTER, LINK_MM, P};

/// TS5003-10, MUWEIDU catalog C3, geared output at 24 V.
/// These are reference speeds, not measurements of the 12 V bench.
pub const RATED_RPM_24V: f64 = 260.;
pub const NO_LOAD_RPM_24V: f64 = 320.;

/// Rows of d(theta)/d(x,y), in output degrees per mm.
pub fn inverse_jacobian(p: P) -> Option<[[f64; 2]; 2]> {
    let elbows = p.elbows()?;
    let mut j = [[0.; 2]; 2];
    for i in 0..2 {
        let e = elbows[i];
        let (rx, ry) = (f64::from(e.0 - BASES[i].0), f64::from(e.1 - BASES[i].1));
        let (lx, ly) = (f64::from(p.0 - e.0), f64::from(p.1 - e.1));
        // Dot the coupler constraint with the elbow tangent (ry, -rx).
        let cross = lx * ry - ly * rx;
        if cross.abs() < 1e-8 {
            return None;
        }
        j[i] = [(lx / cross).to_degrees(), (ly / cross).to_degrees()];
    }
    let det = j[0][0] * j[1][1] - j[0][1] * j[1][0];
    (det.is_finite() && det.abs() > 1e-9).then_some(j)
}

/// Signed left/right shaft rates for a prescribed XY velocity in mm/s.
pub fn shaft_rates(p: P, velocity: [f64; 2]) -> Option<[f64; 2]> {
    Some(inverse_jacobian(p)?.map(|[a, b]| a * velocity[0] + b * velocity[1]))
}

/// Instantaneous kinematic ceiling in the given paper direction. An output
/// rpm is an input to this model, never a command sent to the controller.
pub fn directional_limit(p: P, direction_deg: f64, output_rpm: f64) -> Option<f64> {
    if !output_rpm.is_finite() || output_rpm <= 0. || !direction_deg.is_finite() {
        return None;
    }
    let (y, x) = direction_deg.to_radians().sin_cos();
    let [l, r] = shaft_rates(p, [x, y])?;
    Some(output_rpm * 6. / l.abs().max(r.abs()))
}

/// Max row norm over the closed A4 rectangle, all unit directions, both axes.
/// Each base projects inside the top paper edge, so the nearest point is
/// directly below it. The farthest is the opposite bottom corner. |cos(phi)|
/// is maximized at one of those endpoints because it is affine in d^2.
pub fn worst_slope() -> f64 {
    let (a, b) = (f64::from(ARM_MM), f64::from(LINK_MM));
    let mut worst = 0_f64;
    for base in BASES {
        let dx = f64::from(base.0.max(2. * CENTER.0 - base.0));
        let near = f64::from(-base.1);
        let far2 = dx * dx + f64::from(2. * CENTER.1 - base.1).powi(2);
        for d2 in [near * near, far2] {
            let cosine = (d2 - a * a - b * b) / (2. * a * b);
            let norm = (1. / (a * (1. - cosine * cosine).sqrt())).to_degrees();
            worst = worst.max(norm);
        }
    }
    worst
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_shaft_units_and_center_symmetry() {
        let [l, r] = shaft_rates(CENTER, [100., 0.]).unwrap();
        assert!((l - 26.60161).abs() < 0.0001 && (l - r).abs() < 0.0001);
        let [l, r] = shaft_rates(CENTER, [0., 100.]).unwrap();
        assert!((l - 21.07667).abs() < 0.0001 && (l + r).abs() < 0.0001);
        assert!((directional_limit(CENTER, 0., NO_LOAD_RPM_24V).unwrap() - 7217.61).abs() < 0.02);
        assert!((directional_limit(CENTER, 90., RATED_RPM_24V).unwrap() - 7401.55).abs() < 0.02);
        assert!(directional_limit(CENTER, 0., 0.).is_none());
        assert!(inverse_jacobian(P(-1., 105.)).is_none());
    }

    #[test]
    fn analytic_jacobian_matches_finite_differences_across_the_paper() {
        let bound = worst_slope();
        assert!((bound - 0.56765966).abs() < 1e-7);
        let mut highest = 0_f64;
        for i in 0..=198 {
            for k in 0..=140 {
                let p = P(i as f32 * 1.5, k as f32 * 1.5);
                let j = inverse_jacobian(p).unwrap();
                for [x, y] in j {
                    highest = highest.max(x.hypot(y));
                }
                if i == 0 || k == 0 || i == 198 || k == 140 {
                    continue;
                }
                for (col, dx, dy) in [(0, 0.25, 0.), (1, 0., 0.25)] {
                    let a = P(p.0 - dx, p.1 - dy).angles();
                    let b = P(p.0 + dx, p.1 + dy).angles();
                    for axis in 0..2 {
                        assert!(
                            (j[axis][col] - f64::from(b[axis] - a[axis]) / 0.5).abs() < 0.00025
                        );
                    }
                }
            }
        }
        assert!(highest <= bound + 1e-6 && highest > bound - 0.0001);
        let [x, y] = inverse_jacobian(P(98.5, 0.)).unwrap()[0];
        assert!((x.hypot(y) - bound).abs() < 1e-6);
    }
}
