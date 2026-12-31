// SPDX-License-Identifier: Apache-2.0
#include "monitor.h"
#include <string.h>

typedef struct {
    CFE_SB_PipeId_t pipe;
    CFE_TBL_Handle_t table;
    MonEntry entries[MON_COUNT];
    bool alarm[MON_COUNT];
    bool suspect[MON_COUNT];
    MonHousekeeping hk;
} Monitor;

static CFE_Status_t Mon_Subscribe(Monitor *app, const MonWatch *watches)
{
    const uint32_t start = CFE_TIME_GetMETseconds();
    CFE_Status_t rc = CFE_SB_Subscribe(CFE_SB_ValueToMsgId(MON_REQUEST), app->pipe);
    if (rc == CFE_SUCCESS) {
        rc = CFE_SB_Subscribe(CFE_SB_ValueToMsgId(MON_COMMAND), app->pipe);
    }
    for (size_t i = 0U; (i < MON_COUNT) && (rc == CFE_SUCCESS); ++i) {
        app->entries[i].last = start;
        rc = CFE_SB_Subscribe(CFE_SB_ValueToMsgId(watches[i].mid), app->pipe);
    }
    return rc;
}

static CFE_Status_t Mon_Init(Monitor *app)
{
    static const MonWatch defaults[MON_COUNT] = { { MON_A, 4U, 5U }, { MON_B, 2U, 9U } };
    CFE_Status_t rc = CFE_EVS_Register(NULL, 0U, CFE_EVS_EventFilter_BINARY);
    if (rc == CFE_SUCCESS) {
        rc = CFE_SB_CreatePipe(&app->pipe, 8U, "MON_HK_IN");
    }
    if (rc == CFE_SUCCESS) {
        rc = CFE_TBL_Register(&app->table, "Watches", sizeof(defaults), CFE_TBL_OPT_DEFAULT, NULL);
        /* These two registration results also supply a usable handle. */
        if ((rc == CFE_TBL_INFO_RECOVERED_TBL) || (rc == CFE_TBL_WARN_NOT_CRITICAL)) {
            rc = CFE_SUCCESS;
        }
    }
    if (rc == CFE_SUCCESS) {
        rc = CFE_TBL_Load(app->table, CFE_TBL_SRC_ADDRESS, defaults);
    }
    if (rc == CFE_SUCCESS) {
        rc = CFE_MSG_Init(CFE_MSG_PTR(app->hk.header), CFE_SB_ValueToMsgId(MON_HK), sizeof(app->hk));
    }
    return rc;
}

static void Mon_CountFailure(Monitor *app, CFE_Status_t rc)
{
    if (rc != CFE_SUCCESS) {
        ++app->hk.send_errors;
    }
}

static void Mon_Report(Monitor *app, const MonWatch *watches, uint32_t now)
{
    app->hk.stale = 0U;
    app->hk.suspect = 0U;
    for (size_t i = 0U; i < MON_COUNT; ++i) {
        const MonEntry entry = app->entries[i];
        const MonResult result = Mon_Check(watches[i], entry, now, entry.counter);
        if (result.stale) {
            ++app->hk.stale;
            if (!app->alarm[i]) {
                const CFE_Status_t rc = CFE_EVS_SendEvent(MON_STALE_EVENT, CFE_EVS_EventType_ERROR,
                                                          "No recent telemetry on MID %u", (unsigned int)watches[i].mid);
                Mon_CountFailure(app, rc);
                app->alarm[i] = true;
            }
        }
        if (app->suspect[i]) {
            ++app->hk.suspect;
        }
    }
    CFE_SB_TimeStampMsg(CFE_MSG_PTR(app->hk.header));
    Mon_CountFailure(app, CFE_SB_TransmitMsg(CFE_MSG_PTR(app->hk.header), true));
}

static void Mon_Command(Monitor *app, const CFE_MSG_Message_t *msg, CFE_MSG_Size_t size)
{
    CFE_MSG_FcnCode_t code;
    if ((size != sizeof(MonRequest)) || (CFE_MSG_GetFcnCode(msg, &code) != CFE_SUCCESS)) {
        ++app->hk.errors;
    } else if (code == MON_NOOP) {
        ++app->hk.commands;
        Mon_CountFailure(app, CFE_EVS_SendEvent(MON_NOOP_EVENT, CFE_EVS_EventType_INFORMATION, "Monitor no-op"));
    } else if (code == MON_RESET) {
        app->hk.commands = 0U;
        app->hk.errors = 0U;
        Mon_CountFailure(app, CFE_EVS_SendEvent(MON_RESET_EVENT, CFE_EVS_EventType_INFORMATION, "Counters reset"));
    } else {
        ++app->hk.errors;
    }
}

static CFE_Status_t Mon_Dispatch(Monitor *app, const MonWatch *watches, const CFE_SB_Buffer_t *packet)
{
    CFE_SB_MsgId_t id;
    CFE_MSG_Size_t size;
    CFE_Status_t rc = CFE_MSG_GetMsgId(&packet->Msg, &id);
    if (rc == CFE_SUCCESS) {
        rc = CFE_MSG_GetSize(&packet->Msg, &size);
    }
    if (rc == CFE_SUCCESS) {
        const CFE_SB_MsgId_Atom_t mid = CFE_SB_MsgIdToValue(id);
        const uint32_t now = CFE_TIME_GetMETseconds();
        if ((mid == MON_REQUEST) && (size == sizeof(MonRequest))) {
            Mon_Report(app, watches, now);
        } else if (mid == MON_COMMAND) {
            Mon_Command(app, &packet->Msg, size);
        } else if (size == sizeof(MonSample)) {
            for (size_t i = 0U; i < MON_COUNT; ++i) {
                if (mid == watches[i].mid) {
                    MonSample sample;
                    (void)memcpy(&sample, packet, sizeof(sample));
                    const MonResult result = Mon_Check(watches[i], app->entries[i], now, sample.counter);
                    app->suspect[i] = result.suspect;
                    app->entries[i] = (MonEntry){ now, sample.counter, true };
                    app->alarm[i] = false;
                }
            }
        } else {
            /* Wrong packet shape: do not refresh a watch. */
        }
    }
    return rc;
}

/* Release the service-owned address before pending on the pipe again. */
static CFE_Status_t Mon_UseTable(Monitor *app, const CFE_SB_Buffer_t *packet)
{
    void *address = NULL;
    CFE_Status_t rc = CFE_TBL_GetAddress(&address, app->table);
    if ((rc == CFE_SUCCESS) || (rc == CFE_TBL_INFO_UPDATED)) {
        rc = (packet == NULL) ? Mon_Subscribe(app, address) : Mon_Dispatch(app, address, packet);
        const CFE_Status_t released = CFE_TBL_ReleaseAddress(app->table);
        if ((rc == CFE_SUCCESS) && (released != CFE_TBL_INFO_UPDATED)) {
            rc = released;
        }
    } else if (rc == CFE_TBL_ERR_NEVER_LOADED) {
        /* The zero-filled address is locked but has no watch configuration. */
        (void)CFE_TBL_ReleaseAddress(app->table);
    } else {
        /* No address was acquired. Preserve the service error. */
    }
    return rc;
}

void MON_AppMain(void)
{
    Monitor app = {0};
    uint32 status = CFE_ES_RunStatus_APP_RUN;
    CFE_Status_t rc = Mon_Init(&app);
    if (rc == CFE_SUCCESS) {
        rc = Mon_UseTable(&app, NULL);
    }
    if (rc == CFE_SUCCESS) {
        Mon_CountFailure(&app, CFE_EVS_SendEvent(MON_INIT_EVENT, CFE_EVS_EventType_INFORMATION, "Monitor " MON_VERSION));
    }
    while ((rc == CFE_SUCCESS) && CFE_ES_RunLoop(&status)) {
        CFE_SB_Buffer_t *packet = NULL;
        rc = CFE_SB_ReceiveBuffer(&packet, app.pipe, CFE_SB_PEND_FOREVER);
        if (rc == CFE_SUCCESS) {
            rc = Mon_UseTable(&app, packet);
        }
    }
    CFE_ES_ExitApp((rc == CFE_SUCCESS) ? status : CFE_ES_RunStatus_APP_ERROR);
}
