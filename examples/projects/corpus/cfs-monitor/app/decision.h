// SPDX-License-Identifier: Apache-2.0
#ifndef MON_DECISION_H
#define MON_DECISION_H
#include <stdbool.h>
#include <stdint.h>

enum { MON_COUNT = 2 };
typedef struct { uint16_t mid; uint16_t limit; uint32_t age; } MonWatch;
typedef struct { uint32_t last; uint16_t counter; bool seen; } MonEntry;
typedef struct { bool stale; bool suspect; } MonResult;
MonResult Mon_Check(MonWatch watch, MonEntry entry, uint32_t now, uint16_t counter);
#endif
