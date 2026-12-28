import { describe, expect, it, vi } from 'vitest';

import type { FolderPreview } from './api';
import { cancelUnless, previewNotes, previewText } from './folder';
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
