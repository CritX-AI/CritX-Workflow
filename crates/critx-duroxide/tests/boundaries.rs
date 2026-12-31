#![allow(
    clippy::expect_used,
    reason = "isolated native-selection regression assertions"
)]
use critx_duroxide::NativeSelection;
use critx_wire::Digest;

fn selection(
    namespace: &str,
    url: &str,
    history: &[u8],
) -> critx_duroxide::Result<NativeSelection> {
    NativeSelection::new(
        url.to_owned(),
        namespace.to_owned(),
        Digest::from_bytes(b"native deployment"),
        Digest::from_bytes(history),
        "ledger".into(),
        "mission".into(),
        10,
    )
}
#[test]
fn native_namespace_has_no_sql_selection_surface() {
    for namespace in [
        "",
        "public",
        "critx_bad;DROP",
        "critx_a.b",
        "critx_a\"",
        "critx_UPPER",
        "user",
    ] {
        assert!(selection(namespace, "postgres://native", b"history").is_err());
    }
    assert!(selection("critx_fixture_a", "postgres://native", b"history").is_ok());
}
#[test]
fn connections_are_explicit_and_debug_redacted() {
    assert!(selection("critx_fixture", "sqlite:history.db", b"history").is_err());
    assert!(selection("critx_fixture", "", b"history").is_err());
    let selected = selection(
        "critx_fixture",
        "postgres://operator:secret@native/db",
        b"history",
    )
    .expect("native selection");
    assert!(!format!("{selected:?}").contains("secret"));
    assert!(!format!("{selected:?}").contains("postgres://"));
}
#[test]
fn retained_history_and_provider_binding_are_distinct() {
    let a = selection("critx_fixture_a", "postgres://native", b"history-a").expect("selection");
    let b = selection("critx_fixture_a", "postgres://native", b"history-b").expect("selection");
    let c = selection("critx_fixture_c", "postgres://native", b"history-a").expect("selection");
    assert_ne!(a.history(), b.history());
    assert_ne!(a.identity(), b.identity());
    assert_ne!(a.identity(), c.identity());
    assert_eq!(a.identity().version, "0.1.35");
}

#[test]
fn native_ledger_identity_cannot_cross_history_or_scope() {
    let first = selection("critx_fixture_a", "postgres://native", b"history-a").expect("selection");
    let replaced =
        selection("critx_fixture_a", "postgres://native", b"history-b").expect("selection");
    let native = |store: &str, mission: &str, selection: &NativeSelection| {
        critx_state::execution::provider_ledger_identity(store, mission, selection.identity())
            .expect("native identity")
    };
    let original = native("ledger", "mission", &first);
    assert_eq!(original, native("ledger", "mission", &first));
    assert_ne!(original, native("ledger", "mission", &replaced));
    assert_ne!(original, native("other-ledger", "mission", &first));
    assert_ne!(original, native("ledger", "other-mission", &first));
}

#[test]
fn pool_configuration_changes_native_history_identity_without_reading_environment() {
    let make = |maximum| {
        NativeSelection::new(
            "postgres://native/db".into(),
            "critx_fixture".into(),
            Digest::from_bytes(b"deployment"),
            Digest::from_bytes(b"history"),
            "ledger".into(),
            "mission".into(),
            maximum,
        )
    };
    assert!(make(0).is_err());
    assert!(make(257).is_err());
    assert_ne!(
        make(8).expect("bounded pool").identity(),
        make(10).expect("bounded pool").identity()
    );
    assert_eq!(make(8).expect("bounded pool").pool_max(), 8);
}
