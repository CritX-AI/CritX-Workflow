//! Set arithmetic on observed half-open byte ranges; not a judgement.
use serde::Serialize;
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Interval {
    pub start: usize,
    pub end: usize,
}
pub fn union(mut intervals: Vec<Interval>) -> Vec<Interval> {
    intervals.retain(|interval| interval.start < interval.end);
    intervals.sort_unstable_by_key(|r| (r.start, r.end));
    let mut written = 0;
    for read in 0..intervals.len() {
        let interval = intervals[read];
        if written > 0 && interval.start <= intervals[written - 1].end {
            intervals[written - 1].end = intervals[written - 1].end.max(interval.end);
        } else {
            intervals[written] = interval;
            written += 1;
        }
    }
    intervals.truncate(written);
    intervals
}
/// Subtract normalized, sorted interval sets (see [`union`]).
pub fn subtract(positive: &[Interval], negative: &[Interval]) -> Vec<Interval> {
    let mut result = Vec::new();
    let mut index = 0;
    for p in positive {
        let mut cursor = p.start;
        while index < negative.len() && negative[index].end <= cursor {
            index += 1;
        }
        while index < negative.len() && negative[index].start < p.end {
            let n = negative[index];
            if n.start > cursor {
                result.push(Interval {
                    start: cursor,
                    end: n.start,
                });
            }
            cursor = cursor.max(n.end).min(p.end);
            if n.end >= p.end {
                break;
            }
            index += 1;
        }
        if cursor < p.end {
            result.push(Interval {
                start: cursor,
                end: p.end,
            });
        }
    }
    result
}
