(() => {
  const story = document.querySelector('[data-story]');
  if (!story) return;
  const one = selector => story.querySelector(selector);
  const all = selector => [...story.querySelectorAll(selector)];
  const acts = all('[data-act]');
  const notes = all('[data-inspect]');
  const objects = all('[data-point]');
  const stages = all('[data-stage]');
  const panels = all('[data-stage-panel]');
  const pips = all('.story-pips i');
  const phases = {normal: 'Nominal baseline', anomaly: 'Active anomaly', mitigation: 'Mitigation & hold'};
  const image = one('.story-window img');
  const sight = one('.story-sight g');
  const back = one('[data-back]');
  let mode = 'story';
  let act = 0;
  let inspecting = null;
  let current;

  function show(focus = true) {
    story.dataset.mode = mode;
    for (const button of all('[data-mode]')) button.setAttribute('aria-pressed', button.dataset.mode === mode);
    const frame = acts[act];
    const {phase, plate, object} = frame.dataset;
    const selected = inspecting ?? Number(object);
    const point = objects[selected];
    const [x, y] = point.dataset.point.split(',').map(Number);
    const [left, top, width] = point.dataset.view.split(',').map(Number);
    const zoom = inspecting === null ? 1 : 1000 / width;
    const transform = zoom === 1 ? '' : `scale(${zoom}) translate(${-left / 10}%, ${-top / 6}%)`;
    image.style.transform = transform;
    one('.story-sight').style.transform = transform;
    sight.style.transform = `translate(${x}px, ${y}px)`;
    image.src = mode === 'text' || plate === 'environment' ? 'plates.svg' : `plates.svg#${plate}`;
    one('[data-subsystem]').textContent = point.textContent;
    one('[data-phase-name]').textContent = phases[phase];
    const stage = mode === 'text' ? -1 : act;
    pips.forEach((pip, index) => pip.toggleAttribute('data-active', index === stage));
    stages.forEach((step, index) => {
      if (index === stage) step.setAttribute('aria-current', 'step');
      else step.removeAttribute('aria-current');
      panels[index].toggleAttribute('data-active', index === stage);
    });
    objects.forEach((button, index) => {
      button.setAttribute('aria-pressed', inspecting === index);
      button.toggleAttribute('data-subject', selected === index);
    });
    current?.removeAttribute('data-current');
    current = inspecting === null ? frame : notes.find(note =>
      Number(note.dataset.inspect) === selected && note.dataset.phase === phase);
    current.setAttribute('data-current', '');
    current.querySelector('.story-frame__body').scrollTop = 0;
    back.disabled = inspecting === null && act === 0;
    one('[data-progress]').textContent = inspecting === null ? `Act ${act + 1} of ${acts.length}` : point.textContent;
    if (!focus || mode === 'text') return;
    current.querySelector('h2').focus({preventScroll: true});
    // The dock can fit with part of the bar above the viewport. Keep that position on a turn.
    if (one('.story-spread').getBoundingClientRect().top < 0) {
      one('.story-bar').scrollIntoView({block: 'start'});
    }
  }

  function reset() {
    act = 0;
    inspecting = null;
    resetInstrument();
    show();
  }

  function returnToScene() {
    const button = objects[inspecting];
    inspecting = null;
    show(false);
    button.focus({preventScroll: true});
  }

  for (const button of all('[data-mode]')) button.onclick = () => {
    mode = button.dataset.mode;
    inspecting = null;
    show(false);
  };
  for (const step of stages) step.onclick = () => {
    mode = 'story';
    act = Number(step.dataset.stage);
    inspecting = null;
    // Keep the ledger in view when comparing commands across acts.
    show(false);
  };
  // Reveal the matching act or scene note without replacing the search address.
  story.addEventListener('regen:reveal-passage', event => {
    const target = event.target;
    const frame = target.closest('[data-act], [data-stage-panel]');
    if (frame) {
      act = Number(frame.dataset.act ?? frame.dataset.stagePanel);
      mode = 'story';
      // The stage button carries the static heading in the interactive ledger.
      if (target.matches('h4.story-static')) event.detail.target = stages[act];
    } else if (target.closest('.story-static, [data-inspect]')) {
      mode = 'text';
    } else if (target.closest('.story-live')) {
      mode = 'story';
    } else return;
    inspecting = null;
    show(false);
  });
  objects.forEach((button, index) => {
    button.onclick = () => {
      inspecting = inspecting === index ? null : index;
      show();
    };
  });
  for (const button of all('[data-return]')) button.onclick = returnToScene;
  for (const button of all('[data-next]')) button.onclick = () => { act++; show(); };
  for (const link of all('a[href="#host-tests"]')) link.onclick = () => {
    document.getElementById('host-tests').open = true;
  };
  back.onclick = () => {
    if (inspecting !== null) return returnToScene();
    act--;
    show();
  };
  one('[data-replay]').onclick = reset;

  // Each instrument explores one rule in isolation.
  const output = one('output');
  function trackers() {
    const slider = one('[data-samples]');
    const samples = slider.dataset.samples.trim().split('\n').slice(1).map(row => row.split(',').map(Number));
    const x = i => 9 + 32 * i;
    const y = angle => 62 - angle * 2.5;
    for (const [channel, field] of [['primary', 6], ['secondary', 8]]) {
      one(`polyline[data-${channel}]`).setAttribute('points', samples.map((row, i) => `${x(i)},${y(row[field])}`).join(' '));
    }
    slider.oninput = () => {
      const index = slider.valueAsNumber;
      const [, time, , acquisition, packet, , a, , b, , , , replay] = samples[index];
      one('[data-packet]').textContent = `${packet} at ${time} ms`;
      slider.setAttribute('aria-valuetext', `Packet ${packet}, ${time} ms`);
      one('[data-cursor]').setAttribute('transform', `translate(${x(index)} 0)`);
      one('circle[data-primary]').setAttribute('cy', y(a));
      one('circle[data-secondary]').setAttribute('cy', y(b));
      output.textContent = `A: ${a} mdeg (dashed). B: ${b} mdeg. Acquisition ${acquisition} ${replay ? 'repeats despite an intact packet.' : 'is new in this log.'}`;
    };
    return () => { slider.value = slider.defaultValue; slider.oninput(); };
  }

  function planners() {
    const [a, b] = all('[data-path]');
    let survivor;
    const failed = button => button.hasAttribute('data-failed');
    function draw(restored) {
      if (!survivor && (failed(a) || failed(b))) survivor = failed(a) ? b : a;
      const emergency = survivor && failed(survivor);
      for (const button of [a, b]) {
        const path = button.dataset.path;
        one(`[data-track="${path}"]`).toggleAttribute('data-cut', failed(button) || (survivor && survivor !== button));
        button.textContent = failed(button) ? `Restore ${path}` : path === 'A' ? 'Age A to 90 ms' : 'Lose B';
        button.disabled = Boolean(emergency);
      }
      one('[data-route]').textContent = emergency ? 'Emergency' : survivor ? `Slow on ${survivor.dataset.path}` : 'Primary';
      output.textContent = emergency ? 'Emergency request latched. The surviving path failed.' : restored ?
        `${restored} restored. Minimum-risk maneuver on ${survivor.dataset.path} remains latched.` : survivor ?
        `Minimum-risk maneuver on ${survivor.dataset.path}. Restoring the other path cannot resume normal driving.` :
        'Both paths qualify. Choose which fails first. The age limit is 30 ms.';
    }
    for (const button of [a, b]) button.onclick = () => {
      const lost = button.toggleAttribute('data-failed');
      draw(lost ? null : button.dataset.path);
      if (button.disabled) one('[data-clear]').focus();
    };
    return () => {
      survivor = null;
      for (const button of [a, b]) button.removeAttribute('data-failed');
      draw();
    };
  }

  function frames() {
    let aborted, sequence;
    for (const button of all('[data-epoch]')) button.onclick = () => {
      if (aborted) output.textContent = 'Abort still latched. Even a matching frame cannot reopen this acquisition.';
      else if (button.dataset.epoch !== '7') {
        aborted = true;
        output.textContent = 'Epoch mismatch. Abort and suppress the result. Try the matching frame now.';
      } else output.textContent = `Frame ${sequence++} accepted with other checks satisfied. A frame is not a complete volume.`;
      one('[data-latch]').textContent = aborted ? 'Latched' : `Frame ${sequence - 1}`;
      output.toggleAttribute('data-abort', aborted);
    };
    return () => {
      sequence = 0;
      aborted = false;
      one('[data-latch]').textContent = 'Ready';
      output.removeAttribute('data-abort');
      output.textContent = 'Waiting for frame 0. This illustrates the gate rule, not a Rust test run.';
    };
  }

  function envelope() {
    const inputs = all('input');
    function measure() {
      for (const input of inputs) input.previousElementSibling.textContent = `${input.value} mm/s`;
      const speed = Math.max(...inputs.map(input => input.valueAsNumber));
      // Same integer millimeters and upward rounding as clearance_mm in envelope.py.
      const distance = Math.ceil(speed * 150 / 1000) + Math.ceil(speed * speed / 2000)
        + Math.ceil(1600 * (150 + speed) / 1000) + 300;
      const delta = distance - 1200;
      one('[data-distance]').setAttribute('width', Math.min(1200, distance) / 10);
      one('[data-shortfall]').setAttribute('width', Math.max(0, delta) / 10);
      output.textContent = `${distance} mm required. ${delta > 0 ? `The 1,200 mm field falls ${delta} mm short` : 'Within the 1,200 mm field'}. The floor and brake inspection still block motion.`;
    }
    for (const input of inputs) input.oninput = measure;
    return () => { for (const input of inputs) input.value = input.defaultValue; measure(); };
  }

  const resetInstrument = {satellite: trackers, automotive: planners, medical: frames, amr: envelope}[story.dataset.story]();
  if (one('[data-clear]')) one('[data-clear]').onclick = resetInstrument;
  resetInstrument();
  show(false);
})();
