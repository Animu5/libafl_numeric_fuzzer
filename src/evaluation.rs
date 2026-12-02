//! The evaluation backend contract and the result of one evaluation.
//!
//! A backend implements [`EvaluationBackend::evaluate`]: given a freshly built ELF
//! it returns a validated [`Evaluation`] — a score plus, for the simulation
//! backend, the trace map — or a classified [`EvaluationError`] so the caller can
//! apply backend-appropriate recovery (skip the candidate, retry a measurement,
//! or abort the campaign).

use std::{error::Error, fmt, path::Path, rc::Rc};

/// Evaluates a freshly built candidate. Larger scores are more interesting.
pub trait EvaluationBackend {
    fn evaluate(&mut self, elf: &Path) -> Result<Evaluation, EvaluationError>;
}

/// The meaning of an evaluation's primary score.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    /// Running-minus-idle power, in watts.
    #[cfg_attr(not(feature = "hardware"), allow(dead_code))]
    PowerDelta,
    /// Signal-level toggles per simulated cycle (rising clock edge), scaled by
    /// the target clock frequency: changes per wall-clock second on the real chip.
    ToggleActivity,
}

/// A validated score, the optional bit-level toggle coverage, and the trace map.
///
/// For the simulation backend the primary feedback criteria are the trace map
/// (one saturating toggle count per counted signal, from the integrated VCD
/// analysis) and the coverage records (bit-level toggle coverage and map
/// coverage) — an input is interesting when it raises a map entry above the
/// history or sets a coverage record. The score (toggle activity per simulated
/// cycle times the target clock) is used for best tracking.
#[derive(Clone, Debug, PartialEq)]
pub struct Evaluation {
    metric: Metric,
    score: f64,
    toggle_coverage: Option<f64>,
    map_coverage: Option<f64>,
    map: Option<Rc<Vec<u8>>>,
}

/// Formats a fraction as a percentage with two digits after the decimal point.
pub fn format_percentage(fraction: f64) -> String {
    format!("{:.2}%", fraction * 100.0)
}

/// Formats an optional simulation percentage for logs and records. `None`
/// (hardware backend, which has no trace map) renders as `n/a` — a missing
/// metric is not a measured zero.
pub fn format_optional_percentage(fraction: Option<f64>) -> String {
    match fraction {
        Some(fraction) => format_percentage(fraction),
        None => "n/a".to_string(),
    }
}

impl Evaluation {
    /// A power-delta evaluation in watts (hardware backend); must be finite.
    #[cfg_attr(not(feature = "hardware"), allow(dead_code))]
    pub fn power_delta(watts: f64) -> Result<Self, EvaluationError> {
        if !watts.is_finite() {
            return Err(EvaluationError::Measurement(format!(
                "power delta must be finite, got {watts}"
            )));
        }
        Ok(Self {
            metric: Metric::PowerDelta,
            score: watts,
            toggle_coverage: None,
            map_coverage: None,
            map: None,
        })
    }

    /// A simulation evaluation from the in-process VCD analysis: `activity` (toggles
    /// per simulated cycle times the target clock frequency) is the score,
    /// `coverage` the bit-level toggle coverage, and `map` the trace map. The
    /// primary feedback criteria on the simulation backend are trace-map novelty
    /// (a map entry above the history) plus the two coverage records: the bit-level
    /// toggle coverage and the map coverage (the fraction of map entries that
    /// toggled).
    pub fn toggle_metrics(
        activity: f64,
        coverage: f64,
        map: Vec<u8>,
    ) -> Result<Self, EvaluationError> {
        if !activity.is_finite() || activity < 0.0 {
            return Err(EvaluationError::Measurement(format!(
                "toggle activity must be finite and non-negative, got {activity}"
            )));
        }
        if !coverage.is_finite() || !(0.0..=1.0).contains(&coverage) {
            return Err(EvaluationError::Measurement(format!(
                "toggle coverage must be finite and between 0 and 1, got {coverage}"
            )));
        }
        let map_coverage = if map.is_empty() {
            0.0
        } else {
            map.iter().filter(|&&b| b > 0).count() as f64 / map.len() as f64
        };
        Ok(Self {
            metric: Metric::ToggleActivity,
            score: activity,
            toggle_coverage: Some(coverage),
            map_coverage: Some(map_coverage),
            map: Some(Rc::new(map)),
        })
    }

    /// Which metric the score is.
    pub fn metric(&self) -> Metric {
        self.metric
    }

    /// The primary score; larger is better.
    pub fn score(&self) -> f64 {
        self.score
    }

    /// Fraction of selected bit-vector bits that changed at least once (simulation only).
    pub fn toggle_coverage(&self) -> Option<f64> {
        self.toggle_coverage
    }

    /// Fraction of trace-map entries (traced signals) that toggled at least
    /// once (simulation only).
    pub fn map_coverage(&self) -> Option<f64> {
        self.map_coverage
    }

    /// Trace map of the last run: one saturating toggle count per traced signal
    /// (simulation only); `None` for the hardware backend.
    pub fn trace_map(&self) -> Option<&[u8]> {
        self.map.as_ref().map(|map| &***map)
    }
}

/// Consecutive-failure counter with a fixed abort threshold, shared by the
/// backends' distinct recovery state machines (they differ in recovery, not in
/// counting).
#[derive(Debug)]
pub(crate) struct FailureCounter {
    count: u32,
    max: u32,
}

impl FailureCounter {
    pub fn new(max: u32) -> Self {
        Self { count: 0, max }
    }

    /// Records one failure; returns the count once the abort threshold is reached.
    pub fn record(&mut self) -> Option<u32> {
        self.count += 1;
        (self.count >= self.max).then_some(self.count)
    }

    pub fn reset(&mut self) {
        self.count = 0;
    }
}

/// Failures are classified so the caller can apply backend-appropriate recovery.
#[derive(Debug)]
pub enum EvaluationError {
    /// The candidate failed; it may be skipped after any necessary recovery.
    Candidate(String),
    /// A measurement failed; repeated failures can abort the campaign.
    Measurement(String),
    /// Configuration, infrastructure, or recovery failed and the campaign must stop.
    Fatal(String),
}

impl fmt::Display for EvaluationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Candidate(message) => write!(f, "candidate failed: {message}"),
            Self::Measurement(message) => write!(f, "measurement failed: {message}"),
            Self::Fatal(message) => write!(f, "fatal evaluation error: {message}"),
        }
    }
}

impl Error for EvaluationError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_metric_boundaries_and_negative_power_delta() {
        let power = Evaluation::power_delta(-0.5).unwrap();
        assert_eq!(power.metric(), Metric::PowerDelta);
        assert_eq!(power.score(), -0.5);
        assert_eq!(power.toggle_coverage(), None);
        assert_eq!(power.map_coverage(), None);
        assert!(power.trace_map().is_none());
        for coverage in [0.0, 1.0] {
            let result = Evaluation::toggle_metrics(1200.0, coverage, vec![0, 3, 255]).unwrap();
            assert_eq!(result.metric(), Metric::ToggleActivity);
            assert_eq!(result.score(), 1200.0);
            assert_eq!(result.toggle_coverage(), Some(coverage));
            // 2 of 3 map entries are non-zero.
            assert_eq!(result.map_coverage(), Some(2.0 / 3.0));
            assert_eq!(result.trace_map(), Some(&[0, 3, 255][..]));
        }
        assert_eq!(
            Evaluation::toggle_metrics(0.0, 0.0, vec![])
                .unwrap()
                .map_coverage(),
            Some(0.0)
        );
    }

    #[test]
    fn optional_percentages_distinguish_missing_from_measured_zero() {
        // Hardware has no simulation metrics: render as n/a, never as 0.00%.
        assert_eq!(format_optional_percentage(None), "n/a");
        // Valid simulation values keep two decimals; an empty map is a real 0.00%.
        assert_eq!(format_optional_percentage(Some(0.6)), "60.00%");
        assert_eq!(format_optional_percentage(Some(0.0)), "0.00%");
        assert_eq!(
            Evaluation::toggle_metrics(1.0, 0.5, vec![])
                .unwrap()
                .map_coverage(),
            Some(0.0)
        );
    }

    #[test]
    fn percentages_have_two_decimal_digits() {
        assert_eq!(format_percentage(0.6), "60.00%");
        assert_eq!(format_percentage(1.0), "100.00%");
        assert_eq!(format_percentage(0.0), "0.00%");
        assert_eq!(format_percentage(2.0 / 3.0), "66.67%");
        assert_eq!(format_percentage(0.00004), "0.00%");
    }

    #[test]
    fn rejects_invalid_metric_values() {
        for activity in [-0.01, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(Evaluation::toggle_metrics(activity, 0.5, vec![1]).is_err());
        }
        for coverage in [-0.01, 1.01, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(Evaluation::toggle_metrics(1.0, coverage, vec![1]).is_err());
        }
        for watts in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(Evaluation::power_delta(watts).is_err());
        }
    }

    #[test]
    fn error_categories_remain_distinguishable() {
        let errors = [
            EvaluationError::Candidate("target crashed".into()),
            EvaluationError::Measurement("analysis failed".into()),
            EvaluationError::Fatal("tool missing".into()),
        ];
        assert!(errors[0].to_string().contains("target crashed"));
        assert!(errors[1].to_string().contains("analysis failed"));
        assert!(errors[2].to_string().contains("tool missing"));
    }
}
