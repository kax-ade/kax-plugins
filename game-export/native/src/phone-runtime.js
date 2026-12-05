// Published-page compatibility; native previews and playtest clocks stay in charge.
(() => {
  const win = window;
  const nativePreview = /^(localhost|127\.0\.0\.1|\[::1\])$/.test(location.hostname)
    && /^\/[a-f0-9]{32}\//.test(location.pathname);
  if (win.__cadrePublishedPhoneRuntime || '__studio' in win || '__cadreHiddenRead' in win
      || nativePreview || location.origin === 'https://cadre-hidden-playtest.invalid') return;
  win.__cadrePublishedPhoneRuntime = true;
  // Safari promotes taps to window mouse/click listeners when the document listens.
  document.addEventListener('click', () => {});
  const style = document.createElement('style');
  style.textContent = ':where(html){touch-action:manipulation}';
  document.head.append(style);

  const media = win.matchMedia?.('(pointer: coarse)');
  if (!media?.matches || !win.requestAnimationFrame || !win.cancelAnimationFrame) return;
  const request = win.requestAnimationFrame.bind(win);
  const cancel = win.cancelAnimationFrame.bind(win);
  const pending = new Map();
  let nextId = 1_000_000_000;
  let lastTime = null, samples = [], fast = false, serial = 0, deliver = true;
  function frame(time) {
    if (time === lastTime) return deliver;
    const gap = lastTime === null ? 0 : time - lastTime;
    if (gap > 0 && gap < 100) samples.push(gap);
    lastTime = time;
    serial++;
    if (samples.length === 30) {
      samples.sort((a, b) => a - b);
      fast = samples[15] < 9.5;
      samples = [];
    }
    deliver = !media.matches || !fast || serial % 2 === 0;
    return deliver;
  }
  win.requestAnimationFrame = callback => {
    if (typeof callback !== 'function') throw new TypeError('Animation callback must be a function');
    let id;
    do { id = nextId++ >>> 0; } while (pending.has(id));
    function tick(time) {
      if (!pending.has(id)) return;
      if (frame(time)) {
        pending.delete(id);
        callback.call(win, time);
      } else pending.set(id, request(tick));
    }
    pending.set(id, request(tick));
    return id;
  };
  win.cancelAnimationFrame = id => {
    // Match WebIDL unsigned-long coercion, including numeric strings/objects.
    const key = +id >>> 0;
    const nativeId = pending.get(key);
    pending.delete(key);
    cancel(nativeId ?? key);
  };
})();
