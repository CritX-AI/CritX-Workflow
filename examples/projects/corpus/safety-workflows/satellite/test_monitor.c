#include "monitor.h"
#include <assert.h>
#include <stddef.h>
#include <stdio.h>
#include <stdint.h>
static SatFrame good(uint32_t sequence, uint32_t time) { const SatFrame f = {sequence, time, true, true, true}; return f; }
static SatFrame missing(void) { const SatFrame f = {0U, 0U, false, false, false}; return f; }
static void test_replay_failover_recovery(void)
{
    SatMonitor m; sat_monitor_init(&m);
    assert(sat_monitor_step(&m, 0U, good(1U,0U),good(1U,0U)) == SAT_SECONDARY);
    assert(sat_monitor_step(&m, 50U, good(2U,50U),good(2U,50U)) == SAT_SECONDARY);
    assert(sat_monitor_step(&m, 100U, good(3U,100U),good(3U,100U)) == SAT_PRIMARY);
    /* Transport envelope advances; the acquisition sequence does not. */
    assert(sat_monitor_step(&m, 150U, good(3U,150U),good(4U,150U)) == SAT_SECONDARY);
    assert(sat_monitor_step(&m, 200U, good(4U,200U),good(5U,200U)) == SAT_SECONDARY);
    assert(sat_monitor_step(&m, 250U, good(5U,250U),good(6U,250U)) == SAT_SECONDARY);
    assert(sat_monitor_step(&m, 300U, good(6U,300U),good(7U,300U)) == SAT_PRIMARY);
    puts("PASS test_replay_failover_recovery");
}
static void test_boundaries_quality_order(void)
{
    SatMonitor m; SatFrame f; sat_monitor_init(&m);
    assert(sat_monitor_step(&m, 100U,missing(),good(1U,0U)) == SAT_SECONDARY);
    assert(sat_monitor_step(&m, 101U,missing(),good(2U,0U)) == SAT_HOLD_REQUEST);
    assert(sat_monitor_step(&m, 102U,missing(),good(2U,103U)) == SAT_HOLD_REQUEST);
    f=good(2U,103U); f.crc_ok=false;
    assert(sat_monitor_step(&m,103U,missing(),f)==SAT_HOLD_REQUEST);
    f=good(2U,104U); f.qualified=false;
    assert(sat_monitor_step(&m,104U,missing(),f)==SAT_HOLD_REQUEST);
    assert(sat_monitor_step(&m,105U,missing(),good(2U,105U))==SAT_SECONDARY);
    assert(sat_monitor_step(&m,106U,missing(),good(1U,106U))==SAT_HOLD_REQUEST);
    assert(sat_monitor_step(&m,107U,missing(),good(UINT32_C(0x80000002),107U))==SAT_HOLD_REQUEST);
    assert(sat_monitor_step(NULL,108U,missing(),missing())==SAT_SAFE_REQUEST);
    puts("PASS test_boundaries_quality_order");
}
static void test_wrap_and_latched_safe(void)
{
    SatMonitor m; sat_monitor_init(&m);
    assert(sat_monitor_step(&m,UINT32_MAX-25U,missing(),good(UINT32_MAX,UINT32_MAX-50U))==SAT_SECONDARY);
    assert(sat_monitor_step(&m,25U,missing(),good(0U,0U))==SAT_SECONDARY);
    sat_monitor_init(&m);
    assert(sat_monitor_step(&m,UINT32_MAX-200U,missing(),missing())==SAT_HOLD_REQUEST);
    assert(sat_monitor_step(&m,298U,missing(),missing())==SAT_HOLD_REQUEST);
    assert(sat_monitor_step(&m,299U,missing(),missing())==SAT_SAFE_REQUEST);
    assert(sat_monitor_step(&m,300U,good(1U,300U),good(1U,300U))==SAT_SAFE_REQUEST);
    puts("PASS test_wrap_and_latched_safe");
}
static void test_exhaustive_invalid_inputs(void)
{
    uint32_t mask;
    for(mask=0U;mask<8U;mask++) {
        SatMonitor m; SatFrame f=good(1U,0U); sat_monitor_init(&m);
        f.present=(mask & 1U)!=0U; f.crc_ok=(mask & 2U)!=0U; f.qualified=(mask & 4U)!=0U;
        assert(sat_monitor_step(&m,0U,missing(),f)==((mask==7U)?SAT_SECONDARY:SAT_HOLD_REQUEST));
    }
    puts("PASS test_exhaustive_invalid_inputs");
}
static void test_deployment_gates(void)
{
    Deployment d; uint32_t mask;
    for(mask=0U;mask<8U;mask++) {
        deployment_init(&d,7U);
        assert(!deployment_activate(&d,true,true));
        assert(deployment_stage(&d,8U,(mask&1U)!=0U,(mask&2U)!=0U,(mask&4U)!=0U)==(mask==7U));
    }
    deployment_init(&d,7U); assert(!deployment_stage(&d,7U,true,true,true));
    deployment_init(&d,7U); assert(!deployment_stage(&d,6U,true,true,true));
    deployment_init(&d,7U); assert(deployment_stage(&d,8U,true,true,true));
    assert(!deployment_arm(&d,false,true)); assert(!deployment_arm(&d,true,false));
    assert(deployment_arm(&d,true,true)); assert(!deployment_activate(&d,false,true));
    assert(!deployment_activate(&d,true,false)); assert(deployment_activate(&d,true,true));
    assert(deployment_observe(&d,true,true)); assert(d.installed_version==7U);
    assert(deployment_observe(&d,true,true)); assert(d.state==DEP_ACTIVE);
    assert(deployment_observe(&d,true,true)); assert(d.state==DEP_COMMITTED); assert(d.installed_version==8U);
    assert(!deployment_observe(&d,true,true));
    puts("PASS test_deployment_gates");
}
static void test_failed_trial_rolls_back(void)
{
    Deployment d; uint32_t mask;
    for(mask=0U;mask<3U;mask++) {
        deployment_init(&d,7U); assert(deployment_stage(&d,8U,true,true,true));
        assert(deployment_arm(&d,true,true)); assert(deployment_activate(&d,true,true));
        assert(!deployment_observe(&d,(mask&1U)!=0U,(mask&2U)!=0U));
        assert(d.state==DEP_ROLLED_BACK); assert(d.installed_version==7U);
    }
    assert(!deployment_stage(NULL,8U,true,true,true));
    puts("PASS test_failed_trial_rolls_back");
}
int main(void)
{
    test_replay_failover_recovery(); test_boundaries_quality_order(); test_wrap_and_latched_safe();
    test_exhaustive_invalid_inputs(); test_deployment_gates(); test_failed_trial_rolls_back();
    puts("6 satellite host test groups passed; no target qualification or real deployment performed.");
    return 0;
}
