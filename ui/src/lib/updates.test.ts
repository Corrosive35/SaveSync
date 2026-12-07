import { describe, expect, it } from 'vitest';

import { tu, updateAction, updateLine, type UpdateView } from './updates';

const BANNED = /\b(synchro\w*|push|pull|backend|prefix|compatdata|appid|mdns|token|manifest|écras\w*)\b/i;

function view(patch: Partial<UpdateView>): UpdateView {
  return { mode: 'install', prerelease: false, phase: 'idle', version: null, message: null, ...patch };
}

describe('mises à jour', () => {
  it('disent où en est la recherche', () => {
    expect(updateLine(view({}))).toBeNull();
    expect(updateLine(view({ phase: 'checking' }))).toBe(tu.checking);
    expect(updateLine(view({ phase: 'up_to_date' }))).toBe('SaveSync est à jour.');
    expect(updateLine(view({ phase: 'available', version: '1.1.0' }))).toBe('Version 1.1.0 disponible.');
    expect(updateLine(view({ phase: 'available', version: '1.1.0', mode: 'notify' }))).toBe(
      'La version 1.1.0 est disponible : téléchargez-la depuis sa page.',
    );
    expect(updateLine(view({ phase: 'downloading', version: '1.1.0' }))).toBe(tu.downloading);
  });

  it('montrent l’explication du serveur en priorité', () => {
    const waiting = 'Un jeu est ouvert : SaveSync se mettra à jour après la partie.';
    expect(updateLine(view({ phase: 'available', version: '1.1.0', message: waiting }))).toBe(waiting);
  });

  it('proposent installer, ou la page de téléchargement quand l’app ne peut pas se remplacer', () => {
    expect(updateAction(view({ phase: 'available', version: '1.1.0' }))).toBe(tu.install);
    expect(updateAction(view({ phase: 'available', version: '1.1.0', mode: 'notify' }))).toBe(tu.openPage);
    expect(updateAction(view({ phase: 'failed', version: '1.1.0', message: 'Installation impossible.' }))).toBe(
      tu.openPage,
    );
    expect(updateAction(view({ phase: 'failed', message: 'Recherche impossible.' }))).toBeNull();
    expect(updateAction(view({ phase: 'up_to_date' }))).toBeNull();
    expect(updateAction(view({ phase: 'downloading', version: '1.1.0' }))).toBeNull();
  });

  it('gardent le vocabulaire de l’interface et le vouvoiement', () => {
    for (const value of Object.values(tu)) {
      const text = typeof value === 'function' ? (value as (v: string) => string)('1.1.0') : value;
      expect(text).not.toMatch(BANNED);
      expect(text).not.toMatch(/\b(tu|ton|ta|tes)\b/i);
    }
  });
});
