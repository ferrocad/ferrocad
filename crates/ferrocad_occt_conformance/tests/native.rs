//! The shared suite against the native reference backend.
//!
//! Kept in the conformance crate rather than `ferrocad_occt` so the suite can
//! dev-depend on the published backend without putting a version-less path
//! dependency in a publishable manifest. The `wasm` job runs the same suite
//! through `ferrocad_occt_wasm_host/tests/kernel.rs`.

#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;

use ferrocad_occt::OcctBackend;
use ferrocad_occt_conformance::bench::{
    CaseResult, Expectation, StepOutcome, StepResult, run_bench, run_bench_except,
};
use ferrocad_occt_conformance::run;

#[test]
fn native_backend_satisfies_the_full_conformance_suite() {
    let backend = OcctBackend::new();
    let report = run(&backend);
    report.assert_full("native OCCT");
}

/// Cases that still abort the native process and must run in a child. S-01 and
/// S-03 used to be here because OCCT 8.0.1 returned a done-but-null shape from
/// the offset; the `IsNull()` guards (and, from `occt-dist` r3, the kernel-side
/// `SelectShells`/`MakeSolid` fix with exceptions enabled) turn both into typed
/// refusals, so they run in-process. Keep the mechanism for future kernel
/// crashes: a signal is reported as `Aborted`, which now fails even a
/// `MayRefuse` case rather than being accepted as a refusal.
const CRASH_ISOLATED: &[(&str, &str)] = &[];

const BENCH_TEST: &str = "native_backend_passes_the_tier_two_benchmark";

#[test]
fn native_backend_passes_the_tier_two_benchmark() {
    // Child mode: the parent re-execs the test binary with one case selected.
    if std::env::var_os("FERROCAD_BENCH_CHILD").is_some() {
        let backend = OcctBackend::new();
        let report = run_bench(&backend);
        println!("{}", report.render());
        report.assert_all("native OCCT (isolated case)");
        return;
    }

    let backend = OcctBackend::new();
    let skip: Vec<&str> = CRASH_ISOLATED.iter().map(|(id, _)| *id).collect();
    let mut report = run_bench_except(&backend, &skip);
    for (id, title) in CRASH_ISOLATED {
        report.cases.push(probe_case(id, title));
    }
    report.cases.sort_by(|left, right| left.id.cmp(right.id));
    println!("{}", report.render());
    report.assert_all("native OCCT");
}

/// Re-exec the test binary for one crash-prone case and convert its exit status
/// into a `CaseResult`: a clean exit is a pass, a normal test failure is a
/// `Fail`, and a signal is an `Aborted` (which fails the case: a kernel abort is
/// a regression, not an acceptable refusal).
fn probe_case(id: &'static str, title: &'static str) -> CaseResult {
    let executable = std::env::current_exe().expect("the current test executable");
    let status = std::process::Command::new(executable)
        .args(["--exact", BENCH_TEST, "--nocapture"])
        .env("FERROCAD_BENCH_CHILD", "1")
        .env("FERROCAD_BENCH_CASE", id)
        .status()
        .unwrap_or_else(|error| panic!("could not spawn the isolated {id} case: {error}"));

    if status.success() {
        CaseResult {
            id,
            title,
            expectation: Expectation::MayRefuse,
            build: StepResult {
                outcome: StepOutcome::Pass,
                detail: Some("ran in an isolated child process".to_string()),
            },
            invariants: pass(),
            downstream: pass(),
            round_trip: pass(),
        }
    } else if let Some(code) = status.code() {
        CaseResult {
            id,
            title,
            expectation: Expectation::MayRefuse,
            build: StepResult {
                outcome: StepOutcome::Fail(format!(
                    "the isolated {id} case exited with status {code}"
                )),
                detail: None,
            },
            invariants: skipped(),
            downstream: skipped(),
            round_trip: skipped(),
        }
    } else {
        CaseResult {
            id,
            title,
            expectation: Expectation::MayRefuse,
            build: StepResult {
                outcome: StepOutcome::Aborted(format!(
                    "native process aborted (signal {})",
                    signal_name(&status)
                )),
                detail: None,
            },
            invariants: skipped(),
            downstream: skipped(),
            round_trip: skipped(),
        }
    }
}

fn pass() -> StepResult {
    StepResult {
        outcome: StepOutcome::Pass,
        detail: None,
    }
}

fn skipped() -> StepResult {
    StepResult {
        outcome: StepOutcome::Skipped,
        detail: None,
    }
}

#[cfg(unix)]
fn signal_name(status: &std::process::ExitStatus) -> String {
    status
        .signal()
        .map_or_else(|| "unknown".to_string(), |signal| signal.to_string())
}
