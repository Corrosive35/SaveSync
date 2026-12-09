import { describe, expect, it } from 'vitest';

import {
  asideParagraph,
  banner,
  forgetBody,
  fresh,
  problems,
  rowLine,
  sections,
  steamAppId,
  withOption,
  worthChecking,
} from './logic';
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
    launchOption: '"/home/deck/Applications/SaveSync.AppImage" run -- %command%',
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
    steamAppId: 1145360,
    waiting: false,
    retrieved: null,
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
  });

  it("ne propose l'option de lancement qu'aux jeux Steam", () => {
    expect(steamAppId(game())).toBe(1145360);
    expect(steamAppId(game({ key: 'nonsteam:hades', steamAppId: 3_000_000_000 }))).toBeNull();
  });
});

describe('option de lancement', () => {
  const option = '"/home/deck/Applications/SaveSync.AppImage" run -- %command%';

  it('garde les options existantes', () => {
    expect(withOption('', option)).toBe(option);
    expect(withOption('  ', option)).toBe(option);
    expect(withOption('PROTON_LOG=1 %command% -novid', option)).toBe(
      'PROTON_LOG=1 "/home/deck/Applications/SaveSync.AppImage" run -- %command% -novid',
    );
    expect(withOption('-novid -fullscreen', option)).toBe(`${option} -novid -fullscreen`);
  });

  it("ne l'ajoute pas deux fois et remplace un ancien chemin", () => {
    expect(withOption(`gamemoderun ${option}`, option)).toBe(`gamemoderun ${option}`);
    expect(withOption('gamemoderun "/opt/old/SaveSync" run -- %command% -x', option)).toBe(
      `gamemoderun ${option} -x`,
    );
    expect(withOption('"/usr/bin/autre" run -- %command%', option)).toBe(
      `"/usr/bin/autre" run -- ${option}`,
    );
  });

  it('accepte un chemin avec des caractères spéciaux', () => {
    const odd = '"/home/deck/$1 & co/SaveSync" run -- %command%';
    expect(withOption('%command% -x', odd)).toBe(`${odd} -x`);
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

describe('carte des fichiers trouvés à l’installation', () => {
  const aside = (over: Partial<Aside> = {}): Aside => ({
    kind: 'leftovers',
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
      "Les fichiers d'une ancienne installation trouvés sur cet appareil (modifiés le 3 mars 2025) ont été remplacés. Vous pouvez les reprendre jusqu'au 9 décembre 2027.",
    );
    expect(asideParagraph(aside({ kind: 'first_launch', copyPresent: false }))).toBe(
      'Les fichiers créés par votre premier lancement sur cet appareil ont été remplacés. Ils restent dans les versions : vous pouvez les reprendre.',
    );
    expect(forgetBody(aside({ versionPresent: false, copySize: null }))).toBe(
      "La copie de ces fichiers que SaveSync garde sur cet appareil sera effacée. Votre partie actuelle n'est pas touchée. Le serveur ne les garde plus : vous ne pourrez plus les reprendre.",
    );
    expect(forgetBody(aside())).toContain('(12 Mo)');
  });
});
