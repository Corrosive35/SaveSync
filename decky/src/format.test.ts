import { describe, expect, it } from 'vitest';

import * as app from '../../ui/src/lib/format';
import * as here from './format';

describe("mêmes mots que l'app", () => {
  const now = new Date(2026, 11, 1, 20, 0).getTime();
  const moments = [now - 5_000, now - 3 * 60_000, now - 5 * 3_600_000, now - 26 * 3_600_000, now - 9 * 86_400_000,
    new Date(2025, 2, 4, 9, 30).getTime()];

  it('pour les dates', () => {
    for (const ms of moments) {
      expect(here.relativeTime(ms, now)).toBe(app.relativeTime(ms, now));
      expect(here.dayAndTime(ms, now)).toBe(app.dayAndTime(ms, now));
      expect(here.versionDate(ms, now)).toBe(app.versionDate(ms, now));
    }
  });

  it('pour les tailles, les fichiers et les vignettes', () => {
    for (const bytes of [0, 900, 2048, 5_000_000, 3_400_000_000]) expect(here.size(bytes)).toBe(app.size(bytes));
    for (const [added, replaced] of [[0, 0], [1, 0], [0, 2], [3, 1]]) {
      expect(here.fileCounts(added, replaced)).toBe(app.fileCounts(added, replaced));
    }
    for (const name of ['Hades', 'élan', '1000xRESIST', '']) {
      expect(here.initial(name)).toBe(app.initial(name));
      expect(here.hue(name)).toBe(app.hue(name));
    }
  });
});
