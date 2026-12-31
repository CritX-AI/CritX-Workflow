# SPDX-License-Identifier: Apache-2.0
"""Scripted stdio ACP answers for the two changed lines of the Isolette example."""
import json
import sys


def receive(method):
    frame = json.loads(sys.stdin.readline())
    assert frame['method'] == method
    return frame


def send(**frame):
    print(json.dumps(dict(jsonrpc='2.0', **frame)), flush=True)


def reply(frame, **result):
    send(id=frame['id'], result=result)


reply(receive('initialize'), protocolVersion=1, agentCapabilities={}, agentInfo={'name': 'Example assistant'})
model = {'id': 'model', 'category': 'model', 'type': 'select', 'currentValue': 'recorder',
         'options': [{'value': 'recorder', 'name': 'Recorded assistant'}]}
effort = {'id': 'effort', 'category': 'thought_level', 'type': 'select', 'currentValue': 'medium',
          'options': [{'value': 'medium', 'name': 'Medium'}]}
reply(receive('session/new'), sessionId='example', configOptions=[model, effort])
for line in sys.stdin:
    frame = json.loads(line)
    if frame['method'] == 'session/set_config_option':
        reply(frame, configOptions=[model, effort])
        continue
    assert frame['method'] == 'session/prompt'
    prompt, context = frame['params']['prompt']
    task = prompt['text'].split()[0]
    text = json.loads(context['text'])['text']
    if 'sample == high' in text:
        answers = ('REQ_MA_3 preserves the previous command at either limit. Coming back from 40 to 39 °C must not silence an active warning. At 38 °C with limits 35 and 39 the sample is strictly inside, so REQ_MA_4 clears it.',
                   'The patch adds the upper endpoint to the branch that returns the previous alarm.',
                   'If low and high coincide, can a sample ever clear the alarm in Normal? Which assumption justifies whole degrees?',
                   text.rstrip() + '\n                // With whole degrees, only equality is in the hysteresis band.\n')
    else:
        assert '39, previous' in text
        answers = ('The loop runs with Off and On. Only On exposes the old fall-through to Off. The separate Kani monitor_dispatch harness ranges over ordered limits, including equal ones.',
                   'req_ma_3 now checks both previous commands at the upper limit.',
                   'Which iteration fails before the patch? Does this fixed pair of limits cover equal bounds?',
                   '        // At the high limit an active alarm must stay on.\n' + text)
    answer = dict(zip(('Explain', 'Summarise', 'List', 'Refine'), answers))[task]
    send(method='session/update', params={'sessionId': 'example', 'update': {
        'sessionUpdate': 'agent_message_chunk', 'content': {'type': 'text', 'text': answer}}})
    reply(frame, stopReason='end_turn')
    break
