// SPDX-License-Identifier: Apache-2.0
#include "decision.h"

MonResult Mon_Check(MonWatch watch, MonEntry entry, uint32_t now, uint16_t counter)
{
    const uint32_t elapsed = (uint32_t)((uint64_t)UINT32_MAX + 1U + now - entry.last);
    const uint32_t delta = (uint32_t)counter + 65536U - entry.counter;
    const MonResult result = { elapsed > watch.age,
        entry.seen && ((uint16_t)delta > watch.limit) };
    return result;
}
