// SPDX-License-Identifier: Apache-2.0
#include "stub.h"
#include <assert.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>

MonHost host;
static struct { CFE_SB_Buffer_t packet; uint32_t when; } queue[24];
static size_t read_at, queued;
_Static_assert(sizeof(MonSample) <= sizeof(CFE_SB_Buffer_t), "host queue slot");
void Host_Reset(void)
{
    host = (MonHost){0};
    read_at = 0U;
    queued = 0U;
}
void Host_Queue(uint16_t mid, uint32_t now, uint16_t counter, size_t size)
{
    assert(queued < 24U);
    MonSample packet = { .header.msg = { mid, (uint32_t)size, counter }, .counter = counter };
    memcpy(&queue[queued].packet, &packet, sizeof(packet));
    queue[queued].when = now;
    ++queued;
}
CFE_Status_t CFE_EVS_Register(const void *f, uint16 n, CFE_EVS_EventFilter_Enum_t scheme)
{
    assert(f == NULL && n == 0U && scheme == CFE_EVS_EventFilter_BINARY);
    ++host.registrations;
    return host.registration;
}
CFE_Status_t CFE_SB_CreatePipe(CFE_SB_PipeId_t *pipe, uint16 depth, const char *name)
{
    assert(host.registrations == 1U && depth == 8U && strcmp(name, "MON_HK_IN") == 0);
    ++host.pipes;
    *pipe = 3U;
    return host.create_pipe;
}
CFE_Status_t CFE_SB_Subscribe(CFE_SB_MsgId_t mid, CFE_SB_PipeId_t pipe)
{
    assert(pipe == 3U && host.subs < 4U);
    host.subscribed[host.subs++] = mid.Value;
    return host.subscribe;
}
bool CFE_ES_RunLoop(uint32 *status)
{
    if (read_at == queued) { *status = CFE_ES_RunStatus_APP_EXIT; }
    return *status == CFE_ES_RunStatus_APP_RUN;
}
void CFE_ES_ExitApp(uint32 status) { host.exit_status = status; }
uint32 CFE_TIME_GetMETseconds(void) { return host.now; }
CFE_Status_t CFE_SB_ReceiveBuffer(CFE_SB_Buffer_t **pkt, CFE_SB_PipeId_t pipe, int32 wait)
{
    assert(!host.locked && pipe == 3U && wait == CFE_SB_PEND_FOREVER && read_at < queued);
    if (host.receive != CFE_SUCCESS) { return host.receive; }
    host.now = queue[read_at].when;
    *pkt = &queue[read_at++].packet;
    return CFE_SUCCESS;
}
CFE_Status_t CFE_MSG_Init(CFE_MSG_Message_t *msg, CFE_SB_MsgId_t mid, CFE_MSG_Size_t size)
{
    msg->mid = mid.Value;
    msg->size = (uint32_t)size;
    return host.msg_init;
}
CFE_Status_t CFE_MSG_GetSize(const CFE_MSG_Message_t *m, CFE_MSG_Size_t *size) { *size = m->size; return host.msg_size; }
CFE_Status_t CFE_MSG_GetMsgId(const CFE_MSG_Message_t *m, CFE_SB_MsgId_t *mid) { *mid = CFE_SB_ValueToMsgId(m->mid); return host.msg_id; }
CFE_Status_t CFE_MSG_GetFcnCode(const CFE_MSG_Message_t *m, CFE_MSG_FcnCode_t *code) { *code = m->code; return host.fcn_code; }
static MonWatch active[MON_COUNT];
CFE_Status_t CFE_TBL_Register(CFE_TBL_Handle_t *handle, const char *name, size_t size, uint16 options,
                              CFE_TBL_CallbackFuncPtr_t validate)
{
    assert(strcmp(name, "Watches") == 0 && size == sizeof(active) && options == CFE_TBL_OPT_DEFAULT && validate == NULL);
    ++host.tables;
    *handle = 7;
    return host.table_register;
}
CFE_Status_t CFE_TBL_Load(CFE_TBL_Handle_t handle, CFE_TBL_SrcEnum_t source, const void *data)
{
    assert(handle == 7 && host.tables == 1U && source == CFE_TBL_SRC_ADDRESS);
    memcpy(active, data, sizeof(active));
    ++host.loads;
    return host.load;
}
CFE_Status_t CFE_TBL_GetAddress(void **addr, CFE_TBL_Handle_t handle)
{
    assert(handle == 7 && host.loads == 1U && !host.locked);
    ++host.gets;
    if (host.get_address != CFE_SUCCESS && host.get_address != CFE_TBL_INFO_UPDATED &&
        host.get_address != CFE_TBL_ERR_NEVER_LOADED) { return host.get_address; }
    host.locked = true;
    if (host.alternate_table) { active[0] = (MonWatch){0x852U, 1U, 2U}; }
    *addr = active;
    if (host.get_address == CFE_TBL_ERR_NEVER_LOADED) { memset(active, 0, sizeof(active)); }
    return host.get_address;
}
CFE_Status_t CFE_TBL_ReleaseAddress(CFE_TBL_Handle_t handle)
{
    assert(handle == 7 && host.locked);
    host.locked = false;
    ++host.releases;
    return host.release_address;
}
void CFE_SB_TimeStampMsg(CFE_MSG_Message_t *m)
{
    MonHousekeeping *hk = (MonHousekeeping *)(void *)m;
    hk->header.stamp = host.now;
    ++host.stamps;
}
CFE_Status_t CFE_SB_TransmitMsg(const CFE_MSG_Message_t *m, bool originate)
{
    assert(originate && host.count < 8U && m->size == sizeof(MonHousekeeping));
    const CFE_Status_t rc = host.transmit;
    if (rc != CFE_SUCCESS) { host.transmit = CFE_SUCCESS; return rc; }
    memcpy(&host.reports[host.count++], m, sizeof(MonHousekeeping));
    return CFE_SUCCESS;
}
CFE_Status_t CFE_EVS_SendEvent(uint16 event, CFE_EVS_EventType_Enum_t type, const char *fmt, ...)
{
    va_list ap;
    assert(host.events < 12U);
    host.event_ids[host.events++] = event;
    va_start(ap, fmt);
    if (event == MON_STALE_EVENT) {
        assert(type == CFE_EVS_EventType_ERROR && host.stale_events < 8U);
        host.event_mid[host.stale_events++] = (uint16_t)va_arg(ap, unsigned int);
    } else {
        assert(type == CFE_EVS_EventType_INFORMATION);
        if (event == MON_INIT_EVENT) {
            assert(host.subs == 4U && host.releases == 1U);
            vsnprintf(host.init_message, sizeof(host.init_message), fmt, ap);
        }
    }
    va_end(ap);
    return ((event == host.fail_event) || (host.fail_info && type == CFE_EVS_EventType_INFORMATION)) ? host.event_status : CFE_SUCCESS;
}
