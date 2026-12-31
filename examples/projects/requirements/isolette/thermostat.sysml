package <'ISOLETTE'> 'Thermostat decisions' {
    requirement <'REQ_MA_1'> 'Clear on initialization' {
        doc /* Emit off in Init, regardless of the previous command. */
        attribute 'source' = "isolette/sysml/Monitor.sysml:465-471 (REQ-MA-1)";
        attribute 'rationale' = "Discard any remembered alarm when starting.";
    }
    requirement <'REQ_MA_2'> 'Signal an excursion' {
        doc /* In Normal, emit on outside the closed alarm interval. */
        attribute 'source' = "isolette/sysml/Monitor.sysml:473-482 (REQ-MA-2)";
        attribute 'rationale' = "A reading beyond either limit needs attention independently of heat control.";
    }
    requirement <'REQ_MA_3'> 'Remember a boundary reading' {
        doc /* In Normal, keep the previous alarm command when the sample equals either limit. This exercise represents temperature as whole degrees Celsius in signed 32-bit integers. The lower alarm limit is 35 to 39 °C and the upper limit is 36 to 40 °C. The lower limit may equal the upper limit. An active alarm clears only at a reading strictly inside the interval. The dispatch proofs bound samples and ordered heater targets to −20 through 60 °C. */
        attribute 'source' = "isolette/sysml/Monitor.sysml:484-499 (REQ-MA-3)";
        attribute 'rationale' = "A sample that has only returned to the limit need not indicate recovery.";
    }
    requirement <'REQ_MA_4'> 'Clear after recovery' {
        doc /* In Normal, emit off strictly between the two alarm endpoints. */
        attribute 'source' = "isolette/sysml/Monitor.sysml:501-512 (REQ-MA-4)";
        attribute 'rationale' = "Retire the warning once the sample is inside both limits.";
    }
    requirement <'REQ_MA_5'> 'Announce monitor failure' {
        doc /* Emit on in Failed, independently of the sample and heater. */
        attribute 'source' = "isolette/sysml/Monitor.sysml:514-520 (REQ-MA-5)";
        attribute 'rationale' = "A failed monitor cannot vouch for the measured temperature.";
    }
    requirement <'REQ_MHS_1'> 'Start with no heat' {
        doc /* Emit off in Init, even if the previous command requested heat. */
        attribute 'source' = "isolette/sysml/Regulate.sysml:470-474 (REQ-MHS-1)";
        attribute 'rationale' = "Avoid energizing the heater during initialization.";
    }
    requirement <'REQ_MHS_2'> 'Request heat below target' {
        doc /* In Normal, emit on below the lower desired endpoint. */
        attribute 'source' = "isolette/sysml/Regulate.sysml:476-481 (REQ-MHS-2)";
        attribute 'rationale' = "A cold chamber needs heat input.";
    }
    requirement <'REQ_MHS_3'> 'Remove heat above target' {
        doc /* In Normal, emit off above the upper desired endpoint. */
        attribute 'source' = "isolette/sysml/Regulate.sysml:483-488 (REQ-MHS-3)";
        attribute 'rationale' = "Continued heating would increase an excursion.";
    }
    requirement <'REQ_MHS_4'> 'Hold heat within target' {
        doc /* In Normal, repeat the previous heater command throughout the closed desired interval. */
        attribute 'source' = "isolette/sysml/Regulate.sysml:490-498 (REQ-MHS-4)";
        attribute 'rationale' = "Avoid switching on every sample inside the desired interval.";
    }
    requirement <'REQ_MHS_5'> 'Stop heating on failure' {
        doc /* Emit off in Failed, even when the previous command was on. */
        attribute 'source' = "isolette/sysml/Regulate.sysml:500-504 (REQ-MHS-5)";
        attribute 'rationale' = "A failed regulator cannot judge when to stop heating.";
    }
}
