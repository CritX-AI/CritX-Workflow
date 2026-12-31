// SPDX-License-Identifier: Apache-2.0
#ifndef MON_STUB_H
#define MON_STUB_H
#include "monitor.h"

typedef struct {
    uint32_t now, exit_status;
    unsigned int subscribed[4], subs, registrations, pipes, events, stale_events, stamps, count;
    unsigned int tables, loads, gets, releases;
    uint16_t event_mid[8], event_ids[12], fail_event;
    char init_message[48];
    bool locked, alternate_table, fail_info;
    MonHousekeeping reports[8];
    CFE_Status_t registration, create_pipe, subscribe, receive, msg_init, msg_size, msg_id, fcn_code;
    CFE_Status_t table_register, load, get_address, release_address, event_status, transmit;
} MonHost;
extern MonHost host;
void Host_Reset(void);
void Host_Queue(uint16_t mid, uint32_t now, uint16_t counter, size_t size);
#endif
