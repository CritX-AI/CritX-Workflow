package <'SAT-SRS'> 'Software requirements' {
    requirement <'SAT-R01'> {
        doc /* Reject repeated or backward acquisition sequences despite a valid packet CRC. */
        attribute 'scope' = "isolated host demonstrator";
        attribute 'status' = "host-tested; target qualification open";
    }
    requirement <'SAT-R02'> {
        doc /* Accept only present, CRC-valid, qualified samples with age at most 100 ms and forward sequence progress. */
        attribute 'scope' = "isolated host demonstrator";
        attribute 'status' = "host-tested; target qualification open";
    }
    requirement <'SAT-R03'> {
        doc /* Require three consecutive accepted primary frames before returning to the primary source. */
        attribute 'scope' = "isolated host demonstrator";
        attribute 'status' = "host-tested; target qualification open";
    }
    requirement <'SAT-R04'> {
        doc /* Request safe mode at 500 ms continuous hold and latch the request until controlled initialization. */
        attribute 'scope' = "isolated host demonstrator";
        attribute 'status' = "host-tested; target qualification open";
    }
    requirement <'SAT-R05'> {
        doc /* Handle counter wrap within documented half-range timing and ordering assumptions. */
        attribute 'scope' = "isolated host demonstrator";
        attribute 'status' = "host-tested; target qualification open";
    }
    requirement <'SAT-R06'> {
        doc /* Reject all invalid combinations of presence, CRC and qualification flags. */
        attribute 'scope' = "isolated host demonstrator";
        attribute 'status' = "host-tested; target qualification open";
    }
    requirement <'SAT-R07'> {
        doc /* Prevent candidate activation until authenticity, digest, compatibility, evidence, safe-window, dual-authorization and fallback gates succeed. */
        attribute 'scope' = "isolated host demonstrator";
        attribute 'status' = "host-tested; target qualification open";
    }
    requirement <'SAT-R08'> {
        doc /* Retain installed version during trial; commit after three healthy windows, or request rollback on health or identity failure. */
        attribute 'scope' = "isolated host demonstrator";
        attribute 'status' = "host-tested; target qualification open";
    }
    requirement <'SAT-R09'> {
        doc /* Demonstrate that a poll before DMA completion can replay a valid old acquisition and that explicit ownership rejects that modeled schedule. */
        attribute 'scope' = "deterministic Python causal toy model, not actual flight driver";
        attribute 'status' = "host-tested; real driver diagnosis open";
    }
}
package <'SAT-EVD'> 'Recorded runs';
package <'SAT-VER'> 'Verification cases' {
    verification <'test_replay_failover_recovery'> {
        objective {
            verify 'SAT-SRS'::'SAT-R01';
            verify 'SAT-SRS'::'SAT-R03';
        }
    }
    verification <'test_boundaries_quality_order'> {
        objective {
            verify 'SAT-SRS'::'SAT-R01';
            verify 'SAT-SRS'::'SAT-R02';
        }
    }
    verification <'test_wrap_and_latched_safe'> {
        objective {
            verify 'SAT-SRS'::'SAT-R04';
            verify 'SAT-SRS'::'SAT-R05';
        }
    }
    verification <'test_exhaustive_invalid_inputs'> {
        objective {
            verify 'SAT-SRS'::'SAT-R06';
        }
    }
    verification <'test_deployment_gates'> {
        objective {
            verify 'SAT-SRS'::'SAT-R07';
            verify 'SAT-SRS'::'SAT-R08';
        }
    }
    verification <'test_failed_trial_rolls_back'> {
        objective {
            verify 'SAT-SRS'::'SAT-R08';
        }
    }
    verification <'test_descriptor_interleaving'> {
        objective {
            verify 'SAT-SRS'::'SAT-R09';
        }
    }
}
