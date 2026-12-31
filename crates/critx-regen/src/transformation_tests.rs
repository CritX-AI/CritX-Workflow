//! Consumer-side B20 regressions. Fixtures are synthetic test cases, never
//! producer qualification or admission evidence. Main runs the integrated suite.
use super::*;
use regen_core::{ArtifactReader, BindingStorage, NeverCancel, contracts::Disposition};
use serde_json::{Value, json};

struct Identity {
    package: regen_build::PackageIdentity,
    descriptor: Vec<u8>,
    runtime: Vec<u8>,
}
impl Identity {
    fn observed() -> Self {
        // Match the owning native regression convention: hash the real running
        // test executable, not invented bytes purporting to be an implementation.
        let mut file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        let length = file.metadata().unwrap().len();
        let package = regen_build::PackageIdentity::from_reader(
            &mut file,
            length,
            Limits::bounded().stream_bytes,
            &NeverCancel,
        )
        .unwrap();
        let descriptor = regen_build::json::with_descriptor(&package, |descriptor| {
            regen_build::descriptor_json(descriptor, Limits::bounded().control_bytes)
        })
        .unwrap();
        let runtime = serde_json::to_vec(&json!({
            "compiled_test_executable_sha256": package.sha256(),
            "runtime_custody": "not_independently_qualified",
            "isolation": "trusted_in_process",
        }))
        .unwrap();
        Self {
            package,
            descriptor,
            runtime,
        }
    }
    fn view(&self) -> ExecutionIdentity<'_> {
        ExecutionIdentity {
            adapter_id: "regen-build",
            version: "2.2.0",
            package: &self.package,
            descriptor: &self.descriptor,
            runtime_closure: &self.runtime,
        }
    }
}
fn declaration(text: bool) -> Vec<u8> {
    let profile = BindingStorage::new(
        if text {
            "asset-inventory-and-opaque-copy"
        } else {
            "json-rfc8259-unique-utf8"
        },
        "1.0.0",
        regen_build::PROFILES_SHA256,
    )
    .unwrap();
    serde_json::to_vec(
        &regen_build::DeclarationStorage::new(
            "result",
            "primary",
            if text {
                "text/plain"
            } else {
                "application/json"
            },
            profile,
            65536,
        )
        .unwrap(),
    )
    .unwrap()
}
fn project_root() -> &'static [u8] {
    br#"{"format":"regen.project-config/1","fields":[{"name":"value","source":[],"missing":"reject"}],"unselected":"explicit_exclusion"}"#
}
fn run(kind: BuildNodeKind, sources: &[Source<'_>], config: &[u8]) -> Transformation {
    let identity = Identity::observed();
    transform(
        BaselineRequest {
            operation: BaselineOperation::Json(kind),
            inputs: sources,
            configuration: config,
            declaration: &declaration(false),
            request_id: "b20-source-regression",
        },
        &identity.view(),
        &Limits::bounded(),
    )
    .unwrap()
}
fn output(transformed: &Transformation) -> Vec<u8> {
    transformed
        .generation
        .get("result")
        .unwrap()
        .read_bytes(65536, &NeverCancel)
        .unwrap()
        .into_owned()
}

#[test]
fn ta01_presence_sensitive_roots_keep_exact_values_and_denominator() {
    for root in [b"false".as_slice(), b"null", b"0", br#""""#, b"[]", b"{}"] {
        let result = run(
            BuildNodeKind::Project,
            &[Source {
                id: "original",
                bytes: root,
            }],
            project_root(),
        );
        let mut expected = b"{\"value\":".to_vec();
        expected.extend_from_slice(root);
        expected.push(b'}');
        assert_eq!(output(&result), expected);
        assert_eq!(result.closure.source.digest(), regen_core::sha256(root));
        let Selection::Json(selection) = result.selection else {
            panic!("wrong native selection")
        };
        assert!(!selection.selected_occurrences.is_empty());
        assert_eq!(selection.sources, ["original"]);
    }
}

#[test]
fn ta02_ta03_exact_number_lexemes_and_original_crlf_are_not_reencoded() {
    let original = b" {\"a\":9007199254740993,\"b\":1.00e+2}\r\n";
    let result = run(
        BuildNodeKind::Project,
        &[Source {
            id: "original",
            bytes: original,
        }],
        project_root(),
    );
    assert_eq!(
        output(&result),
        br#"{"value":{"a":9007199254740993,"b":1.00e+2}}"#
    );
    assert_eq!(result.closure.source.digest(), regen_core::sha256(original));
    let Selection::Json(selection) = &result.selection else {
        panic!("wrong selection")
    };
    assert!(selection.lexical_loss.contains("not preserved"));
    let report: Value = serde_json::from_str(result.evaluation.get()).unwrap();
    assert_eq!(report["independent_semantics"], "not_run");
    assert_eq!(report["round_trip"], "not_run");
    assert_eq!(report["coverage"], "not_claimed");
    assert_eq!(report["input_isolation"], "not_enforced");
    assert_eq!(report["assurance"], "not_claimed");
    assert_eq!(report["installation"], "not_attempted");
}

#[test]
fn ta04_duplicate_keys_reject_without_last_wins_or_provider_completion() {
    let identity = Identity::observed();
    for original in [
        br#"{"a":false,"a":true}"#.as_slice(),
        br#"{"a":null,"\u0061":0}"#,
    ] {
        let failure = match transform(
            BaselineRequest {
                operation: BaselineOperation::Json(BuildNodeKind::Project),
                inputs: &[Source {
                    id: "original",
                    bytes: original,
                }],
                configuration: project_root(),
                declaration: &declaration(false),
                request_id: "duplicate-original",
            },
            &identity.view(),
            &Limits::bounded(),
        ) {
            Ok(_) => panic!("duplicate key admitted"),
            Err(failure) => failure,
        };
        assert_eq!(failure.error.disposition, Disposition::InvalidInput);
        assert!(failure.provider_diagnostics.is_empty());
        assert!(failure.error.offset.is_some());
    }
}

#[test]
fn equal_content_occurrences_and_original_collect_order_remain_distinct() {
    let config = br#"{"format":"regen.collect-config/1","input_roles":["input"],"order":"invocation_input_order","flatten":"one_sequence_level","missing":"reject"}"#;
    let result = run(
        BuildNodeKind::Collect,
        &[
            Source {
                id: "left",
                bytes: b"[false,null]",
            },
            Source {
                id: "right",
                bytes: b"[false,null]",
            },
        ],
        config,
    );
    assert_eq!(output(&result), b"[false,null,false,null]");
    let Selection::Json(selection) = result.selection else {
        panic!("wrong selection")
    };
    assert_eq!(selection.sources, ["left", "right"]);
    assert!(
        selection
            .selected_occurrences
            .iter()
            .any(|occurrence| occurrence.source == 0)
    );
    assert!(
        selection
            .selected_occurrences
            .iter()
            .any(|occurrence| occurrence.source == 1)
    );
}

#[test]
fn changed_selection_preserves_native_exclusion_not_whole_input_equivalence() {
    let original = br#"{"keep":false,"discard":null}"#;
    let config = br#"{"format":"regen.select-config/1","paths":[[{"kind":"key","key":"keep"}]],"missing":"reject"}"#;
    let result = run(
        BuildNodeKind::Select,
        &[Source {
            id: "original",
            bytes: original,
        }],
        config,
    );
    assert_eq!(output(&result), b"[false]");
    let Selection::Json(selection) = result.selection else {
        panic!("wrong selection")
    };
    assert!(!selection.excluded_occurrences.is_empty());
    assert!(selection.lexical_loss.contains("no whole-input inverse"));
}

#[test]
fn text_extraction_retains_unicode_source_spans_and_does_not_coerce_false() {
    let identity = Identity::observed();
    let source = br#"{"selected":"\u00e9\n","other":false}"#;
    let config = br#"[{"kind":"key","key":"selected"}]"#;
    let result = transform(
        BaselineRequest {
            operation: BaselineOperation::ExtractText,
            inputs: &[Source {
                id: "input",
                bytes: source,
            }],
            configuration: config,
            declaration: &declaration(true),
            request_id: "text-original",
        },
        &identity.view(),
        &Limits::bounded(),
    )
    .unwrap();
    assert_eq!(output(&result), "é\n".as_bytes());
    let Selection::Text(selection) = result.selection else {
        panic!("wrong selection")
    };
    assert_eq!(selection.source_sha256, regen_core::sha256(source));
    assert_eq!(
        &source[selection.start as usize..selection.end as usize],
        br#""\u00e9\n""#
    );
    let false_source = br#"{"selected":false}"#;
    let failure = match transform(
        BaselineRequest {
            operation: BaselineOperation::ExtractText,
            inputs: &[Source {
                id: "input",
                bytes: false_source,
            }],
            configuration: config,
            declaration: &declaration(true),
            request_id: "text-false",
        },
        &identity.view(),
        &Limits::bounded(),
    ) {
        Ok(_) => panic!("false coerced to string"),
        Err(failure) => failure,
    };
    assert_eq!(failure.error.disposition, Disposition::InvalidInput);
}

#[test]
fn text_port_identity_is_not_silently_renamed() {
    let identity = Identity::observed();
    let result = transform(
        BaselineRequest {
            operation: BaselineOperation::ExtractText,
            inputs: &[Source {
                id: "caller-original",
                bytes: br#""text""#,
            }],
            configuration: b"{}",
            declaration: &declaration(true),
            request_id: "wrong-port",
        },
        &identity.view(),
        &Limits::bounded(),
    );
    assert!(matches!(
        result,
        Err(EvaluationFailure {
            error: Error {
                code: "text_inputs",
                ..
            },
            ..
        })
    ));
}

#[test]
fn original_configuration_declaration_implementation_and_resources_are_bound() {
    let identity = Identity::observed();
    let config = project_root();
    let declaration = declaration(false);
    let result = transform(
        BaselineRequest {
            operation: BaselineOperation::Json(BuildNodeKind::Project),
            inputs: &[Source {
                id: "original",
                bytes: b"false",
            }],
            configuration: config,
            declaration: &declaration,
            request_id: "original-bindings",
        },
        &identity.view(),
        &Limits::bounded(),
    )
    .unwrap();
    assert_eq!(
        result.closure.configuration.digest(),
        regen_core::sha256(config)
    );
    result.closure.with_resources(|resources| {
        assert_eq!(
            regen_build::resource_closure_sha256(resources).unwrap(),
            resources.closure_sha256.0
        );
        let original_declaration = resources
            .resources
            .iter()
            .find(|resource| resource.artifact.role.0 == regen_build::OUTPUT_DECLARATION_ROLE)
            .unwrap();
        assert_eq!(
            original_declaration.artifact.sha256.0,
            regen_core::sha256(&declaration)
        );
        assert!(
            resources
                .resources
                .iter()
                .any(|resource| resource.artifact.sha256.0 == regen_build::COMMON_SCHEMA_SHA256)
        );
        assert!(
            resources
                .resources
                .iter()
                .any(|resource| resource.artifact.sha256.0 == regen_build::PROFILES_SHA256)
        );
    });
    let report: Value = serde_json::from_str(result.evaluation.get()).unwrap();
    let implementation = &report["nodes"][0]["implementation"];
    assert_eq!(implementation["package_sha256"], identity.package.sha256());
    assert_eq!(
        implementation["descriptor_sha256"],
        regen_core::sha256(&identity.descriptor)
    );
    assert_eq!(
        implementation["runtime_closure_sha256"],
        regen_core::sha256(&identity.runtime)
    );
}

fn binary_metadata(bytes: &[u8]) -> ArtifactStorage {
    ArtifactStorage::capture(
        "opaque-original",
        "input",
        "application/octet-stream",
        BindingStorage::new(
            "asset-inventory-and-opaque-copy",
            "1.0.0",
            regen_build::PROFILES_SHA256,
        )
        .unwrap(),
        bytes,
    )
    .unwrap()
}

#[test]
fn ad10_native_reader_keeps_raw_binary_and_exact_original_identity() {
    let original = [0x00, 0xff, 0x0a, 0x22, 0x5c];
    let metadata = binary_metadata(&original);
    let reader = supplied_reader(
        &[SuppliedArtifact {
            metadata: &metadata,
            bytes: &original,
        }],
        &Limits::bounded(),
    )
    .unwrap();
    metadata.with_view(|artifact| {
        let mut actual = [0; 5];
        assert_eq!(reader.read_at(artifact, 0, &mut actual).unwrap(), 5);
        assert_eq!(actual, original);
        assert_eq!(reader.read_at(artifact, 5, &mut actual).unwrap(), 0);
    });
    let altered = [0x00, 0xfe, 0x0a, 0x22, 0x5c];
    assert!(
        supplied_reader(
            &[SuppliedArtifact {
                metadata: &metadata,
                bytes: &altered
            }],
            &Limits::bounded()
        )
        .is_err()
    );
}

#[test]
fn ta18_missing_or_changed_role_and_duplicate_identity_never_resolve_by_hash() {
    let bytes = b"false";
    let metadata = binary_metadata(bytes);
    let reader = supplied_reader(
        &[SuppliedArtifact {
            metadata: &metadata,
            bytes,
        }],
        &Limits::bounded(),
    )
    .unwrap();
    let foreign = ArtifactStorage::capture(
        "foreign",
        "input",
        "application/octet-stream",
        metadata.profile().clone(),
        bytes,
    )
    .unwrap();
    foreign.with_view(|artifact| {
        assert!(matches!(
            reader.read_at(artifact, 0, &mut [0; 8]),
            Err(regen_core::ReadError::UnknownHandle)
        ))
    });
    metadata.with_view(|artifact| {
        let role = regen_core::contracts::Id("different-role");
        let altered = regen_core::contracts::ArtifactRef {
            role: &role,
            ..*artifact
        };
        assert!(matches!(
            reader.read_at(&altered, 0, &mut [0; 8]),
            Err(regen_core::ReadError::ChangedBytes)
        ));
    });
    assert!(
        supplied_reader(
            &[
                SuppliedArtifact {
                    metadata: &metadata,
                    bytes
                },
                SuppliedArtifact {
                    metadata: &metadata,
                    bytes
                }
            ],
            &Limits::bounded()
        )
        .is_err()
    );
}

#[test]
fn supplied_byte_and_population_limits_apply_before_reader_construction() {
    let original = [0; 64];
    let metadata = binary_metadata(&original);
    let mut limits = Limits::bounded();
    limits.input_resource_bytes = 63;
    assert!(
        supplied_reader(
            &[SuppliedArtifact {
                metadata: &metadata,
                bytes: &original
            }],
            &limits
        )
        .is_err()
    );
    limits = Limits::bounded();
    limits.artifacts = 1;
    limits.resources = 1;
    let artifacts = [SuppliedArtifact {
        metadata: &metadata,
        bytes: &original,
    }; 3];
    assert!(supplied_reader(&artifacts, &limits).is_err());
}

#[test]
fn serialized_plan_cannot_relax_any_native_host_ceiling() {
    let host = Limits::bounded();
    assert!(admit_plan_limits(&host, &host).is_ok());
    // Native limit fields are serialized only in this test to exercise every
    // contract field without maintaining a second handpicked denominator.
    let source = serde_json::to_value(host).unwrap();
    for field in source.as_object().unwrap().keys() {
        let mut selected_host = source.clone();
        selected_host[field] = json!(1);
        let selected_host: Limits = serde_json::from_value(selected_host).unwrap();
        assert!(
            admit_plan_limits(&host, &selected_host).is_err(),
            "{field} relaxed"
        );
    }
}

#[test]
fn malformed_and_duplicate_plan_fail_without_registered_provider_activity() {
    let registry = ProviderRegistry::default();
    for bytes in [
        b"{}".as_slice(),
        br#"{"format":"regen.build-plan/1","format":"regen.build-plan/1"}"#,
    ] {
        assert!(
            evaluate_plan(
                bytes,
                "original-plan",
                &[],
                &registry,
                &Limits::bounded(),
                &NeverCancel
            )
            .is_err()
        );
        assert!(registry.provider_diagnostics().is_empty());
    }
}

#[test]
fn host_ceiling_failure_and_cancel_do_not_manufacture_assurance_attempt() {
    let registry = ProviderRegistry::default();
    let mut limits = Limits::bounded();
    limits.control_bytes = 1;
    assert!(
        evaluate_assurance(
            b"{}",
            "original-assurance",
            &[],
            &registry,
            &limits,
            &NeverCancel
        )
        .is_err()
    );
    struct Cancelled;
    impl Cancellation for Cancelled {
        fn is_cancelled(&self) -> bool {
            true
        }
    }
    assert!(
        evaluate_assurance(
            b"{}",
            "original-assurance",
            &[],
            &registry,
            &Limits::bounded(),
            &Cancelled
        )
        .is_err()
    );
    assert!(registry.provider_diagnostics().is_empty());
}

#[test]
fn native_failure_diagnostics_and_phase_are_retained_without_reclassification() {
    let identity = Identity::observed();
    let limits = Limits::bounded();
    let original = br#"{"selected":false}"#;
    let config = br#"[{"kind":"key","key":"selected"}]"#;
    let declared = declaration(true);
    let source = Document::parse(original, &limits).unwrap();
    let configuration = Document::parse(config, &limits).unwrap();
    let declaration_document = Document::parse(&declared, &limits).unwrap();
    let native = baseline::extract_text(
        &source,
        &configuration,
        &declaration_document,
        "same-native-failure",
        &identity.view(),
        &limits,
    )
    .err()
    .unwrap();
    let adapted = transform(
        BaselineRequest {
            operation: BaselineOperation::ExtractText,
            inputs: &[Source {
                id: "input",
                bytes: original,
            }],
            configuration: config,
            declaration: &declared,
            request_id: "same-native-failure",
        },
        &identity.view(),
        &limits,
    )
    .err()
    .unwrap();
    assert_eq!(adapted.error.code, native.error.code);
    assert_eq!(adapted.error.disposition, native.error.disposition);
    assert_eq!(adapted.error.offset, native.error.offset);
    assert_eq!(
        format!("{:?}", adapted.error.phase),
        format!("{:?}", native.error.phase)
    );
    assert_eq!(
        adapted
            .provider_diagnostics
            .report_json(limits.report_bytes)
            .unwrap(),
        native
            .provider_diagnostics
            .report_json(limits.report_bytes)
            .unwrap()
    );
    assert!(!adapted.provider_diagnostics.is_empty());
}

#[test]
fn native_output_ceiling_does_not_return_partial_transformation() {
    let identity = Identity::observed();
    let declared = regen_build::DeclarationStorage::new(
        "result",
        "primary",
        "application/json",
        BindingStorage::new(
            "json-rfc8259-unique-utf8",
            "1.0.0",
            regen_build::PROFILES_SHA256,
        )
        .unwrap(),
        1,
    )
    .unwrap();
    let declared = serde_json::to_vec(&declared).unwrap();
    let failure = transform(
        BaselineRequest {
            operation: BaselineOperation::Json(BuildNodeKind::Project),
            inputs: &[Source {
                id: "original",
                bytes: b"false",
            }],
            configuration: project_root(),
            declaration: &declared,
            request_id: "bounded-output",
        },
        &identity.view(),
        &Limits::bounded(),
    )
    .err()
    .unwrap();
    assert_ne!(failure.error.disposition, Disposition::Completed);
}

#[test]
fn receipt_verification_does_not_promote_json_or_completed_baseline_to_assurance() {
    for report in [
        b"{}".as_slice(),
        br#"{"format":"unknown.receipt/1","passed":true}"#,
        br#"{"format":"regen.db.verification/1","passed":true}"#,
        br#"{"format":"regen.assurance/1","passed":true}"#,
    ] {
        assert!(
            verify_receipt(report, b"{}", b"{}", &[], &Limits::bounded(), &NeverCancel).is_err()
        );
    }
    let transformed = run(
        BuildNodeKind::Project,
        &[Source {
            id: "original",
            bytes: b"false",
        }],
        project_root(),
    );
    assert!(
        verify_receipt(
            transformed.evaluation.get().as_bytes(),
            b"{}",
            b"{}",
            &[],
            &Limits::bounded(),
            &NeverCancel
        )
        .is_err()
    );
    assert!(
        verify_receipt(
            &transformed.generation.inventory_json().unwrap(),
            b"{}",
            b"{}",
            &[],
            &Limits::bounded(),
            &NeverCancel
        )
        .is_err()
    );
}
