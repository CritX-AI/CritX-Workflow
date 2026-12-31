#ifndef MED_CLOCK_ADAPTER_H
#define MED_CLOCK_ADAPTER_H
#include <stdbool.h>
#include <stdint.h>
bool med_timespec_to_us(int64_t sec, int32_t nsec, uint64_t *out);
bool med_monotonic_us(uint64_t *out);
#endif
