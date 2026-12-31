#![forbid(unsafe_code)]
use critx_runners::engine::{EngineError, EvidenceLimits, EvidenceRequirements};

#[test]
fn retained_bodies_obey_the_same_pre_effect_agreement() {
    let agreement = EvidenceRequirements {
        maximum_object_bytes: 4,
        maximum_total_bytes: 6,
        maximum_objects: 2,
    };
    let backend = EvidenceLimits {
        maximum_object_bytes: 4,
        maximum_total_bytes: 6,
        maximum_objects: 2,
    };
    assert!(backend.admit(agreement).is_ok());
    assert!(
        agreement
            .check([b"abc".as_slice(), b"def".as_slice()])
            .is_ok()
    );
    for bodies in [
        vec![b"abcde".as_slice()],
        vec![b"abcd".as_slice(), b"efg".as_slice()],
        vec![b"a".as_slice(), b"b".as_slice(), b"c".as_slice()],
    ] {
        assert!(matches!(
            agreement.check(bodies),
            Err(EngineError::Capacity(_))
        ));
    }
}

#[test]
fn native_handler_and_registered_reconciler_share_one_bounded_agreement() {
    let handler = EvidenceRequirements {
        maximum_object_bytes: 1024,
        maximum_total_bytes: 4096,
        maximum_objects: 3,
    };
    let reconciler = EvidenceRequirements {
        maximum_object_bytes: 2048,
        maximum_total_bytes: 3072,
        maximum_objects: 2,
    };
    let agreement = handler.union(reconciler);
    assert!(agreement.covers(handler).is_ok());
    assert!(agreement.covers(reconciler).is_ok());
    assert_eq!(agreement.maximum_objects, 3);
    assert!(matches!(
        handler.covers(reconciler),
        Err(EngineError::Capacity(_))
    ));
    assert!(EvidenceLimits::POSTGRES.admit(agreement).is_ok());
    assert!(
        EvidenceLimits::POSTGRES
            .admit(EvidenceRequirements {
                maximum_object_bytes: 8 * 1024 * 1024 + 1,
                maximum_total_bytes: 9 * 1024 * 1024,
                maximum_objects: 1
            })
            .is_err()
    );
    assert!(
        EvidenceLimits::POSTGRES
            .admit(EvidenceRequirements {
                maximum_total_bytes: u64::MAX,
                ..agreement
            })
            .is_err()
    );
    assert!(
        EvidenceLimits::POSTGRES
            .admit(EvidenceRequirements {
                maximum_objects: usize::MAX,
                ..agreement
            })
            .is_err()
    );
}
