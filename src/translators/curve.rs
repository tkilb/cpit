//! Precompiled response curves and deadzone math for zero-allocation hot-path evaluation.
//!
//! All exponent/gamma and piecewise control-point curves are baked into compact
//! L1-resident lookup tables at profile compile time so the hot path never calls
//! `powf()` or searches control-point slices.

use core::fmt;

/// Number of samples in the symmetric `[0.0, 1.0]` LUT (128 intervals).
pub const SYMMETRIC_LUT_LEN: usize = 129;

/// Number of samples in the asymmetric `[-1.0, 1.0]` LUT (256 intervals).
pub const ASYMMETRIC_LUT_LEN: usize = 257;

/// Cold-path curve specification from IR / YAML config.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum CurveSpec {
    #[default]
    Linear,
    /// Exponent / gamma curve: `sign(x) * |x|^gamma` (`gamma > 0.0`).
    Exponent(f32),
    /// Cubic / S-curve: `a * x^3 + (1.0 - a) * x` (`a` in `0.0..=1.0`).
    Cubic(f32),
    /// Symmetric piecewise-linear control points `(x, y)` with `x` in `[0.0, 1.0]`.
    PiecewiseSymmetric(Vec<(f32, f32)>),
    /// Full asymmetric piecewise-linear control points `(x, y)` with `x` in `[-1.0, 1.0]`.
    PiecewiseAsymmetric(Vec<(f32, f32)>),
}

/// Validation / compilation error for response curves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CurveError {
    InvalidExponent,
    InvalidCubicWeight,
    TooFewControlPoints,
    NonMonotonicControlPoints,
    ControlPointOutOfRange,
    NonFiniteControlPoint,
}

impl fmt::Display for CurveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidExponent => write!(f, "curve exponent must be finite and > 0.0"),
            Self::InvalidCubicWeight => write!(f, "cubic weight must be finite and in 0.0..=1.0"),
            Self::TooFewControlPoints => write!(f, "piecewise curve requires at least 2 points"),
            Self::NonMonotonicControlPoints => {
                write!(
                    f,
                    "piecewise curve x coordinates must be strictly increasing"
                )
            }
            Self::ControlPointOutOfRange => {
                write!(f, "piecewise curve control point out of valid domain/range")
            }
            Self::NonFiniteControlPoint => {
                write!(f, "piecewise curve contains NaN or infinite value")
            }
        }
    }
}

impl std::error::Error for CurveError {}

/// Hot-path precompiled response curve.
///
/// Evaluated with zero allocations and zero transcendental math (`powf`).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum CompiledCurve {
    #[default]
    Linear,
    /// Fast polynomial `a * x^3 + (1 - a) * x`.
    Cubic(f32),
    /// Symmetric LUT sampled uniformly over `[0.0, 1.0]` with linear interpolation.
    LutSymmetric(Box<[f32; SYMMETRIC_LUT_LEN]>),
    /// Asymmetric LUT sampled uniformly over `[-1.0, 1.0]` with linear interpolation.
    LutAsymmetric(Box<[f32; ASYMMETRIC_LUT_LEN]>),
}

impl CompiledCurve {
    /// Compiles a cold-path `CurveSpec` into a hot-path `CompiledCurve`.
    pub fn compile(spec: &CurveSpec) -> Result<Self, CurveError> {
        match spec {
            CurveSpec::Linear => Ok(Self::Linear),
            CurveSpec::Exponent(gamma) => {
                if !gamma.is_finite() || *gamma <= 0.0 {
                    return Err(CurveError::InvalidExponent);
                }
                if (*gamma - 1.0).abs() < f32::EPSILON {
                    return Ok(Self::Linear);
                }
                let mut lut = Box::new([0.0f32; SYMMETRIC_LUT_LEN]);
                let denom = (SYMMETRIC_LUT_LEN - 1) as f32;
                for (i, slot) in lut.iter_mut().enumerate() {
                    let x = (i as f32) / denom;
                    *slot = x.powf(*gamma).clamp(0.0, 1.0);
                }
                Ok(Self::LutSymmetric(lut))
            }
            CurveSpec::Cubic(a) => {
                if !a.is_finite() || *a < 0.0 || *a > 1.0 {
                    return Err(CurveError::InvalidCubicWeight);
                }
                if *a == 0.0 {
                    return Ok(Self::Linear);
                }
                Ok(Self::Cubic(*a))
            }
            CurveSpec::PiecewiseSymmetric(points) => {
                validate_points(points, 0.0, 1.0, 0.0, 1.0)?;
                let mut lut = Box::new([0.0f32; SYMMETRIC_LUT_LEN]);
                let denom = (SYMMETRIC_LUT_LEN - 1) as f32;
                for (i, slot) in lut.iter_mut().enumerate() {
                    let x = (i as f32) / denom;
                    *slot = eval_piecewise(points, x).clamp(0.0, 1.0);
                }
                Ok(Self::LutSymmetric(lut))
            }
            CurveSpec::PiecewiseAsymmetric(points) => {
                validate_points(points, -1.0, 1.0, -1.0, 1.0)?;
                let mut lut = Box::new([0.0f32; ASYMMETRIC_LUT_LEN]);
                let denom = (ASYMMETRIC_LUT_LEN - 1) as f32;
                for (i, slot) in lut.iter_mut().enumerate() {
                    let x = ((i as f32) / denom) * 2.0 - 1.0;
                    *slot = eval_piecewise(points, x).clamp(-1.0, 1.0);
                }
                Ok(Self::LutAsymmetric(lut))
            }
        }
    }

    /// Evaluates the curve for a bipolar input `x` in `[-1.0, 1.0]`.
    #[inline]
    pub fn eval(&self, x: f32) -> f32 {
        let clamped = x.clamp(-1.0, 1.0);
        match self {
            Self::Linear => clamped,
            Self::Cubic(a) => {
                let x3 = clamped * clamped * clamped;
                ((*a) * x3 + (1.0 - *a) * clamped).clamp(-1.0, 1.0)
            }
            Self::LutSymmetric(lut) => {
                let sign = if clamped < 0.0 { -1.0 } else { 1.0 };
                let mag = clamped.abs();
                sign * sample_lut(lut, mag)
            }
            Self::LutAsymmetric(lut) => {
                let t = (clamped + 1.0) * 0.5;
                sample_lut(lut, t)
            }
        }
    }

    /// Evaluates the curve for a non-negative radial magnitude `r` in `[0.0, 1.0]`.
    #[inline]
    pub fn eval_magnitude(&self, r: f32) -> f32 {
        let clamped = r.clamp(0.0, 1.0);
        match self {
            Self::Linear => clamped,
            Self::Cubic(a) => {
                let r3 = clamped * clamped * clamped;
                ((*a) * r3 + (1.0 - *a) * clamped).clamp(0.0, 1.0)
            }
            Self::LutSymmetric(lut) => sample_lut(lut, clamped),
            Self::LutAsymmetric(lut) => {
                // Map [0.0, 1.0] onto the upper half [0.5, 1.0] of the asymmetric LUT.
                let t = 0.5 + clamped * 0.5;
                sample_lut(lut, t).clamp(0.0, 1.0)
            }
        }
    }
}

/// Linearly interpolates a uniform LUT over `t` in `[0.0, 1.0]`.
#[inline]
fn sample_lut<const N: usize>(lut: &[f32; N], t: f32) -> f32 {
    let max_idx = N - 1;
    let scaled = t.clamp(0.0, 1.0) * (max_idx as f32);
    let idx = scaled as usize;
    if idx >= max_idx {
        return lut[max_idx];
    }
    let frac = scaled - (idx as f32);
    lut[idx] + (lut[idx + 1] - lut[idx]) * frac
}

fn validate_points(
    points: &[(f32, f32)],
    min_x: f32,
    max_x: f32,
    min_y: f32,
    max_y: f32,
) -> Result<(), CurveError> {
    if points.len() < 2 {
        return Err(CurveError::TooFewControlPoints);
    }
    let mut prev_x = f32::NEG_INFINITY;
    for &(x, y) in points {
        if !x.is_finite() || !y.is_finite() {
            return Err(CurveError::NonFiniteControlPoint);
        }
        if x < min_x || x > max_x || y < min_y || y > max_y {
            return Err(CurveError::ControlPointOutOfRange);
        }
        if x <= prev_x {
            return Err(CurveError::NonMonotonicControlPoints);
        }
        prev_x = x;
    }
    Ok(())
}

fn eval_piecewise(points: &[(f32, f32)], x: f32) -> f32 {
    if x <= points[0].0 {
        return points[0].1;
    }
    let last = points[points.len() - 1];
    if x >= last.0 {
        return last.1;
    }
    for window in points.windows(2) {
        let (x0, y0) = window[0];
        let (x1, y1) = window[1];
        if x <= x1 {
            let t = (x - x0) / (x1 - x0);
            return y0 + (y1 - y0) * t;
        }
    }
    last.1
}

/// Applies inner and outer deadzones to a bipolar axis value in `[-1.0, 1.0]`.
///
/// - `|x| <= inner` maps to `0.0`
/// - `|x| >= outer` maps to `sign(x) * 1.0`
/// - values between `inner` and `outer` are linearly rescaled to `(0.0, 1.0)`
#[inline]
pub fn apply_deadzone(x: f32, inner: f32, outer: f32) -> f32 {
    let mag = x.abs();
    if mag <= inner {
        return 0.0;
    }
    let span = outer - inner;
    if span <= 0.0 || mag >= outer {
        return if x < 0.0 { -1.0 } else { 1.0 };
    }
    let rescaled = (mag - inner) / span;
    if x < 0.0 {
        -rescaled
    } else {
        rescaled
    }
}

/// Applies inner and outer deadzones to a non-negative value in `[0.0, 1.0]`.
#[inline]
pub fn apply_unipolar_deadzone(x: f32, inner: f32, outer: f32) -> f32 {
    if x <= inner {
        return 0.0;
    }
    let span = outer - inner;
    if span <= 0.0 || x >= outer {
        return 1.0;
    }
    (x - inner) / span
}

/// Scales a normalized bipolar value in `[-1.0, 1.0]` to an integer axis range `[out_min, out_max]`.
#[inline]
pub fn scale_axis(norm: f32, out_min: i32, out_max: i32) -> i32 {
    let clamped = norm.clamp(-1.0, 1.0) as f64;
    if out_min == -out_max {
        return (clamped * (out_max as f64)).round() as i32;
    }
    let t = (clamped + 1.0) * 0.5;
    let span = (out_max as f64) - (out_min as f64);
    ((out_min as f64) + t * span).round() as i32
}
