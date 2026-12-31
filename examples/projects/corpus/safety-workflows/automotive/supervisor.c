#include "supervisor.h"

#include <stddef.h>

void auto_init(auto_supervisor *state, uint32_t primary_epoch,
               uint32_t fallback_epoch)
{
    if (state != NULL) {
        state->primary = (auto_receiver){false, UINT32_C(0), primary_epoch};
        state->fallback = (auto_receiver){false, UINT32_C(0), fallback_epoch};
        state->mode = AUTO_PRIMARY;
    }
}

bool auto_accept(auto_receiver *receiver, const auto_packet *packet,
                 uint32_t now_ms)
{
    uint32_t age;
    uint32_t step;
    if ((receiver == NULL) || (packet == NULL)) {
        return false;
    }
    /* Unsigned subtraction supports a single modular clock wrap. Accepted
       histories must be younger than half the counter range. */
    age = now_ms - packet->capture_ms;
    if ((!packet->authentication_valid) || (!packet->path_healthy) ||
        (packet->schema != AUTO_SCHEMA) ||
        (packet->boot_epoch != receiver->expected_epoch) ||
        (age > AUTO_MAX_AGE_MS)) {
        return false;
    }
    if (receiver->initialized) {
        step = packet->sequence - receiver->last_sequence;
        if ((step == UINT32_C(0)) || (step > AUTO_MAX_SEQ_STEP)) {
            return false;
        }
    }
    receiver->last_sequence = packet->sequence;
    receiver->initialized = true;
    return true;
}

auto_mode auto_step(auto_supervisor *state, const auto_packet *primary,
                    const auto_packet *fallback, uint32_t now_ms)
{
    bool primary_ok;
    bool fallback_ok;
    if (state == NULL) {
        return AUTO_EMERGENCY_REQUEST;
    }
    primary_ok = auto_accept(&state->primary, primary, now_ms);
    fallback_ok = auto_accept(&state->fallback, fallback, now_ms);
    /* Select the surviving channel for MRM. Do not trust a recovered channel
       or restore normal driving without an assessed, inhibited restart. */
    switch (state->mode) {
    case AUTO_PRIMARY:
        if ((!primary_ok) && (!fallback_ok)) {
            state->mode = AUTO_EMERGENCY_REQUEST;
        } else if (!primary_ok) {
            state->mode = AUTO_MRM;
        } else if (!fallback_ok) {
            state->mode = AUTO_PRIMARY_MRM;
        } else {
            /* Both paths remain valid. */
        }
        break;
    case AUTO_MRM:
        if (!fallback_ok) {
            state->mode = AUTO_EMERGENCY_REQUEST;
        }
        break;
    case AUTO_PRIMARY_MRM:
        if (!primary_ok) {
            state->mode = AUTO_EMERGENCY_REQUEST;
        }
        break;
    case AUTO_EMERGENCY_REQUEST:
        break;
    default:
        state->mode = AUTO_EMERGENCY_REQUEST;
        break;
    }
    return state->mode;
}
