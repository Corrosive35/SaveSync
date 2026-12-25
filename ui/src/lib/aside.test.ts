import { describe, expect, it } from 'vitest';

import type { AsideView } from './api';
import { asideParagraph, forgetBody } from './aside';

const card = (change: Partial<AsideView> = {}): AsideView => ({
  fromDevice: 'Bazzite',
  filesModifiedMs: new Date(2025, 2, 3, 18, 0).getTime(),
  untilMs: new Date(2027, 11, 9, 10, 0).getTime(),
  versionId: '019ad2a4-6c00-7000-8000-000000000042',
  versionSeq: 42,
  copyPresent: true,
  copySize: 12 * 1024 * 1024,
  versionPresent: true,
  gameRunning: false,
  ...change,
});

describe('carte des fichiers qui étaient sur cet appareil', () => {
  it('dit ce qui a été mis en place et jusqu’à quand reprendre les fichiers d’ici', () => {
    expect(asideParagraph(card())).toBe(
      "La partie de Bazzite a été mise en place. Les fichiers qui étaient déjà ici, modifiés le 3 mars 2025, sont gardés jusqu'au 9 décembre 2027.",
    );
    expect(asideParagraph(card({ filesModifiedMs: null, fromDevice: null }))).toBe(
      "La partie la plus récente a été mise en place. Les fichiers qui étaient déjà ici sont gardés jusqu'au 9 décembre 2027.",
    );
    expect(asideParagraph(card({ copyPresent: false }))).toBe(
      'La partie de Bazzite a été mise en place. Les fichiers qui étaient déjà ici, modifiés le 3 mars 2025, restent dans les versions du serveur.',
    );
  });

  it('prévient de ce que « Ne plus les garder » efface', () => {
    expect(forgetBody(card())).toBe(
      "La copie de ces fichiers que SaveSync garde sur cet appareil (12 Mo) sera effacée. Votre partie actuelle n'est pas touchée. Ils restent dans les versions du serveur, qui pourra les effacer au fil des nouvelles sauvegardes.",
    );
    expect(forgetBody(card({ versionPresent: false, copySize: null }))).toBe(
      "La copie de ces fichiers que SaveSync garde sur cet appareil sera effacée. Votre partie actuelle n'est pas touchée. Le serveur ne les garde plus : vous ne pourrez plus les reprendre.",
    );
    expect(forgetBody(card({ versionPresent: null }))).toContain(
      "Le serveur est injoignable : s'il ne les garde plus, vous ne pourrez plus les reprendre.",
    );
  });
});
