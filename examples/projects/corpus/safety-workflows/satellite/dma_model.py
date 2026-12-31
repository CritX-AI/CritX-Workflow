#!/usr/bin/env python3
"""Deterministic causal toy model, not a spacecraft driver implementation.

An eclipse handler requests DMA while polling is scheduled before completion.
The baseline leaves a previously consumed descriptor marked reusable. The fixed
model invalidates ownership at request and consumes each completion only once.
This shows the plausibility of one cause, not the diagnosis of real hardware.
"""
from dataclasses import dataclass

@dataclass
class Driver:
    guarded: bool
    acquisition_sequence: int = 4102
    envelope_sequence: int = 8102
    ready: bool = True
    pending: bool = False

    def begin(self):
        assert not self.pending
        self.pending = True
        if self.guarded:
            self.ready = False

    def complete(self):
        assert self.pending
        self.acquisition_sequence += 1
        self.pending = False
        self.ready = True

    def poll(self):
        if self.guarded and not self.ready:
            return None
        self.envelope_sequence += 1
        result = (self.acquisition_sequence, self.envelope_sequence, True)
        if self.guarded:
            self.ready = False
        return result


def execute(guarded, schedule):
    driver = Driver(guarded)
    observations = []
    for event in schedule:
        if event == 'poll':
            observations.append(driver.poll())
        else:
            getattr(driver, event)()
    return observations


def test_descriptor_interleaving():
    # Normal ordering hides the defect: completion precedes observation.
    assert execute(False, ['begin', 'complete', 'poll'])[0][0] == 4103
    assert execute(True, ['begin', 'complete', 'poll'])[0][0] == 4103
    # Transition schedule exposes it: fresh transport wraps old acquisition.
    baseline = execute(False, ['begin', 'poll', 'complete', 'poll', 'poll'])
    guarded = execute(True, ['begin', 'poll', 'complete', 'poll', 'poll'])
    assert baseline == [(4102,8103,True),(4103,8104,True),(4103,8105,True)]
    assert guarded == [None,(4103,8103,True),None]
    print('PASS test_descriptor_interleaving')
    print('DMA ordering toy model: cause is plausible; actual driver diagnosis remains open.')

if __name__ == '__main__':
    test_descriptor_interleaving()
