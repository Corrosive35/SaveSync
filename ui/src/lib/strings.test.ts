import { describe, expect, it } from 'vitest';

import { t } from './strings';

const BANNED = /\b(synchro\w*|push|pull|backend|prefix|compatdata|appid|mdns|token|manifest|écras\w*)\b/i;

function texts(): string[] {
  const out: string[] = [];
  for (const value of Object.values(t)) {
    if (typeof value === 'string') out.push(value);
    else if (typeof value === 'function') {
      const fn = value as (...args: unknown[]) => unknown;
      const result = fn('Steam Deck', 'il y a 2 min', 3);
      if (typeof result === 'string') out.push(result);
    }
  }
  return out;
}

describe("textes de l'interface", () => {
  it('parlent de récupération, jamais de synchro', () => {
    for (const text of texts()) expect(text).not.toMatch(BANNED);
  });

  it('disent d’où vient une partie récupérée', () => {
    expect(t.retrievedLine('Steam Deck', 'il y a 2 min')).toBe('Récupéré depuis Steam Deck · il y a 2 min');
    expect(t.retrievedLine(null, 'hier 21:40')).toBe('Récupéré · hier 21:40');
    expect(t.retrievedFrom('PC Salon', 'il y a 5 min')).toBe('Récupéré depuis PC Salon il y a 5 min');
    expect(t.retrievedFrom(null, "à l'instant")).toBe("Partie la plus récente récupérée à l'instant");
  });

  it('nomment le choix sans ambiguïté', () => {
    expect(t.keepThisLabel('PC Salon', 'il y a 3 h')).toBe('Garder la partie de PC Salon sauvegardée il y a 3 h');
    expect(t.versionTitle("d'hier à 21:40")).toBe("Version d'hier à 21:40");
  });
});
