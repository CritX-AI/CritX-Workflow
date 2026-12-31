#ifndef SATELLITE_MONITOR_H
#define SATELLITE_MONITOR_H
#include <stdbool.h>
#include <stdint.h>
/* Illustrative requirements, not flight-qualified limits. */
#define SAT_MAX_AGE_MS UINT32_C(100)
#define SAT_MAX_HOLD_MS UINT32_C(500)
#define SAT_PRIMARY_RECOVERY UINT8_C(3)
typedef struct { uint32_t sequence; uint32_t acquired_ms; bool present; bool crc_ok; bool qualified; } SatFrame;
typedef enum { SAT_PRIMARY, SAT_SECONDARY, SAT_HOLD_REQUEST, SAT_SAFE_REQUEST } SatDecision;
typedef struct { bool seen; uint32_t last_sequence; } SatChannel;
typedef struct {
    SatChannel primary;
    SatChannel secondary;
    uint8_t primary_streak;
    bool holding;
    uint32_t hold_started_ms;
    bool safe_latched;
    SatDecision decision;
} SatMonitor;
void sat_monitor_init(SatMonitor *monitor);
SatDecision sat_monitor_step(SatMonitor *monitor, uint32_t now_ms, SatFrame primary, SatFrame secondary);
typedef enum { DEP_EMPTY, DEP_VERIFIED, DEP_ARMED, DEP_ACTIVE, DEP_COMMITTED, DEP_ROLLED_BACK, DEP_REJECTED } DeployState;
typedef struct { DeployState state; uint32_t installed_version; uint32_t candidate_version; uint8_t healthy_windows; } Deployment;
void deployment_init(Deployment *deployment, uint32_t installed_version);
bool deployment_stage(Deployment *deployment, uint32_t candidate_version, bool signature_ok, bool digest_ok, bool compatible);
bool deployment_arm(Deployment *deployment, bool independent_evidence_acceptance, bool safe_window);
bool deployment_activate(Deployment *deployment, bool two_person_authorization, bool fallback_ready);
bool deployment_observe(Deployment *deployment, bool health_ok, bool version_matches);
#endif
