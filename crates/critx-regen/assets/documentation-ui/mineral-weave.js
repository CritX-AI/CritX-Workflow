/* Living Mineral weave. The caller alone owns motion policy and visibility. */
(() => {
  'use strict';

  const NS = 'http://www.w3.org/2000/svg';
  const controllers = new WeakMap();
  const cadenceSeconds = 96;
  const phases = { fluorite: 0, verdigris: 2.1, mineral: 4.2 };

  function flowingShape(original, family, strength) {
    const phase = phases[family];
    let coordinate = 0;
    let x = 0;
    // Authored routes contain absolute M/C coordinate pairs only. Warp each
    // point in the same field, including the matching transparent over/under cut.
    return original.replace(/-?\d*\.?\d+/g, value => {
      const number = Number(value);
      if (coordinate++ % 2 === 0) {
        x = number;
        return (x + 4.5 * strength * Math.sin((x - 320) / 230 + phase)).toFixed(2);
      }
      return (number + 5.5 * strength * Math.sin((x + number) / 260 + phase)).toFixed(2);
    });
  }

  // For the authored absolute M/C routes, a fixed cubic parameter is linear in
  // every control point. The light therefore follows the same native d morph,
  // without sampling a rendered path or running a JavaScript animation clock.
  function cubicPoint(route, segment, t) {
    const values = route.match(/-?\d*\.?\d+/g).map(Number);
    const offset = segment * 6;
    const weights = [(1 - t) ** 3, 3 * (1 - t) ** 2 * t, 3 * (1 - t) * t ** 2, t ** 3];
    return [0, 1].map(axis => weights.reduce((sum, weight, index) =>
      sum + weight * values[offset + index * 2 + axis], 0));
  }

  function sourceColor(gradient, point) {
    const x = Number(gradient.getAttribute('x1'));
    const y = Number(gradient.getAttribute('y1'));
    const dx = Number(gradient.getAttribute('x2')) - x;
    const dy = Number(gradient.getAttribute('y2')) - y;
    const position = Math.max(0, Math.min(1,
      ((point[0] - x) * dx + (point[1] - y) * dy) / (dx * dx + dy * dy)));
    const stops = [...gradient.querySelectorAll('stop')];
    const offset = stop => {
      const value = stop.getAttribute('offset') || '0';
      return parseFloat(value) / (value.endsWith('%') ? 100 : 1);
    };
    let upper = stops.findIndex((stop, index) => index > 0 && offset(stop) >= position);
    if (upper < 0) upper = stops.length - 1;
    const lower = stops[upper - 1];
    const higher = stops[upper];
    return {
      lower,
      upper: higher,
      weight: (position - offset(lower)) / (offset(higher) - offset(lower))
    };
  }

  function enhance(svg) {
    if (typeof svg.pauseAnimations !== 'function' || typeof svg.unpauseAnimations !== 'function') return null;
    if (controllers.has(svg)) return controllers.get(svg);

    const animations = [];
    const authored = new Map();
    const shapes = new Map();
    const strength = svg.classList.contains('chapter-weave') ? .22 : .4;
    let projectionObserver = null;
    let started = false;
    let running = false;
    let destroyed = false;

    function setAttribute(element, name, value) {
      if (!authored.has(element)) authored.set(element, new Map());
      const attributes = authored.get(element);
      if (!attributes.has(name)) attributes.set(name, element.getAttribute(name));
      element.setAttribute(name, value);
    }

    function animate(element, attribute, from, to) {
      const animation = document.createElementNS(NS, 'animate');
      animation.setAttribute('attributeName', attribute);
      animation.setAttribute('values', `${from};${to};${from}`);
      animation.setAttribute('dur', `${cadenceSeconds}s`);
      animation.setAttribute('begin', 'indefinite');
      animation.setAttribute('repeatCount', 'indefinite');
      animation.setAttribute('calcMode', 'spline');
      animation.setAttribute('keyTimes', '0;.5;1');
      animation.setAttribute('keySplines', '.42 0 .58 1;.42 0 .58 1');
      element.append(animation);
      animations.push(animation);
    }

    svg.pauseAnimations();
    svg.querySelectorAll('path[data-weave-motion]').forEach(path => {
      const original = path.getAttribute('d');
      const flowing = flowingShape(original, path.dataset.weaveMotion, strength);
      shapes.set(path, { original, flowing });
      animate(path, 'd', original, flowing);
    });

    const reflectionTarget = svg.dataset.weaveReflect &&
      svg.parentElement.querySelector(svg.dataset.weaveReflect);
    const alphaImage = svg.querySelector('[data-weave-logo-alpha]');
    if (reflectionTarget && alphaImage && typeof ResizeObserver === 'function') {
      const lights = [...svg.querySelectorAll('[data-weave-light]')];
      const prepared = lights.map(light => {
        const path = svg.querySelector(light.dataset.weaveSource);
        const shape = shapes.get(path);
        const stroke = path?.closest('.weave-strands')?.getAttribute('stroke');
        const gradientId = stroke?.match(/^url\(#([^)]+)\)$/)?.[1];
        const gradient = gradientId && svg.getElementById(gradientId);
        const field = svg.querySelector(`[data-weave-illumination="${light.dataset.weaveLight}"]`);
        if (!shape || !gradient || !field) return null;
        const segment = Number(light.dataset.weaveSegment);
        const t = Number(light.dataset.weaveT);
        const from = cubicPoint(shape.original, segment, t);
        const to = cubicPoint(shape.flowing, segment, t);
        const first = sourceColor(gradient, from);
        const last = sourceColor(gradient, to);
        // These authored near-edge points stay within one gradient interval.
        // A different source route must supply a point with the same property.
        if (first.lower !== last.lower || first.upper !== last.upper) return null;
        return { light, field, from, to, first, last };
      });

      if (prepared.length === 3 && prepared.every(Boolean)) {
        prepared.forEach(({ light, field, from, to, first, last }) => {
          ['cx', 'cy'].forEach((attribute, axis) => {
            setAttribute(light, attribute, from[axis]);
            animate(light, attribute, from[axis], to[axis]);
          });
          const lower = field.querySelector('[data-weave-color="lower"]');
          const upper = field.querySelector('[data-weave-color="upper"]');
          // Opaque lower paint + upper opacity is the actual linear-gradient
          // sample, in sRGB. Keep var() expressions intact for theme switching.
          setAttribute(lower, 'fill', first.lower.style.stopColor || first.lower.getAttribute('stop-color'));
          setAttribute(upper, 'fill', first.upper.style.stopColor || first.upper.getAttribute('stop-color'));
          setAttribute(upper, 'opacity', first.weight);
          animate(upper, 'opacity', first.weight, last.weight);
        });

        setAttribute(alphaImage, 'href', reflectionTarget.getAttribute('src'));
        let previousProjection = '';
        projectionObserver = new ResizeObserver(() => {
          if (destroyed) return;
          const matrix = svg.getScreenCTM();
          const bounds = reflectionTarget.getBoundingClientRect();
          if (!matrix || !bounds.width || !bounds.height) {
            setAttribute(svg, 'data-weave-projected', 'false');
            return;
          }
          const inverse = matrix.inverse();
          const origin = new DOMPoint(bounds.left, bounds.top).matrixTransform(inverse);
          const corner = new DOMPoint(bounds.right, bounds.bottom).matrixTransform(inverse);
          const projection = [origin.x, origin.y, corner.x - origin.x, corner.y - origin.y];
          const signature = projection.join(',');
          if (signature !== previousProjection) {
            ['x', 'y', 'width', 'height'].forEach((attribute, index) =>
              setAttribute(alphaImage, attribute, projection[index]));
            previousProjection = signature;
          }
          setAttribute(svg, 'data-weave-projected', 'true');
        });
        // One observer, initial delivery and subsequent layout-size changes only.
        projectionObserver.observe(svg);
        projectionObserver.observe(reflectionTarget);
        projectionObserver.observe(svg.parentElement);
      }
    }

    const controller = Object.freeze({
      setRunning(next) {
        if (destroyed || running === Boolean(next)) return;
        running = Boolean(next);
        if (!running) {
          svg.pauseAnimations();
          return;
        }
        if (!started) {
          animations.forEach(animation => animation.beginElement());
          started = true;
          setAttribute(svg, 'data-weave-started', 'true');
        }
        svg.unpauseAnimations();
      },
      destroy() {
        if (destroyed) return;
        destroyed = true;
        svg.pauseAnimations();
        projectionObserver?.disconnect();
        // Base d attributes are never changed: removing SMIL restores exactly
        // the authored static weave, regardless of the paused interpolation.
        animations.forEach(animation => animation.remove());
        authored.forEach((attributes, element) => attributes.forEach((value, name) => {
          if (value === null) element.removeAttribute(name);
          else element.setAttribute(name, value);
        }));
        controllers.delete(svg);
      }
    });

    controllers.set(svg, controller);
    return controller;
  }

  window.CritxMineralWeave = Object.freeze({ enhance, cadenceSeconds });
})();
