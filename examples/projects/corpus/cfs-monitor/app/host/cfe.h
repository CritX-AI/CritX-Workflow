// SPDX-License-Identifier: Apache-2.0
#ifndef MON_HOST_CFE_H
#define MON_HOST_CFE_H
#include "types.h"
CFE_Status_t CFE_EVS_Register(const void *f, uint16 n, CFE_EVS_EventFilter_Enum_t scheme);
CFE_Status_t CFE_EVS_SendEvent(uint16 event, CFE_EVS_EventType_Enum_t type, const char *fmt, ...) OS_PRINTF(3, 4);
CFE_Status_t CFE_SB_CreatePipe(CFE_SB_PipeId_t *pipe, uint16 depth, const char *name);
CFE_Status_t CFE_SB_Subscribe(CFE_SB_MsgId_t mid, CFE_SB_PipeId_t pipe);
CFE_Status_t CFE_SB_ReceiveBuffer(CFE_SB_Buffer_t **pkt, CFE_SB_PipeId_t pipe, int32 wait);
CFE_Status_t CFE_SB_TransmitMsg(const CFE_MSG_Message_t *m, bool originate);
void CFE_SB_TimeStampMsg(CFE_MSG_Message_t *m);
CFE_Status_t CFE_MSG_Init(CFE_MSG_Message_t *msg, CFE_SB_MsgId_t mid, CFE_MSG_Size_t size);
CFE_Status_t CFE_MSG_GetSize(const CFE_MSG_Message_t *m, CFE_MSG_Size_t *size);
CFE_Status_t CFE_MSG_GetMsgId(const CFE_MSG_Message_t *m, CFE_SB_MsgId_t *mid);
CFE_Status_t CFE_MSG_GetFcnCode(const CFE_MSG_Message_t *msg, CFE_MSG_FcnCode_t *code);
CFE_Status_t CFE_TBL_Register(CFE_TBL_Handle_t *handle, const char *name, size_t size, uint16 options,
                              CFE_TBL_CallbackFuncPtr_t validate);
CFE_Status_t CFE_TBL_Load(CFE_TBL_Handle_t handle, CFE_TBL_SrcEnum_t source, const void *data);
CFE_Status_t CFE_TBL_GetAddress(void **addr, CFE_TBL_Handle_t handle);
CFE_Status_t CFE_TBL_ReleaseAddress(CFE_TBL_Handle_t handle);
uint32 CFE_TIME_GetMETseconds(void);
bool CFE_ES_RunLoop(uint32 *status);
void CFE_ES_ExitApp(uint32 status);
static inline CFE_SB_MsgId_t CFE_SB_ValueToMsgId(uint32 value) { return (CFE_SB_MsgId_t)CFE_SB_MSGID_WRAP_VALUE(value); }
static inline uint32 CFE_SB_MsgIdToValue(CFE_SB_MsgId_t id) { return CFE_SB_MSGID_UNWRAP_VALUE(id); }
#endif
