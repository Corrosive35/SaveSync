import { activate, goBack, moveFocus, moveSideways } from './keys';

export type PadAction = 'up' | 'down' | 'left' | 'right' | 'activate' | 'back';

export interface PadInput {
  buttons: boolean[];
  axes: number[];
}

export type Held = Partial<Record<PadAction, number>>;

const STICK = 0.6;
export const FIRST_REPEAT = 400;
export const REPEAT = 120;
const REPEATS: PadAction[] = ['up', 'down', 'left', 'right'];

/** Disposition standard : A = 0, B = 1, croix = 12 à 15 ; le stick gauche fait comme la croix. */
export function pressed(input: PadInput): Set<PadAction> {
  const button = (index: number) => input.buttons[index] ?? false;
  const [x = 0, y = 0] = input.axes;
  const found = new Set<PadAction>();
  if (button(12) || y < -STICK) found.add('up');
  if (button(13) || y > STICK) found.add('down');
  if (button(14) || x < -STICK) found.add('left');
  if (button(15) || x > STICK) found.add('right');
  if (button(0)) found.add('activate');
  if (button(1)) found.add('back');
  return found;
}

export function padStep(held: Held, input: PadInput, now: number): { held: Held; fire: PadAction[] } {
  const down = pressed(input);
  const next: Held = {};
  const fire: PadAction[] = [];
  for (const action of down) {
    const due = held[action];
    const repeats = REPEATS.includes(action);
    if (due === undefined) {
      fire.push(action);
      next[action] = repeats ? now + FIRST_REPEAT : Infinity;
    } else if (now >= due) {
      fire.push(action);
      next[action] = now + REPEAT;
    } else {
      next[action] = due;
    }
  }
  return { held: next, fire };
}

function run(action: PadAction, onBack: () => void): void {
  document.documentElement.dataset.nav = 'pad';
  if (action === 'up') moveFocus(-1);
  else if (action === 'down') moveFocus(1);
  else if (action === 'left') moveSideways(-1);
  else if (action === 'right') moveSideways(1);
  else if (action === 'activate') activate();
  else goBack(onBack);
}

/** Quand le navigateur voit une manette (Windows, ou mode Jeu) ; sinon Steam la change en clavier. */
export function installGamepad(onBack: () => void): () => void {
  if (typeof navigator.getGamepads !== 'function') return () => {};
  let frame = 0;
  let held: Held = {};
  const loop = () => {
    frame = 0;
    const pads = navigator.getGamepads().filter((pad): pad is Gamepad => pad !== null && pad.connected);
    if (pads.length === 0) return;
    const merged: PadInput = { buttons: [], axes: [0, 0] };
    for (const pad of pads) {
      pad.buttons.forEach((b, i) => (merged.buttons[i] = merged.buttons[i] || b.pressed));
      for (const i of [0, 1]) if (Math.abs(pad.axes[i] ?? 0) > Math.abs(merged.axes[i])) merged.axes[i] = pad.axes[i];
    }
    const step = padStep(held, merged, performance.now());
    held = step.held;
    if (document.hasFocus()) for (const action of step.fire) run(action, onBack);
    frame = requestAnimationFrame(loop);
  };
  const start = () => {
    if (frame === 0) frame = requestAnimationFrame(loop);
  };
  const pointer = () => delete document.documentElement.dataset.nav;
  const key = () => delete document.documentElement.dataset.nav;
  window.addEventListener('gamepadconnected', start);
  window.addEventListener('pointerdown', pointer);
  window.addEventListener('keydown', key);
  start();
  return () => {
    window.removeEventListener('gamepadconnected', start);
    window.removeEventListener('pointerdown', pointer);
    window.removeEventListener('keydown', key);
    if (frame !== 0) cancelAnimationFrame(frame);
  };
}
