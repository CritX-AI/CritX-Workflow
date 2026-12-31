#define _POSIX_C_SOURCE 200809L
#include "clock_adapter.h"
#include <stddef.h>
#include <time.h>

bool med_timespec_to_us(int64_t sec, int32_t nsec, uint64_t *out)
{
    if ((out == NULL) || (sec < 0) || (nsec < 0) || (nsec >= 1000000000)) {
        return false;
    }
    const uint64_t us_fraction = (uint64_t)nsec / UINT64_C(1000);
    const uint64_t us_seconds = (uint64_t)sec;
    if (us_seconds > ((UINT64_MAX - us_fraction) / UINT64_C(1000000))) {
        return false;
    }
    *out = (us_seconds * UINT64_C(1000000)) + us_fraction;
    return true;
}

bool med_monotonic_us(uint64_t *out)
{
    struct timespec sample;
    if ((out == NULL) || (clock_gettime(CLOCK_MONOTONIC, &sample) != 0)) {
        return false;
    }
    /* Integration assumption: target time_t is a signed integer <= 64 bits.
       Verify this ABI before integrating this adapter on the selected RTOS. */
    return med_timespec_to_us((int64_t)sample.tv_sec, (int32_t)sample.tv_nsec, out);
}
