import { describe, expect, it } from 'vitest';

import {
  dayAndTime,
  dayLabel,
  fileCounts,
  groupByDay,
  hue,
  initial,
  plural,
  relativeTime,
  size,
  suggestedName,
  timeOfDay,
  versionDate,
} from './format';

const now = new Date(2026, 10, 29, 22, 15).getTime();
const at = (day: number, hour: number, minute = 0, month = 10, year = 2026) =>
  new Date(year, month, day, hour, minute).getTime();

describe('temps relatif', () => {
  it('parle comme un humain', () => {
    expect(relativeTime(now, now)).toBe("à l'instant");
    expect(relativeTime(now - 30_000, now)).toBe("à l'instant");
    expect(relativeTime(now - 3 * 60_000, now)).toBe('il y a 3 min');
    expect(relativeTime(now - 59 * 60_000, now)).toBe('il y a 59 min');
    expect(relativeTime(at(29, 17, 10), now)).toBe('il y a 5 h');
    expect(relativeTime(at(28, 21, 40), now)).toBe('hier 21:40');
    expect(relativeTime(at(26, 9), now)).toBe('il y a 3 jours');
    expect(relativeTime(at(12, 9, 0, 9), now)).toBe('le 12 octobre');
    expect(relativeTime(at(3, 9, 0, 0, 2025), now)).toBe('le 3 janvier 2025');
  });

  it('juste après minuit, hier reste hier', () => {
    const justAfterMidnight = at(29, 0, 20);
    expect(relativeTime(at(28, 23, 50), justAfterMidnight)).toBe('il y a 30 min');
    expect(relativeTime(at(28, 22, 0), justAfterMidnight)).toBe('hier 22:00');
  });

  it("ne part jamais dans le futur à cause d'une horloge en avance", () => {
    expect(relativeTime(now + 5 * 60_000, now)).toBe("à l'instant");
  });

  it('heures et dates complètes', () => {
    expect(timeOfDay(at(29, 9, 5))).toBe('09:05');
    expect(versionDate(at(29, 21, 40), now)).toBe("d'aujourd'hui à 21:40");
    expect(versionDate(at(28, 21, 40), now)).toBe("d'hier à 21:40");
    expect(versionDate(at(23, 8, 0), now)).toBe('du 23 novembre à 08:00');
    expect(versionDate(at(2, 8, 0, 0, 2025), now)).toBe('du 2 janvier 2025 à 08:00');
  });
});

describe('regroupement par jour', () => {
  it('donne des titres de jour lisibles', () => {
    expect(dayLabel(at(29, 1), now)).toBe("Aujourd'hui");
    expect(dayLabel(at(28, 23), now)).toBe('Hier');
    expect(dayLabel(at(23, 12), now)).toBe('Lundi 23 novembre');
    expect(dayLabel(at(31, 12, 0, 11, 2025), now)).toBe('Mercredi 31 décembre 2025');
  });

  it("garde l'ordre des versions", () => {
    const versions = [at(29, 21), at(29, 8), at(28, 23), at(23, 12), at(23, 10)];
    const groups = groupByDay(versions, (v) => v, now);
    expect(groups.map((g) => [g.label, g.items.length])).toEqual([
      ["Aujourd'hui", 2],
      ['Hier', 1],
      ['Lundi 23 novembre', 2],
    ]);
    expect(groups[2].items).toEqual([at(23, 12), at(23, 10)]);
    expect(groupByDay([], (v: number) => v, now)).toEqual([]);
  });
});

describe('tailles', () => {
  it('en octets, au format français', () => {
    expect(size(0)).toBe('0 o');
    expect(size(512)).toBe('512 o');
    expect(size(2048)).toBe('2 Ko');
    expect(size(1536)).toBe('1,5 Ko');
    expect(size(4.2 * 1024 * 1024)).toBe('4,2 Mo');
    expect(size(12.6 * 1024 * 1024)).toBe('13 Mo');
    expect(size(1.5 * 1024 ** 3)).toBe('1,5 Go');
  });
});

describe('textes', () => {
  it('accorde les pluriels', () => {
    expect(plural(0, 'jeu', 'jeux')).toBe('0 jeu');
    expect(plural(1, 'jeu', 'jeux')).toBe('1 jeu');
    expect(plural(23, 'jeu', 'jeux')).toBe('23 jeux');
    expect(fileCounts(2, 1)).toBe('1 fichier remplacé, 2 ajoutés');
    expect(fileCounts(1, 0)).toBe('1 fichier ajouté');
    expect(fileCounts(0, 3)).toBe('3 fichiers remplacés');
    expect(fileCounts(0, 0)).toBe('aucun fichier');
  });

  it('vignettes', () => {
    expect(initial('Hades')).toBe('H');
    expect(initial('éa')).toBe('É');
    expect(initial('  7 Days to Die')).toBe('7');
    expect(initial('…')).toBe('?');
    expect(hue('Hades')).toBe(hue('Hades'));
    expect(hue('Hades')).toBeGreaterThanOrEqual(0);
    expect(hue('Hades')).toBeLessThan(360);
  });
});

describe('date et heure', () => {
  it('se lit seule, sous un temps relatif', () => {
    expect(dayAndTime(at(29, 13, 43), now)).toBe("Aujourd'hui à 13:43");
    expect(dayAndTime(at(28, 21, 40), now)).toBe('Hier à 21:40');
    expect(dayAndTime(at(26, 9, 5), now)).toBe('Jeudi 26 novembre à 09:05');
  });
});

describe('nom proposé pour un jeu ajouté à la main', () => {
  it('prend le dossier du jeu plutôt que « Saves »', () => {
    expect(suggestedName('/home/deck/Games/Petit Jeu/Saves')).toBe('Petit Jeu');
    expect(suggestedName('C:\\Users\\Ana\\Documents\\Ведьмак\\saved games\\profiles')).toBe('Ведьмак');
    expect(suggestedName('/jeux/Celeste/')).toBe('Celeste');
    expect(suggestedName('/home/ana/Jeux/Mon jeu/Sauvegardes')).toBe('Mon jeu');
    expect(suggestedName('D:\\Saves')).toBe('Saves');
    expect(suggestedName('')).toBe('');
  });
});
