// SPDX-License-Identifier: Apache-2.0
#ifndef MON_MONITOR_H
#define MON_MONITOR_H
#include "cfe.h"
#include "decision.h"

enum { MON_A = 0x0801, MON_B = 0x0802, MON_HK = 0x0803, MON_REQUEST = 0x1801,
       MON_COMMAND = 0x1802, MON_NOOP = 0, MON_RESET = 1,
       MON_STALE_EVENT = 1, MON_INIT_EVENT, MON_NOOP_EVENT, MON_RESET_EVENT };
#define MON_VERSION "1.0"
typedef struct { CFE_MSG_CommandHeader_t header; } MonRequest;
typedef struct { CFE_MSG_TelemetryHeader_t header; uint16_t counter; } MonSample;
typedef struct {
    CFE_MSG_TelemetryHeader_t header;
    uint8_t stale;
    uint8_t suspect;
    uint16_t commands;
    uint16_t errors;
    uint16_t send_errors;
} MonHousekeeping;
void MON_AppMain(void);
#endif
