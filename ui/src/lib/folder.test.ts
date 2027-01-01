import { describe, expect, it, vi } from 'vitest';

import type { FolderPreview, SuggestedFolder, Suggestions } from './api';
import { cancelUnless, folderHelp, noFolderHint, placeTarget, previewNotes, previewText, suggestedLine } from './folder';
import { t } from './strings';

const NOW = 1_800_000_000_000;

function preview(changes: Partial<FolderPreview> = {}): FolderPreview {
  return {
    folder: '/jeux/Saves',
    files: 2,
    size: 2048,
    names: ['a.sav', 'b.sav'],
    newestMs: NOW - 5 * 60_000,
    onServer: false,
    replaces: false,
    ...changes,
  };
}

describe('aperçu du dossier choisi', () => {
  it('annonce la restauration dans un dossier vide', () => {
    const empty = { files: 0, size: 0, names: [], newestMs: null };
    expect(previewText(preview(empty), false)).toBe(t.folderEmpty);
    expect(previewText(preview({ ...empty, onServer: true }), false)).toBe(t.folderEmptyOnServer);
    expect(previewText(preview({ ...empty, onServer: true }), true)).toBe(t.folderEmpty);
    expect(previewNotes(preview({ ...empty, onServer: true }), false, NOW)).toEqual([]);
  });

  it('ne parle de deux parties que pour le premier dossier', () => {
    expect(previewNotes(preview({ onServer: true }), false, NOW)).toContain(t.folderOnServer);
    expect(previewNotes(preview({ onServer: true }), true, NOW)).not.toContain(t.folderOnServer);
  });

  it('date le fichier le plus récent', () => {
    expect(previewNotes(preview(), false, NOW)).toEqual(['Dernière modification : il y a 5 min']);
  });

  it('dit quand ce dossier remplace ce qui était trouvé', () => {
    expect(previewNotes(preview({ replaces: true }), false, NOW)).toContain(t.folderReplaces);
  });
});

describe('dossiers proposés', () => {
  const found: SuggestedFolder = {
    folder: '/jeux/Studio/Saves',
    short: 'Studio/Saves',
    files: 3,
    modifiedMs: NOW - 5 * 60_000,
  };

  it('disent combien de fichiers ont changé, et quand', () => {
    expect(suggestedLine(found, NOW)).toBe('3 fichiers modifiés · il y a 5 min');
    expect(suggestedLine({ ...found, files: 1, modifiedMs: null }, NOW)).toBe('1 fichier modifié');
  });

  it("changent l'aide de la fenêtre", () => {
    expect(folderHelp(false, null, 2)).toBe(t.suggestedHelp);
    expect(folderHelp(false, null, 0)).toBe(t.folderHelp);
    expect(folderHelp(true, null, 0)).toBe(t.addFolderHelp);
    expect(folderHelp(true, '/jeux/Petit Jeu/*.dat', 0)).toContain('les fichiers .dat du dossier «\u00a0Petit Jeu\u00a0»');
  });

  it("n'invitent à rejouer que si cela peut servir", () => {
    const none: Suggestions = { folders: [], watched: true, foundNothing: false, fromSteam: true, windows: true };
    expect(noFolderHint(none)).toBe(t.suggestedNone(true));
    expect(noFolderHint({ ...none, watched: false })).toBeNull();
    expect(noFolderHint({ ...none, folders: [found] })).toBeNull();
    expect(noFolderHint(null)).toBeNull();
    expect(noFolderHint({ ...none, foundNothing: true })).toBe(t.suggestedNothing(true));
    expect(t.suggestedNothing(true)).toContain('ProgramData');
    expect(t.suggestedNothing(false)).not.toContain('ProgramData');
  });
});

describe('emplacement à confirmer', () => {
  it("n'invite à ne rien faire que si rien n'est encore sauvegardé", () => {
    expect(t.placeFrom('PC Salon', false)).toContain('ne faites rien');
    for (const text of [t.placesHelp, t.placeFrom(null, true), t.placeFrom('PC Salon', true)]) {
      expect(text).not.toContain('ne faites rien');
    }
    expect(t.placeFrom(null, true)).toContain('refusez');
  });

  it('nomme les fichiers quand une carte ne concerne pas tout le dossier', () => {
    expect(placeTarget('/jeux/Petit Jeu/*.dat')).toEqual({
      files: 'Les fichiers .dat de ce dossier :',
      folder: '/jeux/Petit Jeu',
      name: 'les fichiers .dat du dossier «\u00a0Petit Jeu\u00a0»',
    });
    expect(placeTarget('C:\\Users\\Ana\\Petit Jeu\\*.sav').folder).toBe('C:\\Users\\Ana\\Petit Jeu');
    expect(placeTarget('/jeux/Petit Jeu/**/*.sav')).toMatchObject({
      files: 'Les fichiers .sav de ce dossier et de ses sous-dossiers :',
      folder: '/jeux/Petit Jeu',
    });
    expect(placeTarget('/jeux/Petit Jeu/**').files).toBe('Tous les fichiers de ce dossier :');
    expect(placeTarget('/jeux/Petit Jeu/slot*.dat').files).toBe('Les fichiers slot*.dat de ce dossier :');
    expect(placeTarget('/jeux/Petit Jeu/Saves')).toEqual({
      files: null,
      folder: '/jeux/Petit Jeu/Saves',
      name: '«\u00a0Saves\u00a0»',
    });
  });
});

describe('fermeture de la fenêtre', () => {
  it('attend la fin de l’enregistrement', () => {
    const event = { preventDefault: vi.fn() } as unknown as Event;
    const close = vi.fn();
    cancelUnless(true, event, close);
    expect(event.preventDefault).toHaveBeenCalledOnce();
    expect(close).not.toHaveBeenCalled();
    cancelUnless(false, event, close);
    expect(close).toHaveBeenCalledOnce();
  });
});
