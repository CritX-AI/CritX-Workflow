#ifndef SUPERVISOR_H
#define SUPERVISOR_H

#include <stdbool.h>
#include <stdint.h>

/* Synthetic host model: these values require vehicle-level derivation. */
#define AUTO_SCHEMA UINT16_C(2)
#define AUTO_MAX_AGE_MS UINT32_C(30)
#define AUTO_MAX_SEQ_STEP UINT32_C(16)

typedef struct {
    uint32_t capture_ms;
    uint32_t sequence;
    uint32_t boot_epoch;
    uint16_t schema;
    bool authentication_valid;
    bool path_healthy;
} auto_packet;

typedef struct {
    bool initialized;
    uint32_t last_sequence;
    uint32_t expected_epoch;
} auto_receiver;

typedef enum {
    AUTO_PRIMARY = 0,
    AUTO_MRM = 1,
    AUTO_PRIMARY_MRM = 2,
    AUTO_EMERGENCY_REQUEST = 3
} auto_mode;

typedef struct {
    auto_receiver primary;
    auto_receiver fallback;
    auto_mode mode;
} auto_supervisor;

/* Initialization is permitted only while vehicle motion is inhibited. */
void auto_init(auto_supervisor *state, uint32_t primary_epoch,
               uint32_t fallback_epoch);
bool auto_accept(auto_receiver *receiver, const auto_packet *packet,
                 uint32_t now_ms);
auto_mode auto_step(auto_supervisor *state, const auto_packet *primary,
                    const auto_packet *fallback, uint32_t now_ms);

#endif
