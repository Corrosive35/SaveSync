import { describe, expect, it } from 'vitest';

import { isLink, looksComplete, ti } from './invite';
import { tc } from './covers.svelte';

const BANNED = /\b(synchro\w*|push|pull|backend|prefix|compatdata|appid|mdns|token|manifest|écras\w*)\b/i;

describe('saisie du code', () => {
  it('reconnaît un lien collé', () => {
    const link = ' savesync://invite?server=tower:7420&fp=ab&code=7K3QDM9XAB ';
    expect(isLink(link)).toBe(true);
    expect(looksComplete(link)).toBe(true);
    expect(isLink('savesync:/')).toBe(false);
  });

  it('sait quand le code est complet, quelle que soit sa forme', () => {
    expect(looksComplete('7K3QD-M9XA')).toBe(false);
    expect(looksComplete('7K3QD-M9XAB')).toBe(true);
    expect(looksComplete('7k3qd m9xab')).toBe(true);
    expect(looksComplete('7K3QD-M9XAB1')).toBe(false);
    expect(looksComplete('')).toBe(false);
  });
});

describe('textes de l’invitation et des jaquettes', () => {
  it('gardent le vocabulaire de l’interface et le vouvoiement', () => {
    for (const value of [...Object.values(ti), ...Object.values(tc)]) {
      const text = typeof value === 'function' ? (value as (a: string) => string)('Tower') : value;
      expect(text).not.toMatch(BANNED);
      expect(text).not.toMatch(/\b(tu|ton|ta|tes)\b/i);
    }
  });
});
