//! The document's failure JSON and the shell's view describe the same value.
//!
//! The Python bindings return `ferrocad_core::present::failure_json`; the shell decodes
//! the same bytes into `FailureView`. The two live in crates that cannot see each other
//! (the bindings must not pull the stage into the interpreter), so this round-trip is the
//! pin that keeps their shapes in step.

use ferrocad_core::present;
use ferrocad_types::{InvalidReason, OperationFailure, Recovery, StandardFailureRecord};
use ferrocad_shell_api::types::{FailureAction, FailureView};

#[test]
fn the_core_failure_json_decodes_into_the_shell_view() {
    let domain = OperationFailure::InvalidGeometry {
        reason: InvalidReason::RadiusExceedsLocalCurvature,
        recover: Recovery::ReduceRadius { max: 4.5 },
    };
    let view: FailureView =
        serde_json::from_str(&present::failure_json("Fillet", &domain)).expect("domain decodes");
    assert_eq!(view.object, "Fillet");
    assert!(!view.offers_report());
    assert!(matches!(
        view.actions().as_slice(),
        [FailureAction::ReduceRadius { max }] if (*max - 4.5).abs() < 1e-9
    ));

    let adjust = OperationFailure::InvalidGeometry {
        reason: InvalidReason::FilletOnFilletEdge,
        recover: Recovery::AdjustExistingFillet {
            fillet: "Fillet".to_string(),
        },
    };
    let view: FailureView =
        serde_json::from_str(&present::failure_json("Fillet001", &adjust)).expect("adjust decodes");
    assert!(!view.offers_report());
    assert!(matches!(
        view.actions().as_slice(),
        [FailureAction::AdjustExistingFillet { fillet }] if fillet == "Fillet"
    ));

    let kernel = OperationFailure::Kernel(StandardFailureRecord {
        operation: "fillet",
        message: "OCCT raised".to_string(),
        kernel: "OCCT",
    });
    let view: FailureView =
        serde_json::from_str(&present::failure_json("Fillet", &kernel)).expect("kernel decodes");
    assert!(view.offers_report());
    assert_eq!(view.actions(), vec![FailureAction::Report]);
    assert!(view.report().contains("OCCT raised"));
}
