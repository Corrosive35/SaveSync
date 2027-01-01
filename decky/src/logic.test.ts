import { describe, expect, it } from 'vitest';

import {
  asideParagraph,
  banner,
  forgetBody,
  missingNote,
  fresh,
  placeLines,
  problems,
  progressToast,
  rowLine,
  sections,
  steamAppId,
  worthChecking,
} from './logic';
import { t } from './strings';
import type { Aside, Game, Status } from './types';

const NOW = new Date(2026, 11, 1, 20, 0).getTime();
const MIN = 60_000;

function status(over: Partial<Status> = {}): Status {
  return {
    health: 'up_to_date',
    headline: 'Tout est sauvegardé',
    linked: true,
    serverName: 'Tower',
    deviceName: 'Steam Deck',
    lastBackupMs: NOW - 3 * MIN,
    queuedGames: 0,
    review: 0,
    problems: 0,
    busy: [],
    message: null,
    appVersion: '0.2.0',
    launchOptions: {
      enabled: true,
      offer: false,
      removing: false,
      removalFailed: false,
      unreadable: false,
      sandboxed: false,
      waiting: 0,
      active: 3,
      launcherMissing: false,
    },
    ...over,
  };
}

function game(over: Partial<Game> = {}): Game {
  return {
    key: 'steam:1145360',
    name: 'Hades',
    state: 'ok',
    lastBackupMs: NOW - 3 * MIN,
    message: null,
    lastSeenMs: null,
    steamAppId: 1145360,
    waiting: false,
    retrieved: null,
    pendingFrom: null,
    ...over,
  };
}

describe('bandeau', () => {
  it('dit en une ligne que tout va bien', () => {
    expect(banner(status(), NOW)).toEqual({ tone: 'ok', title: 'Tout est sauvegardé', detail: 'Tower · il y a 3 min' });
    expect(banner(status({ lastBackupMs: null }), NOW).detail).toBe('Tower');
    expect(banner(status({ health: 'attention', headline: '1 jeu à vérifier', review: 1 }), NOW)).toEqual({
      tone: 'warn',
      title: '1 jeu à vérifier',
      detail: 'Tower · il y a 3 min',
    });
  });

  it('annonce le serveur injoignable avec ce qui attend', () => {
    const offline = banner(status({ health: 'offline', headline: 'Serveur injoignable', queuedGames: 2 }), NOW);
    expect(offline).toEqual({
      tone: 'offline',
      title: 'Serveur injoignable',
      detail: '2 jeux seront sauvegardés dès son retour',
    });
    expect(banner(status({ health: 'offline', queuedGames: 0 }), NOW).detail).toBe(
      'Les sauvegardes partiront dès son retour',
    );
  });

  it('renvoie au mode Bureau pour la configuration', () => {
    expect(banner(status({ health: 'unlinked', headline: 'Pas encore relié à un serveur' }), NOW)).toEqual({
      tone: 'off',
      title: 'Pas encore relié à un serveur',
      detail: 'Terminez la configuration dans SaveSync, en mode Bureau.',
    });
  });
});

describe('liste des jeux', () => {
  it('met à part ce qui demande un choix', () => {
    const list = [
      game({ key: 'steam:1', name: 'Elden Ring', state: 'review' }),
      game({ key: 'steam:2', name: 'Celeste', waiting: true }),
      game({ key: 'steam:3' }),
      game({ key: 'steam:4' }),
      game({ key: 'steam:5' }),
    ];
    const split = sections(list, 2);
    expect(split.toCheck.map((g) => g.key)).toEqual(['steam:1', 'steam:2']);
    expect(split.recent.map((g) => g.key)).toEqual(['steam:3', 'steam:4']);
  });

  it('parle en temps humain', () => {
    expect(rowLine(game(), NOW)).toBe('il y a 3 min');
    expect(rowLine(game({ state: 'review' }), NOW)).toBe('Deux parties différentes');
    expect(rowLine(game({ state: 'error', message: 'Disque plein.' }), NOW)).toBe('Disque plein.');
    expect(rowLine(game({ waiting: true }), NOW)).toBe('Une version attend');
    expect(rowLine(game({ state: 'new', lastBackupMs: null }), NOW)).toBe('pas encore sauvegardé');
    const intact = 'Vos versions sont intactes sur le serveur.';
    expect(rowLine(game({ state: 'missing', message: intact }), NOW)).toBe('Sauvegarde introuvable sur cet appareil');
    expect(missingNote(Date.UTC(2026, 11, 20, 12), intact)).toMatch(
      /^Sauvegarde introuvable sur cet appareil\. Trouvée ici pour la dernière fois le .*2026\. Vos versions sont intactes sur le serveur\.$/,
    );
    expect(missingNote(null, null)).toBe('Sauvegarde introuvable sur cet appareil.');
  });

  it('retrouve le numéro Steam dans la clé quand il manque', () => {
    expect(steamAppId(game({ key: 'nonsteam:hades', steamAppId: 3_000_000_000 }))).toBe(3_000_000_000);
    expect(steamAppId(game({ key: 'steam:504230', steamAppId: null }))).toBe(504230);
    expect(steamAppId(game({ key: 'nonsteam:620', steamAppId: null }))).toBeNull();
  });
});

describe('récupération au lancement', () => {
  const progress = {
    game: 'steam:1145360',
    name: 'Hades',
    device: 'PC du salon',
    phase: 'retrieving' as const,
    percent: null,
    reason: null,
    startedMs: NOW,
    updatedMs: NOW,
  };

  it('annonce la récupération puis un échec, jamais la fin', () => {
    expect(progressToast(progress, NOW + 2_000)?.body).toBe('Récupération de la partie de PC du salon avant de lancer « Hades »…');
    expect(
      progressToast({ ...progress, phase: 'failed', reason: 'le serveur est injoignable' }, NOW)?.body,
    ).toBe(
      "« Hades » démarre sans la partie de PC du salon : le serveur est injoignable. Rien n'est perdu.",
    );
    expect(progressToast({ ...progress, phase: 'done' }, NOW + 5_000)).toBeNull();
    expect(progressToast(progress, NOW + 1_000)).toBeNull();
  });

  it('montre une partie en attente', () => {
    expect(rowLine(game({ state: 'pending', pendingFrom: 'PC du salon' }), NOW)).toBe('Partie de PC du salon en attente');
  });
});

describe('notifications', () => {
  it('signale chaque problème une seule fois', () => {
    const list = [game({ key: 'steam:1', name: 'Elden Ring', state: 'review' }), game({ key: 'steam:2' })];
    const first = fresh(problems(status({ review: 1 }), list), []);
    expect(first.show.map((p) => p.body)).toEqual([
      'Deux parties différentes de « Elden Ring » : choisissez celle à garder.',
    ]);
    const second = fresh(problems(status({ review: 1 }), list), first.seen);
    expect(second.show).toEqual([]);
    const solved = fresh(problems(status(), [game({ key: 'steam:1' })]), second.seen);
    expect(solved).toEqual({ show: [], seen: [] });
    const again = fresh(problems(status({ review: 1 }), list), solved.seen);
    expect(again.show).toHaveLength(1);
  });

  it('se tait pour un serveur injoignable', () => {
    const offline = status({ health: 'offline', queuedGames: 3 });
    expect(problems(offline, [game({ state: 'queued' })])).toEqual([]);
    expect(worthChecking(offline)).toBe(false);
    expect(worthChecking(status({ health: 'needs_link' }))).toBe(true);
    expect(problems(status({ health: 'needs_link' }), [])[0].id).toBe('needs_link');
  });

  it('nomme le jeu dont la sauvegarde échoue', () => {
    const failing = game({ state: 'error', message: 'Fichier verrouillé.' });
    expect(problems(status({ problems: 1 }), [failing])[0].body).toBe(
      "« Hades » n'a pas pu être sauvegardé : Fichier verrouillé.",
    );
  });
});

describe('carte des fichiers qui étaient sur cet appareil', () => {
  const aside = (over: Partial<Aside> = {}): Aside => ({
    fromDevice: 'PC Bureau',
    filesModifiedMs: new Date(2025, 2, 3, 18, 0).getTime(),
    untilMs: new Date(2027, 11, 9, 10, 0).getTime(),
    versionId: '019ad2a4-6c00-7000-8000-000000000042',
    versionSeq: 42,
    copyPresent: true,
    copySize: 12 * 1024 * 1024,
    versionPresent: true,
    gameRunning: false,
    ...over,
  });

  it('a le même texte que dans l’app', () => {
    expect(asideParagraph(aside())).toBe(
      "La partie de PC Bureau a été mise en place. Les fichiers qui étaient déjà ici, modifiés le 3 mars 2025, sont gardés jusqu'au 9 décembre 2027.",
    );
    expect(asideParagraph(aside({ fromDevice: null, filesModifiedMs: null, copyPresent: false }))).toBe(
      'La partie la plus récente a été mise en place. Les fichiers qui étaient déjà ici restent dans les versions du serveur.',
    );
    expect(forgetBody(aside({ versionPresent: false, copySize: null }))).toBe(
      "La copie de ces fichiers que SaveSync garde sur cet appareil sera effacée. Votre partie actuelle n'est pas touchée. Le serveur ne les garde plus : vous ne pourrez plus les reprendre.",
    );
    expect(forgetBody(aside())).toContain('(12 Mo)');
  });
});

describe('emplacements à confirmer', () => {
  it("ne conseille de ne rien faire que si rien n'est encore sauvegardé", () => {
    expect(t.placeFrom('PC Salon', false)).toContain('ne faites rien');
    for (const text of [t.placesHelp, t.placeFrom(null, true), t.placeFrom('PC Salon', true)]) {
      expect(text).not.toContain('ne faites rien');
    }
    expect(t.placeFrom(null, true)).toContain('refusez-le dans SaveSync, en mode Bureau');
  });

  it('nomme les fichiers quand le chemin finit par un motif', () => {
    expect(placeLines('/jeux/Petit Jeu/*.dat')).toEqual(['Les fichiers .dat de ce dossier :', '/jeux/Petit Jeu']);
    expect(placeLines('/jeux/Petit Jeu/**/*.sav')).toEqual([
      'Les fichiers .sav de ce dossier et de ses sous-dossiers :',
      '/jeux/Petit Jeu',
    ]);
    expect(placeLines('/jeux/Petit Jeu/**')).toEqual(['Tous les fichiers de ce dossier :', '/jeux/Petit Jeu']);
    expect(placeLines('/jeux/Petit Jeu/slot*.dat')[0]).toBe('Les fichiers slot*.dat de ce dossier :');
    expect(placeLines('/jeux/Petit Jeu/Saves')).toEqual(['/jeux/Petit Jeu/Saves']);
  });
});
