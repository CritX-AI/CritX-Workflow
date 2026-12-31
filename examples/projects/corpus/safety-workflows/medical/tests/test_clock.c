#include "clock_adapter.h"
#include <assert.h>
#include <limits.h>
#include <stddef.h>
#include <stdio.h>
int main(void)
{
    uint64_t out = 77U;
    assert(med_timespec_to_us(1, 999999999, &out));
    assert(out == UINT64_C(1999999));
    puts("PASS clock_units_and_floor");
    assert(!med_timespec_to_us(-1, 0, &out));
    assert(!med_timespec_to_us(0, -1, &out));
    assert(!med_timespec_to_us(0, 1000000000, &out));
    assert(!med_timespec_to_us(0, 0, NULL));
    puts("PASS clock_input_validation");
    out = 77U;
    assert(!med_timespec_to_us(INT64_MAX, 999999999, &out));
    assert(out == 77U);
    puts("PASS clock_overflow_preserves_output");
    uint64_t first = 0U;
    uint64_t second = 0U;
    assert(med_monotonic_us(&first));
    assert(med_monotonic_us(&second));
    assert(second >= first);
    puts("PASS posix_clock_smoke");
    return 0;
}
