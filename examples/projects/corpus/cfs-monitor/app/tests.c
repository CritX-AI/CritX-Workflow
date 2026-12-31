// SPDX-License-Identifier: Apache-2.0
#include "stub.h"
#include <stdio.h>
#include <string.h>

#define CHECK(expr) do { if (!(expr)) { puts(#expr); return 1; } } while (0)
static void request(uint32_t t) { Host_Queue(MON_REQUEST, t, 0U, sizeof(MonRequest)); }
static void sample(uint16_t id, uint32_t t, uint16_t n) { Host_Queue(id, t, n, sizeof(MonSample)); }
static void command(uint16_t code) { Host_Queue(MON_COMMAND, 0U, code, sizeof(MonRequest)); }
int main(int argc, char **argv)
{
    CHECK(argc == 2);
    if (strcmp(argv[1], "REQ-MON-1") == 0) {
        MON_AppMain();
        CHECK(host.registrations == 1U && host.pipes == 1U && host.subs == 4U);
        CHECK(host.subscribed[0] == MON_REQUEST && host.subscribed[1] == MON_COMMAND);
        CHECK(host.subscribed[2] == MON_A && host.subscribed[3] == MON_B);
        CHECK(host.events == 1U && host.event_ids[0] == MON_INIT_EVENT && strcmp(host.init_message, "Monitor 1.0") == 0);
    } else if (strcmp(argv[1], "REQ-MON-2") == 0) {
        Host_Queue(MON_A, 5U, 1U, sizeof(MonSample)-1U);
        sample(0x84fU, 5U, 1U);
        Host_Queue(MON_B, 5U, 1U, sizeof(MonSample)+1U);
        Host_Queue(MON_REQUEST, 5U, 0U, sizeof(MonRequest)+1U);
        Host_Queue(MON_REQUEST, 5U, 0U, sizeof(MonRequest)-1U);
        Host_Queue(MON_COMMAND, 5U, MON_NOOP, sizeof(MonRequest)-1U);
        request(10U); MON_AppMain();
        CHECK(host.count == 1U && host.reports[0].stale == 2U);
        CHECK(host.reports[0].commands == 0U && host.reports[0].errors == 1U);
    } else if (strcmp(argv[1], "REQ-MON-3") == 0) {
        host.now = UINT32_MAX-3U;
        request(1U); request(2U); request(5U); request(6U); MON_AppMain();
        CHECK(host.count == 4U && host.reports[0].stale == 0U && host.reports[1].stale == 1U);
        CHECK(host.reports[2].stale == 1U && host.reports[3].stale == 2U);
    } else if (strcmp(argv[1], "REQ-MON-3-refresh") == 0) {
        sample(MON_A, 4U, 1U); request(9U); request(10U); MON_AppMain();
        CHECK(host.count == 2U && host.reports[0].stale == 0U && host.reports[1].stale == 2U);
    } else if (strcmp(argv[1], "REQ-MON-4") == 0) {
        sample(MON_A, 0U, 65534U); request(0U);
        sample(MON_A, 1U, 2U); request(1U);
        sample(MON_A, 2U, 7U); request(2U);
        sample(MON_A, 3U, 7U); request(3U); MON_AppMain();
        CHECK(host.count == 4U && host.reports[0].suspect == 0U);
        CHECK(host.reports[1].suspect == 0U);
        CHECK(host.reports[2].suspect == 1U && host.reports[3].suspect == 0U);
    } else if (strcmp(argv[1], "REQ-MON-5") == 0) {
        request(6U); request(7U); sample(MON_A, 8U, 0U); request(9U); request(14U); MON_AppMain();
        CHECK(host.stale_events == 3U && host.event_mid[0] == MON_A && host.event_mid[1] == MON_A && host.event_mid[2] == MON_B);
        CHECK(host.count == 4U && host.reports[2].stale == 0U);
    } else if (strcmp(argv[1], "REQ-MON-5-invalid") == 0) {
        request(6U); Host_Queue(MON_A, 7U, 1U, sizeof(MonSample)-1U); request(8U); MON_AppMain();
        CHECK(host.count == 2U && host.stale_events == 1U && host.reports[1].stale == 1U);
    } else if (strcmp(argv[1], "REQ-MON-6") == 0) {
        command(MON_NOOP); command(MON_NOOP); command(99U);
        sample(MON_B, 5U, 8U); sample(MON_B, 6U, 11U); request(6U); MON_AppMain();
        CHECK(host.count == 1U && host.stamps == 1U && host.reports[0].header.stamp == 6U);
        CHECK(host.reports[0].header.msg.mid == MON_HK && host.reports[0].stale == 1U && host.reports[0].suspect == 1U);
        CHECK(host.reports[0].commands == 2U && host.reports[0].errors == 1U);
    } else if (strcmp(argv[1], "REQ-MON-7-init") == 0) {
        CFE_Status_t *const failures[] = { &host.registration, &host.create_pipe, &host.table_register,
            &host.load, &host.msg_init, &host.get_address, &host.subscribe, &host.release_address };
        for (size_t i = 0U; i < sizeof(failures)/sizeof(failures[0]); ++i) {
            Host_Reset(); *failures[i] = -1; request(1U); MON_AppMain();
            CHECK(host.exit_status == CFE_ES_RunStatus_APP_ERROR && host.count == 0U && host.events == 0U);
        }
        Host_Reset(); host.table_register = CFE_TBL_WARN_DUPLICATE; request(1U); MON_AppMain();
        CHECK(host.exit_status == CFE_ES_RunStatus_APP_ERROR && host.loads == 0U);
        Host_Reset(); host.get_address = CFE_TBL_ERR_NEVER_LOADED; request(1U); MON_AppMain();
        CHECK(host.exit_status == CFE_ES_RunStatus_APP_ERROR && host.subs == 0U && host.releases == 1U && !host.locked);
    } else if (strcmp(argv[1], "REQ-MON-7-receive") == 0) {
        CFE_Status_t *const failures[] = { &host.receive, &host.msg_id, &host.msg_size };
        for (size_t i = 0U; i < sizeof(failures)/sizeof(failures[0]); ++i) {
            Host_Reset(); *failures[i] = -1; request(1U); MON_AppMain();
            CHECK(host.exit_status == CFE_ES_RunStatus_APP_ERROR && host.count == 0U && !host.locked);
        }
    } else if (strcmp(argv[1], "REQ-MON-8") == 0) {
        command(MON_NOOP); command(99U);
        Host_Queue(MON_COMMAND, 0U, MON_RESET, sizeof(MonRequest)+1U);
        request(0U); command(MON_RESET); request(0U); MON_AppMain();
        CHECK(host.count == 2U && host.reports[0].commands == 1U && host.reports[0].errors == 2U);
        CHECK(host.reports[1].commands == 0U && host.reports[1].errors == 0U);
        CHECK(host.events == 3U && host.event_ids[1] == MON_NOOP_EVENT && host.event_ids[2] == MON_RESET_EVENT);
        Host_Reset(); host.fcn_code = -1; command(MON_RESET); request(0U); MON_AppMain();
        CHECK(host.count == 1U && host.reports[0].errors == 1U && host.events == 1U);
    } else if (strcmp(argv[1], "REQ-MON-9") == 0) {
        host.alternate_table = true;
        host.get_address = CFE_TBL_INFO_UPDATED;
        host.release_address = CFE_TBL_INFO_UPDATED;
        sample(0x852U, 1U, 1U); sample(0x852U, 2U, 3U); request(4U); request(5U); MON_AppMain();
        CHECK(host.tables == 1U && host.loads == 1U && host.gets == 5U && host.releases == host.gets && !host.locked);
        CHECK(host.subscribed[2] == 0x852U && host.count == 2U);
        CHECK(host.reports[0].stale == 0U && host.reports[0].suspect == 1U && host.reports[1].stale == 1U);
        CHECK(host.exit_status == CFE_ES_RunStatus_APP_EXIT);
        const CFE_Status_t registered[] = { CFE_TBL_INFO_RECOVERED_TBL, CFE_TBL_WARN_NOT_CRITICAL };
        for (size_t i = 0U; i < sizeof(registered)/sizeof(registered[0]); ++i) {
            Host_Reset(); host.table_register = registered[i]; request(6U); MON_AppMain();
            CHECK(host.count == 1U && host.loads == 1U && host.reports[0].stale == 1U);
        }
    } else if (strcmp(argv[1], "REQ-MON-10-event") == 0) {
        host.fail_event = MON_STALE_EVENT;
        host.event_status = -1;
        request(6U); request(7U); sample(MON_A, 8U, 1U); request(8U); MON_AppMain();
        CHECK(host.count == 3U && host.reports[0].send_errors == 1U && host.reports[0].stale == 1U);
        CHECK(host.reports[2].send_errors == 1U && host.reports[2].stale == 0U && host.stale_events == 1U);
        CHECK(host.reports[2].errors == 0U);
    } else if (strcmp(argv[1], "REQ-MON-10-info") == 0) {
        host.fail_info = true;
        host.event_status = -1;
        request(0U); command(MON_NOOP); request(0U); command(MON_RESET); request(0U); MON_AppMain();
        CHECK(host.events == 3U && host.count == 3U && host.reports[0].send_errors == 1U);
        CHECK(host.reports[1].commands == 1U && host.reports[1].errors == 0U && host.reports[1].send_errors == 2U);
        CHECK(host.reports[2].commands == 0U && host.reports[2].errors == 0U && host.reports[2].send_errors == 3U);
    } else if (strcmp(argv[1], "REQ-MON-10-packet") == 0) {
        host.transmit = -1;
        request(1U); sample(MON_A, 4U, 1U); request(9U); MON_AppMain();
        CHECK(host.count == 1U && host.stamps == 2U && host.reports[0].send_errors == 1U && host.reports[0].stale == 0U);
        CHECK(host.reports[0].errors == 0U);
    } else { return 2; }
    return 0;
}
