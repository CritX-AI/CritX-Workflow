#include "supervisor.h"

#include <assert.h>
#include <stddef.h>
#include <stdio.h>

static auto_packet packet(uint32_t sequence, uint32_t capture, uint32_t epoch)
{
    const auto_packet p = {capture, sequence, epoch, AUTO_SCHEMA, true, true};
    return p;
}

static void nominal(void)
{
    auto_supervisor s;
    auto_packet p = packet(UINT32_C(1), UINT32_C(100), UINT32_C(7));
    auto_packet f = packet(UINT32_C(1), UINT32_C(100), UINT32_C(8));
    auto_init(&s, UINT32_C(7), UINT32_C(8));
    assert(auto_step(&s, &p, &f, UINT32_C(100)) == AUTO_PRIMARY);
}

static void freshness_boundary(void)
{
    auto_receiver r = {false, UINT32_C(0), UINT32_C(7)};
    auto_packet p = packet(UINT32_C(1), UINT32_C(100), UINT32_C(7));
    assert(auto_accept(&r, &p, UINT32_C(130)));
    p.sequence++;
    assert(!auto_accept(&r, &p, UINT32_C(131)));
    assert(r.last_sequence == UINT32_C(1));
}

static void replay_and_sequence_window(void)
{
    auto_receiver r = {false, UINT32_C(0), UINT32_C(7)};
    auto_packet p = packet(UINT32_C(1), UINT32_C(100), UINT32_C(7));
    assert(auto_accept(&r, &p, UINT32_C(100)));
    assert(!auto_accept(&r, &p, UINT32_C(100)));
    p.sequence = UINT32_C(17);
    assert(auto_accept(&r, &p, UINT32_C(100)));
    p.sequence = UINT32_C(34);
    assert(!auto_accept(&r, &p, UINT32_C(100)));
    p.sequence = UINT32_C(16);
    assert(!auto_accept(&r, &p, UINT32_C(100)));
}

static void contract_rejection(void)
{
    auto_receiver r = {false, UINT32_C(0), UINT32_C(7)};
    auto_packet p = packet(UINT32_C(1), UINT32_C(100), UINT32_C(7));
    p.authentication_valid = false;
    assert(!auto_accept(&r, &p, UINT32_C(100)));
    assert(!r.initialized);
    p.authentication_valid = true;
    p.path_healthy = false;
    assert(!auto_accept(&r, &p, UINT32_C(100)));
    p.path_healthy = true;
    p.schema++;
    assert(!auto_accept(&r, &p, UINT32_C(100)));
    p.schema = AUTO_SCHEMA;
    p.boot_epoch++;
    assert(!auto_accept(&r, &p, UINT32_C(100)));
    p.boot_epoch = UINT32_C(7);
    assert(auto_accept(&r, &p, UINT32_C(100)));
}

static void modular_counters(void)
{
    auto_receiver r = {false, UINT32_C(0), UINT32_C(7)};
    auto_packet p = packet(UINT32_MAX, UINT32_MAX - UINT32_C(10), UINT32_C(7));
    assert(auto_accept(&r, &p, UINT32_C(10)));
    p.sequence = UINT32_C(0);
    assert(auto_accept(&r, &p, UINT32_C(11)));
    p.sequence = UINT32_C(1);
    p.capture_ms = UINT32_C(12);
    assert(!auto_accept(&r, &p, UINT32_C(11)));
}

static void failover_and_latch(void)
{
    auto_supervisor s;
    auto_packet p = packet(UINT32_C(1), UINT32_C(100), UINT32_C(7));
    auto_packet f = packet(UINT32_C(1), UINT32_C(100), UINT32_C(8));
    auto_init(&s, UINT32_C(7), UINT32_C(8));
    assert(auto_step(&s, &p, &f, UINT32_C(100)) == AUTO_PRIMARY);
    f.sequence++;
    f.capture_ms = UINT32_C(110);
    assert(auto_step(&s, &p, &f, UINT32_C(110)) == AUTO_MRM);
    p.sequence++;
    p.capture_ms = UINT32_C(120);
    f.sequence++;
    f.capture_ms = UINT32_C(120);
    assert(auto_step(&s, &p, &f, UINT32_C(120)) == AUTO_MRM);
    p.sequence++;
    p.capture_ms = UINT32_C(131);
    f.sequence++;
    f.capture_ms = UINT32_C(100);
    assert(auto_step(&s, &p, &f, UINT32_C(131)) == AUTO_EMERGENCY_REQUEST);
    p.sequence++;
    p.capture_ms = UINT32_C(140);
    f.sequence++;
    f.capture_ms = UINT32_C(140);
    assert(auto_step(&s, &p, &f, UINT32_C(140)) == AUTO_EMERGENCY_REQUEST);
}

static void fallback_loss_with_good_primary(void)
{
    auto_supervisor s;
    auto_packet p = packet(UINT32_C(1), UINT32_C(100), UINT32_C(7));
    auto_packet f = packet(UINT32_C(1), UINT32_C(110), UINT32_C(8));
    auto_init(&s, UINT32_C(7), UINT32_C(8));
    assert(auto_step(&s, &p, NULL, UINT32_C(100)) == AUTO_PRIMARY_MRM);
    p.sequence++;
    p.capture_ms = UINT32_C(110);
    assert(auto_step(&s, &p, &f, UINT32_C(110)) == AUTO_PRIMARY_MRM);
    f.sequence++;
    f.capture_ms = UINT32_C(120);
    assert(auto_step(&s, &p, &f, UINT32_C(120)) == AUTO_EMERGENCY_REQUEST);
    auto_init(&s, UINT32_C(7), UINT32_C(8));
    assert(auto_step(&s, NULL, NULL, UINT32_C(100)) == AUTO_EMERGENCY_REQUEST);
    assert(auto_step(NULL, &p, &p, UINT32_C(100)) == AUTO_EMERGENCY_REQUEST);
    assert(!auto_accept(NULL, &p, UINT32_C(100)));
}

static void repeated_fault_injection(void)
{
    uint32_t i;
    for (i = UINT32_C(0); i < UINT32_C(1024); i++) {
        auto_supervisor s;
        auto_packet p = packet(i, UINT32_C(100), UINT32_C(7));
        auto_packet f = packet(i, UINT32_C(100), UINT32_C(8));
        auto_init(&s, UINT32_C(7), UINT32_C(8));
        assert(auto_step(&s, &p, &f, UINT32_C(100)) == AUTO_PRIMARY);
        p.sequence++;
        p.authentication_valid = false;
        f.sequence++;
        assert(auto_step(&s, &p, &f, UINT32_C(110)) == AUTO_MRM);
        assert(s.primary.last_sequence == i);
    }
}

#define RUN(test) do { test(); (void)printf("PASS %s\n", #test); } while (false)

int main(void)
{
    RUN(nominal);
    RUN(freshness_boundary);
    RUN(replay_and_sequence_window);
    RUN(contract_rejection);
    RUN(modular_counters);
    RUN(failover_and_latch);
    RUN(fallback_loss_with_good_primary);
    RUN(repeated_fault_injection);
    (void)puts("8 test groups passed; fault sweep includes 1024 histories");
    return 0;
}
