# Host evidence and outstanding assurance

Synthetic demonstration. Host observations are not certification, target timing evidence, or deployment authorization.

| Component | Run status | Named host tests | Requirement links observed |
|---|---|---:|---:|
| satellite | passed (exit 0) | 7 | 9/9 |
| automotive | passed (exit 0) | 8 | 8/8 |
| medical | passed (exit 0) | 13 | 13/13 |
| amr | passed (exit 0) | 18 | 9/9 |

## Requirement trace

A link records a named host test observation only. It does not judge whether the requirement or test is sufficient.

| Domain | Requirement | Test names | Observation |
|---|---|---|---|
| space | SAT-R01 | test_replay_failover_recovery, test_boundaries_quality_order | HOST_TEST_OBSERVED |
| space | SAT-R02 | test_boundaries_quality_order | HOST_TEST_OBSERVED |
| space | SAT-R03 | test_replay_failover_recovery | HOST_TEST_OBSERVED |
| space | SAT-R04 | test_wrap_and_latched_safe | HOST_TEST_OBSERVED |
| space | SAT-R05 | test_wrap_and_latched_safe | HOST_TEST_OBSERVED |
| space | SAT-R06 | test_exhaustive_invalid_inputs | HOST_TEST_OBSERVED |
| space | SAT-R07 | test_deployment_gates | HOST_TEST_OBSERVED |
| space | SAT-R08 | test_deployment_gates, test_failed_trial_rolls_back | HOST_TEST_OBSERVED |
| space | SAT-R09 | test_descriptor_interleaving | HOST_TEST_OBSERVED |
| automotive | AUTO-SW-001 | nominal | HOST_TEST_OBSERVED |
| automotive | AUTO-SW-002 | freshness_boundary | HOST_TEST_OBSERVED |
| automotive | AUTO-SW-003 | replay_and_sequence_window | HOST_TEST_OBSERVED |
| automotive | AUTO-SW-004 | contract_rejection | HOST_TEST_OBSERVED |
| automotive | AUTO-SW-005 | modular_counters | HOST_TEST_OBSERVED |
| automotive | AUTO-SW-006 | failover_and_latch | HOST_TEST_OBSERVED |
| automotive | AUTO-SW-007 | fallback_loss_with_good_primary | HOST_TEST_OBSERVED |
| automotive | AUTO-SW-008 | repeated_fault_injection | HOST_TEST_OBSERVED |
| medical | MED-SW-001 | age_boundary | HOST_TEST_OBSERVED |
| medical | MED-SW-002 | identity_and_epoch | HOST_TEST_OBSERVED |
| medical | MED-SW-003 | repeated_frame | HOST_TEST_OBSERVED |
| medical | MED-SW-004 | monotonic_capture | HOST_TEST_OBSERVED |
| medical | MED-SW-005 | sequence_wrap | HOST_TEST_OBSERVED |
| medical | MED-SW-006 | frame_shape_and_saturation | HOST_TEST_OBSERVED |
| medical | MED-SW-007 | transport_and_interlock | HOST_TEST_OBSERVED |
| medical | MED-SW-008 | failure_is_latched | HOST_TEST_OBSERVED |
| medical | MED-SW-009 | integer_extremes | HOST_TEST_OBSERVED |
| medical | MED-OS-001 | clock_units_and_floor | HOST_TEST_OBSERVED |
| medical | MED-OS-002 | clock_input_validation | HOST_TEST_OBSERVED |
| medical | MED-OS-003 | clock_overflow_preserves_output | HOST_TEST_OBSERVED |
| medical | MED-OS-004 | posix_clock_smoke | HOST_TEST_OBSERVED |
| industrial_robot | AMR-R01 | test_boot_inhibits_motion, test_manual_reset_at_standstill | HOST_TEST_OBSERVED |
| industrial_robot | AMR-R02 | test_speed_and_payload_boundary | HOST_TEST_OBSERVED |
| industrial_robot | AMR-R03 | test_calculated_distance, test_distance_boundary, test_actual_speed_dominates_command, test_monotonic_clearance | HOST_TEST_OBSERVED |
| industrial_robot | AMR-R04 | test_stale_scanner_boundary, test_deadline_miss | HOST_TEST_OBSERVED |
| industrial_robot | AMR-R05 | test_no_automatic_restart, test_malformed_fail_closed, test_environment_interlocks | HOST_TEST_OBSERVED |
| industrial_robot | AMR-R06 | test_release_compatibility_and_maintenance | HOST_TEST_OBSERVED |
| industrial_robot | AMR-R07 | test_retirement_irreversible | HOST_TEST_OBSERVED |
| industrial_robot | AMR-R08 | test_out_of_domain_formula_rejected | HOST_TEST_OBSERVED |
| industrial_robot | AMR-R09 | test_public_metrics_reproducible, test_public_metrics_missing_exposure_unknown, test_public_metrics_reject_unimplemented_correction | HOST_TEST_OBSERVED |

## Release decision

**BLOCKED**

- No trusted signature verifier or independent assessor approvals are installed in this demonstration.
- Target timing, hardware fault injection, system validation and deployment rehearsal evidence are absent.
- AI proposal missing reviewer
- AI proposal has not been approved
- AI proposal lacks an independent output check

## Change impact example

Changing the synthetic freshness threshold invalidates: SAT-ARCH-1, SAT-EVD-1, SAT-SRC-1, SAT-TEST-1.
The unchanged hazard and requirement remain unchanged; the architecture implementation, test and result must be reviewed or regenerated.

The JSON manifest includes content hashes and the tool environment. Hashes alone do not prove authorship, independent review, clock trust, append-only retention, or authenticity.
