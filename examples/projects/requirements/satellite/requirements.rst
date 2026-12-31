.. _SAT-SRS:

Software requirements
=====================

.. req::
   :id: SAT-R01
   :scope: isolated host demonstrator
   :status: host-tested; target qualification open

   Reject repeated or backward acquisition sequences despite a valid packet CRC.

.. req::
   :id: SAT-R02
   :scope: isolated host demonstrator
   :status: host-tested; target qualification open

   Accept only present, CRC-valid, qualified samples with age at most 100 ms and forward sequence progress.

.. req::
   :id: SAT-R03
   :scope: isolated host demonstrator
   :status: host-tested; target qualification open

   Require three consecutive accepted primary frames before returning to the primary source.

.. req::
   :id: SAT-R04
   :scope: isolated host demonstrator
   :status: host-tested; target qualification open

   Request safe mode at 500 ms continuous hold and latch the request until controlled initialization.

.. req::
   :id: SAT-R05
   :scope: isolated host demonstrator
   :status: host-tested; target qualification open

   Handle counter wrap within documented half-range timing and ordering assumptions.

.. req::
   :id: SAT-R06
   :scope: isolated host demonstrator
   :status: host-tested; target qualification open

   Reject all invalid combinations of presence, CRC and qualification flags.

.. req::
   :id: SAT-R07
   :scope: isolated host demonstrator
   :status: host-tested; target qualification open

   Prevent candidate activation until authenticity, digest, compatibility, evidence, safe-window, dual-authorization and fallback gates succeed.

.. req::
   :id: SAT-R08
   :scope: isolated host demonstrator
   :status: host-tested; target qualification open

   Retain installed version during trial; commit after three healthy windows, or request rollback on health or identity failure.

.. req::
   :id: SAT-R09
   :scope: deterministic Python causal toy model, not actual flight driver
   :status: host-tested; real driver diagnosis open

   Demonstrate that a poll before DMA completion can replay a valid old acquisition and that explicit ownership rejects that modeled schedule.

.. _SAT-EVD:

Recorded runs
=============

.. run::
   :id: satellite
   :domain: space
   :started_utc: 2026-11-06T19:32:19.638795+00:00
   :completed_utc: 2026-11-06T19:32:19.816628+00:00
   :exit_code: 0
   :status: passed

.. _SAT-VER:

Verification cases
==================

.. test::
   :id: test_replay_failover_recovery
   :verifies: SAT-R01; SAT-R03
   :passed: satellite

.. test::
   :id: test_boundaries_quality_order
   :verifies: SAT-R01; SAT-R02
   :passed: satellite

.. test::
   :id: test_wrap_and_latched_safe
   :verifies: SAT-R04; SAT-R05
   :passed: satellite

.. test::
   :id: test_exhaustive_invalid_inputs
   :verifies: SAT-R06
   :passed: satellite

.. test::
   :id: test_deployment_gates
   :verifies: SAT-R07; SAT-R08
   :passed: satellite

.. test::
   :id: test_failed_trial_rolls_back
   :verifies: SAT-R08
   :passed: satellite

.. test::
   :id: test_descriptor_interleaving
   :verifies: SAT-R09
   :passed: satellite
