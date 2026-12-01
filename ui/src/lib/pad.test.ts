import { describe, expect, it } from 'vitest';

import { sideNeighbor } from './keys';
import { FIRST_REPEAT, type Held, type PadInput, REPEAT, padStep, pressed } from './pad';

function pad(buttons: number[] = [], axes: number[] = [0, 0]): PadInput {
  const list: boolean[] = [];
  for (const index of buttons) list[index] = true;
  return { buttons: list, axes };
}

describe('manette', () => {
  it('lit la croix, le stick, A et B', () => {
    expect([...pressed(pad([12]))]).toEqual(['up']);
    expect([...pressed(pad([], [0.9, -0.1]))]).toEqual(['right']);
    expect([...pressed(pad([], [0.3, 0.5]))]).toEqual([]);
    expect([...pressed(pad([0, 1]))]).toEqual(['activate', 'back']);
  });

  it('répète une direction tenue, jamais A ni B', () => {
    let held: Held = {};
    const fired: string[][] = [];
    const steps: [PadInput, number][] = [
      [pad([13, 0]), 0],
      [pad([13, 0]), 100],
      [pad([13, 0]), FIRST_REPEAT],
      [pad([13, 0]), FIRST_REPEAT + REPEAT - 1],
      [pad([13, 0]), FIRST_REPEAT + REPEAT],
      [pad(), FIRST_REPEAT + 2 * REPEAT],
      [pad([13]), 2000],
    ];
    for (const [input, now] of steps) {
      const step = padStep(held, input, now);
      held = step.held;
      fired.push(step.fire);
    }
    expect(fired).toEqual([['down', 'activate'], [], ['down'], [], ['down'], [], ['down']]);
  });

  it("un appui bref sur A ne vaut qu'une fois", () => {
    const first = padStep({}, pad([0]), 0);
    expect(first.fire).toEqual(['activate']);
    expect(padStep(first.held, pad([0]), 10_000).fire).toEqual([]);
    expect(padStep(padStep(first.held, pad(), 20).held, pad([0]), 40).fire).toEqual(['activate']);
  });
});

describe('gauche et droite', () => {
  const box = (left: number, top: number, width = 100, height = 48) => ({
    left,
    right: left + width,
    top,
    bottom: top + height,
  });

  it('vont au voisin le plus proche de la même ligne', () => {
    const current = box(0, 100);
    const others = [box(400, 100), box(120, 110), box(120, 300), box(-200, 100)];
    expect(sideNeighbor(current, others, 1)).toBe(1);
    expect(sideNeighbor(current, others, -1)).toBe(3);
  });

  it('ne changent pas de ligne', () => {
    expect(sideNeighbor(box(0, 100), [box(120, 200), box(0, 300)], 1)).toBe(-1);
  });
});
