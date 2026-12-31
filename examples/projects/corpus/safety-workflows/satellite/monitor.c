#include "monitor.h"
#include <stddef.h>

static bool accept_frame(SatChannel *channel, uint32_t now_ms, SatFrame frame)
{
    const uint32_t age = now_ms - frame.acquired_ms;
    const uint32_t delta = frame.sequence - channel->last_sequence;
    const bool ordered = (!channel->seen) || ((delta != UINT32_C(0)) && (delta < UINT32_C(0x80000000)));
    const bool accepted = frame.present && frame.crc_ok && frame.qualified && (age <= SAT_MAX_AGE_MS) && ordered;
    if (accepted) {
        channel->last_sequence = frame.sequence;
        channel->seen = true;
    }
    return accepted;
}
void sat_monitor_init(SatMonitor *monitor)
{
    if (monitor != NULL) {
        const SatMonitor initial = {{false, 0U}, {false, 0U}, 0U, false, 0U, false, SAT_HOLD_REQUEST};
        *monitor = initial;
    }
}
SatDecision sat_monitor_step(SatMonitor *monitor, uint32_t now_ms, SatFrame primary, SatFrame secondary)
{
    bool primary_ok;
    bool secondary_ok;
    if (monitor == NULL) { return SAT_SAFE_REQUEST; }
    if (monitor->safe_latched) { return SAT_SAFE_REQUEST; }
    primary_ok = accept_frame(&monitor->primary, now_ms, primary);
    secondary_ok = accept_frame(&monitor->secondary, now_ms, secondary);
    if (primary_ok) {
        if (monitor->primary_streak < SAT_PRIMARY_RECOVERY) { monitor->primary_streak++; }
    } else { monitor->primary_streak = 0U; }
    if (primary_ok && (monitor->primary_streak == SAT_PRIMARY_RECOVERY)) {
        monitor->decision = SAT_PRIMARY;
        monitor->holding = false;
    } else if (secondary_ok) {
        monitor->decision = SAT_SECONDARY;
        monitor->holding = false;
    } else {
        if (!monitor->holding) {
            monitor->hold_started_ms = now_ms;
            monitor->holding = true;
        }
        if ((now_ms - monitor->hold_started_ms) >= SAT_MAX_HOLD_MS) {
            monitor->safe_latched = true;
            monitor->decision = SAT_SAFE_REQUEST;
        } else { monitor->decision = SAT_HOLD_REQUEST; }
    }
    return monitor->decision;
}
void deployment_init(Deployment *deployment, uint32_t installed_version)
{
    if (deployment != NULL) {
        deployment->state = DEP_EMPTY;
        deployment->installed_version = installed_version;
        deployment->candidate_version = installed_version;
        deployment->healthy_windows = 0U;
    }
}
bool deployment_stage(Deployment *deployment, uint32_t candidate_version, bool signature_ok, bool digest_ok, bool compatible)
{
    if ((deployment == NULL) || (deployment->state != DEP_EMPTY)) { return false; }
    if ((!signature_ok) || (!digest_ok) || (!compatible) || (candidate_version <= deployment->installed_version)) {
        deployment->state = DEP_REJECTED;
        return false;
    }
    deployment->candidate_version = candidate_version;
    deployment->state = DEP_VERIFIED;
    return true;
}
bool deployment_arm(Deployment *deployment, bool independent_evidence_acceptance, bool safe_window)
{
    if ((deployment == NULL) || (deployment->state != DEP_VERIFIED) || (!independent_evidence_acceptance) || (!safe_window)) { return false; }
    deployment->state = DEP_ARMED;
    return true;
}
bool deployment_activate(Deployment *deployment, bool two_person_authorization, bool fallback_ready)
{
    if ((deployment == NULL) || (deployment->state != DEP_ARMED) || (!two_person_authorization) || (!fallback_ready)) { return false; }
    deployment->state = DEP_ACTIVE;
    return true;
}
bool deployment_observe(Deployment *deployment, bool health_ok, bool version_matches)
{
    if ((deployment == NULL) || (deployment->state != DEP_ACTIVE)) { return false; }
    if ((!health_ok) || (!version_matches)) {
        deployment->state = DEP_ROLLED_BACK;
        return false;
    }
    deployment->healthy_windows++;
    if (deployment->healthy_windows == UINT8_C(3)) {
        deployment->installed_version = deployment->candidate_version;
        deployment->state = DEP_COMMITTED;
    }
    return true;
}
