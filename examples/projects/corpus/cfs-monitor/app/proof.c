// SPDX-License-Identifier: Apache-2.0
#include "decision.h"
#include <assert.h>

void Mon_Proof(unsigned int i, MonEntry input, MonWatch w, uint32_t now, uint16_t next)
{
    MonEntry table[MON_COUNT];
    __CPROVER_assume(i < MON_COUNT);
    table[i] = input;
    const MonEntry e = table[i];
    const MonResult r = Mon_Check(w, e, now, next);
    const uint32_t age = now >= e.last ? now-e.last : UINT32_MAX-e.last+1U+now;
    const int32_t d = (int32_t)next - (int32_t)e.counter;
    const uint32_t increment = (uint32_t)(d < 0 ? d+65536 : d);
    assert(r.stale == (age > w.age));
    assert(r.suspect == (e.seen && increment > w.limit));
}
