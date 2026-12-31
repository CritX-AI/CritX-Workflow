# Check the endpoint and recovery

Trace `req_ma_3` in [the test source](../projects/corpus/isolette/crate/src/tests.rs) to the changed branch. With limits 35 and 39 °C, test both prior commands at both limits. With an active alarm, a sample of 38 °C must clear it. Inspect the equal-limit case separately in [monitor_dispatch](../projects/corpus/isolette/crate/src/proofs.rs).

The [new assertion failed on the old branch](../projects/corpus/isolette/regression.txt). All ten [nextest cases](../projects/corpus/isolette/delivery/nextest.xml) and all three [Kani harnesses](../projects/corpus/isolette/after/kani.txt) passed on the corrected source. These records concern the pinned implementation. No installed-system test ran.
