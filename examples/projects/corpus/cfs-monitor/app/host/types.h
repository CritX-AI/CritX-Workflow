// SPDX-License-Identifier: Apache-2.0
#ifndef MON_HOST_TYPES_H
#define MON_HOST_TYPES_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
typedef uint16_t uint16;
typedef uint32_t uint32;
typedef int32_t int32;
typedef int32 CFE_Status_t;
typedef size_t CFE_MSG_Size_t;
typedef uint16 CFE_MSG_FcnCode_t;
typedef int32 CFE_TBL_Handle_t;
typedef int32 (*CFE_TBL_CallbackFuncPtr_t)(void *);
typedef enum { CFE_TBL_SRC_ADDRESS } CFE_TBL_SrcEnum_t;
enum { CFE_TBL_OPT_DEFAULT = 0, CFE_TBL_INFO_UPDATED = 1, CFE_TBL_INFO_RECOVERED_TBL = 2,
       CFE_TBL_WARN_NOT_CRITICAL = 3, CFE_TBL_WARN_DUPLICATE = 4, CFE_TBL_ERR_NEVER_LOADED = -2 };
typedef uint32 CFE_SB_MsgId_Atom_t;
typedef struct { uint32 Value; } CFE_SB_MsgId_t;
typedef uint32 CFE_SB_PipeId_t;
typedef enum { CFE_EVS_EventFilter_BINARY } CFE_EVS_EventFilter_Enum_t;
typedef enum { CFE_EVS_EventType_ERROR, CFE_EVS_EventType_INFORMATION } CFE_EVS_EventType_Enum_t;
enum { CFE_ES_RunStatus_APP_RUN = 1, CFE_ES_RunStatus_APP_ERROR = 2, CFE_ES_RunStatus_APP_EXIT = 3,
       CFE_SUCCESS = 0, CFE_SB_PEND_FOREVER = -1 };
typedef struct { uint32 mid; uint32 size; CFE_MSG_FcnCode_t code; } CFE_MSG_Message_t;
typedef struct { CFE_MSG_Message_t msg; } CFE_MSG_CommandHeader_t;
typedef struct { CFE_MSG_Message_t msg; uint32 stamp; } CFE_MSG_TelemetryHeader_t;
typedef union { CFE_MSG_Message_t Msg; max_align_t align; unsigned char bytes[64]; } CFE_SB_Buffer_t;
#define CFE_MSG_PTR(header) (&(header).msg)
#define OS_PRINTF(fmt, start) __attribute__((format(printf, fmt, start)))
#define CFE_SB_MSGID_WRAP_VALUE(x) { (x) }
#define CFE_SB_MSGID_UNWRAP_VALUE(x) ((x).Value)
#endif
