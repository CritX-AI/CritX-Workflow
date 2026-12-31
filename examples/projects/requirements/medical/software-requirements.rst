.. _MED-SRS:

Software requirements
=====================

.. req::
   :id: MED-SW-001
   :scope: software
   :status: proposed

   Reject frame age above 2000 microseconds and timestamps in the future.

.. req::
   :id: MED-SW-002
   :scope: software
   :status: proposed

   Accept only the current scan identifier and acquisition epoch.

.. req::
   :id: MED-SW-003
   :scope: software
   :status: proposed

   Reject repeated or out-of-order sequence values.

.. req::
   :id: MED-SW-004
   :scope: software
   :status: proposed

   Require strictly advancing capture timestamps within the acquisition.

.. req::
   :id: MED-SW-005
   :scope: software
   :status: proposed

   Accept exact modulo-u32 sequence wrap when time advances.

.. req::
   :id: MED-SW-006
   :scope: software
   :status: proposed

   Accept only 256-sample metadata with at most four saturated samples; reject inconsistent counts.

.. req::
   :id: MED-SW-007
   :scope: software
   :status: proposed

   Reject failed transport integrity or open interlock status.

.. req::
   :id: MED-SW-008
   :scope: software
   :status: proposed

   Latch all frame rejection until a separately authorized new acquisition.

.. req::
   :id: MED-SW-009
   :scope: software
   :status: proposed

   Avoid arithmetic overflow and invalid subtraction at timestamp limits.

.. req::
   :id: MED-OS-001
   :scope: software-adapter
   :status: proposed

   Convert valid POSIX timespec values to integer microseconds with explicit floor semantics.

.. req::
   :id: MED-OS-002
   :scope: software-adapter
   :status: proposed

   Reject invalid timespec fields and null output.

.. req::
   :id: MED-OS-003
   :scope: software-adapter
   :status: proposed

   Reject conversion overflow without overwriting output.

.. req::
   :id: MED-OS-004
   :scope: host-smoke-only
   :status: proposed

   Read a nondecreasing host monotonic clock in the smoke test.

.. _MED-EVD:

Recorded runs
=============

.. run::
   :id: medical
   :domain: medical
   :started_utc: 2026-11-06T19:32:19.941791+00:00
   :completed_utc: 2026-11-06T19:32:20.002456+00:00
   :exit_code: 77
   :status: unavailable

.. _MED-VER:

Verification cases
==================

.. test::
   :id: age_boundary
   :verifies: MED-SW-001

.. test::
   :id: identity_and_epoch
   :verifies: MED-SW-002

.. test::
   :id: repeated_frame
   :verifies: MED-SW-003

.. test::
   :id: monotonic_capture
   :verifies: MED-SW-004

.. test::
   :id: sequence_wrap
   :verifies: MED-SW-005

.. test::
   :id: frame_shape_and_saturation
   :verifies: MED-SW-006

.. test::
   :id: transport_and_interlock
   :verifies: MED-SW-007

.. test::
   :id: failure_is_latched
   :verifies: MED-SW-008

.. test::
   :id: integer_extremes
   :verifies: MED-SW-009

.. test::
   :id: clock_units_and_floor
   :verifies: MED-OS-001
   :passed: medical

.. test::
   :id: clock_input_validation
   :verifies: MED-OS-002
   :passed: medical

.. test::
   :id: clock_overflow_preserves_output
   :verifies: MED-OS-003
   :passed: medical

.. test::
   :id: posix_clock_smoke
   :verifies: MED-OS-004
   :passed: medical
