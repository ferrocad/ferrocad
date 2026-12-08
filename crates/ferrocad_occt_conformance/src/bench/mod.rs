//! Tier 2 of the kernel contract: end-to-end B-rep robustness cases.
//!
//! Tier 1 (the crate root) asks whether each [`GeometryBackend`] operation
//! answers correctly on a small fixture. This module asks whether a
//! *composition* of operations preserves the invariants a model relies on:
//! analytic volume/area, tight bounds, a closed manifold display mesh, analytic
//! STEP entities, and a valid round-trip. It is still black-box: it calls only
//! [`GeometryBackend`] and [`ferrocad_mesh::Mesh`].
//!
//! Every case runs four stages:
//!
//! 1. **build** the geometry with ordinary operations;
//! 2. **invariants** — analytic volume/area, bounds, mesh, STEP entities;
//! 3. **downstream** — a follow-up edit that proves the topology is usable;
//! 4. **round-trip** — export to STEP, re-import, and re-check validity.
//!
//! `run_bench` is additive: the tier-1 `run` and its checked-in baselines are
//! untouched.

mod assertions;
mod cases;
mod select;

use ferrocad_geom::{FailureKind, GeomError, GeometryBackend, UnsupportedOperation};

/// What a case is allowed to do and still pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expectation {
    /// Every stage must pass.
    MustSucceed,
    /// A typed domain refusal (`FailureKind::Invalid`) is an acceptable result.
    /// A crash or an abort is not: `CaseResult::passes` fails on `Aborted`.
    MayRefuse,
    /// A valid compound of touching solids is acceptable where one solid is
    /// impossible (a tangency that cannot be a manifold solid).
    CompoundAllowed,
}

/// One stage's verdict.
#[derive(Clone, Debug, PartialEq)]
pub enum StepOutcome {
    /// The stage produced the expected result.
    Pass,
    /// The backend left the operation on its trait default (or has no such operation).
    Unsupported,
    /// The kernel refused the input with a typed domain error.
    Refused(String),
    /// The kernel aborted the process (a native `SIGSEGV` or a guest trap).
    /// Never an acceptable outcome: `CaseResult::passes` fails on it even for a
    /// `MayRefuse` case.
    Aborted(String),
    /// The stage answered, but wrongly.
    Fail(String),
    /// The stage did not run because an earlier stage did not produce a shape.
    Skipped,
}

impl StepOutcome {
    /// A short word for the report.
    fn label(&self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Unsupported => "unsupported",
            Self::Refused(_) => "refused",
            Self::Aborted(_) => "ABORTED",
            Self::Fail(_) => "FAIL",
            Self::Skipped => "skipped",
        }
    }

    fn is_pass(&self) -> bool {
        matches!(self, Self::Pass)
    }

    /// Whether the process (or guest) aborted instead of returning an error.
    fn is_aborted(&self) -> bool {
        matches!(self, Self::Aborted(_))
    }
}

/// The result of one pipeline stage.
#[derive(Clone, Debug, PartialEq)]
pub struct StepResult {
    /// The verdict.
    pub outcome: StepOutcome,
    /// Extra context: the failing measurement, or an informational note.
    pub detail: Option<String>,
}

impl StepResult {
    pub(crate) fn pass() -> Self {
        Self {
            outcome: StepOutcome::Pass,
            detail: None,
        }
    }

    /// A pass that carries an informational note (a skipped sub-check, say).
    pub(crate) fn note(detail: impl Into<String>) -> Self {
        Self {
            outcome: StepOutcome::Pass,
            detail: Some(detail.into()),
        }
    }

    pub(crate) fn unsupported() -> Self {
        Self {
            outcome: StepOutcome::Unsupported,
            detail: None,
        }
    }

    pub(crate) fn refused(detail: impl Into<String>) -> Self {
        Self {
            outcome: StepOutcome::Refused(detail.into()),
            detail: None,
        }
    }

    pub(crate) fn aborted(detail: impl Into<String>) -> Self {
        Self {
            outcome: StepOutcome::Aborted(detail.into()),
            detail: None,
        }
    }

    pub(crate) fn fail(detail: impl Into<String>) -> Self {
        Self {
            outcome: StepOutcome::Fail(detail.into()),
            detail: None,
        }
    }

    pub(crate) fn skipped() -> Self {
        Self {
            outcome: StepOutcome::Skipped,
            detail: None,
        }
    }
}

/// One case's four-stage result.
#[derive(Clone, Debug)]
pub struct CaseResult {
    /// The case id (`B-01`).
    pub id: &'static str,
    /// A one-line title for the report.
    pub title: &'static str,
    /// What the case is allowed to do and still pass.
    pub expectation: Expectation,
    /// Stage 1: build the geometry.
    pub build: StepResult,
    /// Stage 2: measure the invariants.
    pub invariants: StepResult,
    /// Stage 3: apply a follow-up edit.
    pub downstream: StepResult,
    /// Stage 4: export to STEP, re-import and re-check.
    pub round_trip: StepResult,
}

impl CaseResult {
    pub(crate) fn new(id: &'static str, title: &'static str, expectation: Expectation) -> Self {
        Self {
            id,
            title,
            expectation,
            build: StepResult::skipped(),
            invariants: StepResult::skipped(),
            downstream: StepResult::skipped(),
            round_trip: StepResult::skipped(),
        }
    }

    /// Combine several attempts at the same case (for example B-02's two
    /// offsets) into one result. A failure in any attempt fails the stage.
    pub(crate) fn merge(
        id: &'static str,
        title: &'static str,
        expectation: Expectation,
        parts: Vec<CaseResult>,
    ) -> Self {
        Self {
            id,
            title,
            expectation,
            build: merge_stage(&parts, |case| &case.build),
            invariants: merge_stage(&parts, |case| &case.invariants),
            downstream: merge_stage(&parts, |case| &case.downstream),
            round_trip: merge_stage(&parts, |case| &case.round_trip),
        }
    }

    /// Whether the case reached its declared expectation.
    pub fn passes(&self) -> bool {
        // A kernel abort is never acceptable, for any expectation. The L1–L3
        // boundary must turn a failed operation into a typed `Refused`/`Fail`,
        // and the L5 wasm hosts must return an error rather than take the host
        // down. `Aborted` is how the suite records the old failure mode (a
        // native `SIGSEGV` or a guest trap), so it now fails `MayRefuse` as
        // well as `MustSucceed`; the child-process probe still reports it with
        // a diagnostic instead of killing the run.
        if self.stages().iter().any(|step| step.outcome.is_aborted()) {
            return false;
        }
        match self.expectation {
            Expectation::MustSucceed | Expectation::CompoundAllowed => {
                self.stages().iter().all(|step| step.outcome.is_pass())
            }
            Expectation::MayRefuse => {
                if matches!(self.build.outcome, StepOutcome::Refused(_)) {
                    return true;
                }
                if !self.build.outcome.is_pass() || !self.invariants.outcome.is_pass() {
                    return false;
                }
                match &self.downstream.outcome {
                    // A refusal of the follow-up edit is the acceptable
                    // outcome; there is no edited shape to round-trip.
                    StepOutcome::Refused(_) => true,
                    StepOutcome::Pass => self.round_trip.outcome.is_pass(),
                    _ => false,
                }
            }
        }
    }

    fn stages(&self) -> [&StepResult; 4] {
        [
            &self.build,
            &self.invariants,
            &self.downstream,
            &self.round_trip,
        ]
    }
}

/// The measured result of one benchmark run.
#[derive(Clone, Debug, Default)]
pub struct BenchReport {
    /// One result per case, in declaration order.
    pub cases: Vec<CaseResult>,
}

impl BenchReport {
    /// The number of cases that reached their declared expectation.
    pub fn passed(&self) -> usize {
        self.cases.iter().filter(|case| case.passes()).count()
    }

    /// A human-readable summary for a test log.
    pub fn render(&self) -> String {
        let passed = self.passed();
        let mut out = format!(
            "tier-2 benchmark: {} cases, {} pass, {} fail\n",
            self.cases.len(),
            passed,
            self.cases.len() - passed
        );
        for case in &self.cases {
            let verdict = if case.passes() { "PASS" } else { "FAIL" };
            out.push_str(&format!("  {} {}: {}\n", case.id, case.title, verdict));
            for (name, step) in [
                ("build", &case.build),
                ("invariants", &case.invariants),
                ("downstream", &case.downstream),
                ("round-trip", &case.round_trip),
            ] {
                out.push_str(&format!("    {name}: {}\n", step.outcome.label()));
                let detail = match &step.outcome {
                    StepOutcome::Refused(detail)
                    | StepOutcome::Aborted(detail)
                    | StepOutcome::Fail(detail) => Some(detail),
                    _ => step.detail.as_ref(),
                };
                if let Some(detail) = detail {
                    out.push_str(&format!("      {detail}\n"));
                }
            }
        }
        out
    }

    /// Assert every case reached its declared expectation (the native reference).
    pub fn assert_all(&self, label: &str) {
        let failures: Vec<&CaseResult> = self.cases.iter().filter(|case| !case.passes()).collect();
        assert!(
            failures.is_empty(),
            "{label}: {} of {} tier-2 benchmark case(s) failed\n{}",
            failures.len(),
            self.cases.len(),
            self.render()
        );
    }

    /// Assert every case in `baseline` is present and reaches its declared
    /// expectation. The list is a floor: cases outside it may be missing or
    /// fail without failing the wasm gate; a baseline case that regresses does
    /// fail. Remove a name only when a case is deliberately dropped from the
    /// wasm surface, never to hide a regression.
    pub fn assert_baseline(&self, label: &str, baseline: &[&'static str]) {
        let regressions: Vec<&'static str> = baseline
            .iter()
            .copied()
            .filter(|id| {
                self.cases
                    .iter()
                    .find(|case| case.id == *id)
                    .map_or(true, |case| !case.passes())
            })
            .collect();
        assert!(
            regressions.is_empty(),
            "{label}: {} of {} tier-2 baseline case(s) are missing or failed: {:?}\n{}",
            regressions.len(),
            baseline.len(),
            regressions,
            self.render()
        );
    }
}

/// The case table, in suite order.
fn case_table() -> Vec<(&'static str, fn(&dyn GeometryBackend) -> CaseResult)> {
    vec![
        ("B-01", cases::b01),
        ("B-02", cases::b02),
        ("B-03", cases::b03),
        ("B-04", cases::b04),
        ("B-05", cases::b05),
        ("B-06", cases::b06),
        ("F-01", cases::f01),
        ("F-02", cases::f02),
        ("F-03", cases::f03),
        ("F-04", cases::f04),
        ("F-05", cases::f05),
        ("S-01", cases::s01),
        ("S-02", cases::s02),
        ("S-03", cases::s03),
        ("N-01", cases::n01),
        ("N-02", cases::n02),
        ("N-03", cases::n03),
        ("N-04", cases::n04),
    ]
}

/// Run the tier-2 benchmark against `backend`.
///
/// `FERROCAD_BENCH_CASE=<id>` runs only that case; the crash-isolation harness
/// uses it to re-exec the suite for one case in a child process.
pub fn run_bench(backend: &dyn GeometryBackend) -> BenchReport {
    let filter = std::env::var("FERROCAD_BENCH_CASE").ok();
    run_bench_filtered(backend, filter.as_deref(), &[])
}

/// Run every case except `skip`. The native harness runs the crash-prone cases
/// in a child process and merges their results back in.
pub fn run_bench_except(backend: &dyn GeometryBackend, skip: &[&str]) -> BenchReport {
    run_bench_filtered(backend, None, skip)
}

fn run_bench_filtered(
    backend: &dyn GeometryBackend,
    only: Option<&str>,
    skip: &[&str],
) -> BenchReport {
    BenchReport {
        cases: case_table()
            .into_iter()
            .filter(|(id, _)| only.map_or(true, |only| only == *id) && !skip.contains(id))
            .map(|(_, run)| run(backend))
            .collect(),
    }
}

fn merge_stage(parts: &[CaseResult], selector: fn(&CaseResult) -> &StepResult) -> StepResult {
    all(parts
        .iter()
        .map(|part| prefix_step(part.id, selector(part).clone()))
        .collect())
}

fn prefix_step(prefix: &str, step: StepResult) -> StepResult {
    match step.outcome {
        StepOutcome::Fail(detail) => StepResult::fail(format!("{prefix}: {detail}")),
        StepOutcome::Refused(detail) => StepResult::refused(format!("{prefix}: {detail}")),
        StepOutcome::Aborted(detail) => StepResult::aborted(format!("{prefix}: {detail}")),
        StepOutcome::Pass => StepResult {
            outcome: StepOutcome::Pass,
            detail: step.detail.map(|detail| format!("{prefix}: {detail}")),
        },
        StepOutcome::Unsupported => StepResult::unsupported(),
        StepOutcome::Skipped => StepResult::skipped(),
    }
}

/// Combine sub-checks into one stage result. A failure wins over a refusal,
/// which wins over an unsupported operation; notes survive a pass.
pub(crate) fn all(steps: Vec<StepResult>) -> StepResult {
    let mut aborts = Vec::new();
    let mut fails = Vec::new();
    let mut refusals = Vec::new();
    let mut notes = Vec::new();
    let mut unsupported = false;
    for step in steps {
        match step.outcome {
            StepOutcome::Aborted(detail) => aborts.push(detail),
            StepOutcome::Fail(detail) => fails.push(detail),
            StepOutcome::Refused(detail) => refusals.push(detail),
            StepOutcome::Unsupported => unsupported = true,
            StepOutcome::Pass | StepOutcome::Skipped => {
                if let Some(detail) = step.detail {
                    notes.push(detail);
                }
            }
        }
    }
    if !aborts.is_empty() {
        StepResult::aborted(aborts.join("; "))
    } else if !fails.is_empty() {
        StepResult::fail(fails.join("; "))
    } else if !refusals.is_empty() {
        StepResult::refused(refusals.join("; "))
    } else if unsupported {
        StepResult::unsupported()
    } else if notes.is_empty() {
        StepResult::pass()
    } else {
        StepResult::note(notes.join("; "))
    }
}

/// Classify a kernel error into a stage result.
///
/// The trait's default `unsupported(..)` is a doorway gap and a `FailureKind::Invalid`
/// is a domain refusal. A kernel `NotDone`/exception from a geometric builder or
/// dress-up (`fillet`, `loft`, `thread`, `pipe`, shell, offset) is also a refusal:
/// the kernel is saying it cannot solve this geometry, not that the answer is
/// wrong. The case's [`Expectation`] then decides whether the refusal passes.
/// Everything else is a real failure.
pub(crate) fn step_from_error(backend: &dyn GeometryBackend, error: &GeomError) -> StepResult {
    if error.downcast_ref::<UnsupportedOperation>().is_some() {
        return StepResult::unsupported();
    }
    match backend.classify(error) {
        FailureKind::Invalid { reason, message } => {
            StepResult::refused(format!("{reason}: {message}"))
        }
        FailureKind::Kernel { operation, message } if is_refusable(operation) => {
            StepResult::refused(format!("{operation} declined: {message}"))
        }
        FailureKind::Kernel { operation, message } => {
            StepResult::fail(format!("kernel failure in {operation}: {message}"))
        }
    }
}

/// Whether a failed operation is a geometric builder or dress-up whose build
/// failure the benchmark records as a refusal rather than a wrong answer.
fn is_refusable(operation: &str) -> bool {
    matches!(
        operation,
        "fillet"
            | "fillet_variable"
            | "chamfer"
            | "make_thickness"
            | "make_offset"
            | "offset2d"
            | "offset_2d"
            | "make_loft"
            | "make_thread"
            | "make_pipe"
            | "make_bspline_edge"
    )
}
