// A small playback loop over the wasm player. Copy it next to pkg/, or write your own: the wasm
// side only draws the frame you ask for.
import init, { YggPlayer } from './pkg/ygg_web.js';

let ready;

/**
 * Play the animation at `url` on `canvas`. The canvas is sized to its CSS box times the device
 * pixel ratio. Returns { player, pause(), play(), seek(frame), stop() }.
 */
export async function playYgg(canvas, url, { loop = true, autoplay = true } = {}) {
  if (!navigator.gpu) throw new Error('This browser has no WebGPU. Use the ygg-animation JavaScript player instead.');
  await (ready ??= init());
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);
  const fit = () => {
    canvas.width = Math.max(1, Math.round(canvas.clientWidth * devicePixelRatio));
    canvas.height = Math.max(1, Math.round(canvas.clientHeight * devicePixelRatio));
  };
  fit();
  const player = await YggPlayer.create(canvas, new Uint8Array(await response.arrayBuffer()));
  const { inPoint, outPoint, frameRate } = player;
  let frame = inPoint;
  let request = 0;
  let last = 0;
  const draw = () => player.render(frame);
  const tick = (now) => {
    if (last) frame += ((now - last) / 1000) * frameRate;
    last = now;
    if (frame >= outPoint) {
      if (loop) frame = inPoint + ((frame - inPoint) % (outPoint - inPoint));
      else {
        frame = outPoint - 1;
        draw();
        request = 0;
        return;
      }
    }
    draw();
    request = requestAnimationFrame(tick);
  };
  const pause = () => {
    cancelAnimationFrame(request);
    request = 0;
  };
  const play = () => {
    if (request) return;
    last = 0;
    request = requestAnimationFrame(tick);
  };
  const seek = (f) => {
    frame = f;
    draw();
  };
  const observer = new ResizeObserver(() => {
    fit();
    draw();
  });
  observer.observe(canvas);
  draw();
  if (autoplay) play();
  return {
    player,
    play,
    pause,
    seek,
    stop() {
      pause();
      observer.disconnect();
      player.free();
    },
  };
}
