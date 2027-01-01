import { describe, expect, it } from 'vitest';

import { capsules, coverLoader } from './covers';

const CELESTE = 504230;
const SHORTCUT = 3_222_111_000;

function store(over: Record<string, unknown> = {}, shortcut = false) {
  return {
    GetAppOverviewByAppID: (appid: number) => ({ appid, BIsModOrShortcut: () => shortcut }),
    GetCustomVerticalCapsuleURLs: (app: { appid: number }) => [`/customimages/${app.appid}p.png?v=1`],
    GetCachedVerticalCapsuleURL: (app: { appid: number }) => [`/assets/${app.appid}/library_600x900.jpg?c=1`],
    GetVerticalCapsuleURLForApp: (app: { appid: number }) => `https://store.test/${app.appid}/library_600x900.jpg?t=1`,
    GetPregeneratedVerticalCapsuleForApp: (app: { appid: number }) => `https://store.test/${app.appid}/portrait.png`,
    ...over,
  } as never;
}

const missing = { GetCustomVerticalCapsuleURLs: undefined, GetCachedVerticalCapsuleURL: undefined };
const STORE = [`https://store.test/${CELESTE}/library_600x900.jpg?t=1`, `https://store.test/${CELESTE}/portrait.png`];

describe('images de Steam', () => {
  it("suit l'ordre de Steam, avec des adresses complètes", () => {
    expect(capsules(store(), CELESTE)).toEqual([
      `https://steamloopback.host/customimages/${CELESTE}p.png?v=1`,
      `https://steamloopback.host/assets/${CELESTE}/library_600x900.jpg?c=1`,
      ...STORE,
    ]);
  });

  it("se passe d'une fonction disparue ou qui échoue", () => {
    expect(capsules(store(missing), CELESTE)).toEqual(STORE);
    const broken = () => {
      throw new Error('disparue');
    };
    expect(capsules(store({ ...missing, GetVerticalCapsuleURLForApp: broken }), CELESTE)).toEqual(STORE.slice(1));
  });

  it('ne demande pas le magasin pour un raccourci', () => {
    const custom = [`https://steamloopback.host/customimages/${SHORTCUT}p.png?v=1`];
    expect(capsules(store({}, true), SHORTCUT)).toEqual(custom);
    const silent = { GetAppOverviewByAppID: (appid: number) => ({ appid }) };
    expect(capsules(store(silent), SHORTCUT)).toEqual(custom);
    expect(capsules(store({ GetCustomVerticalCapsuleURLs: () => [] }, true), SHORTCUT)).toEqual([]);
  });

  it("n'invente rien quand Steam n'est pas prêt", () => {
    expect(capsules(undefined, CELESTE)).toEqual([]);
    expect(capsules(store(), null)).toEqual([]);
    expect(capsules(store({ GetAppOverviewByAppID: () => null }), CELESTE)).toEqual([]);
    const early = { GetVerticalCapsuleURLForApp: () => `undefined/${CELESTE}/library_600x900.jpg?t=0` };
    expect(capsules(store({ ...missing, ...early }), CELESTE)).toEqual(STORE.slice(1));
  });
});

describe("images de l'app", () => {
  function app() {
    const asked: string[] = [];
    const answers = new Map<string, (url: string | null) => void>();
    let time = 0;
    const load = coverLoader(
      (key) => {
        asked.push(key);
        return new Promise((resolve) => answers.set(key, resolve));
      },
      () => time,
    );
    const answer = async (key: string, url: string | null) => {
      answers.get(key)?.(url);
      for (let i = 0; i < 5; i += 1) await Promise.resolve();
    };
    return { asked, load, answer, wait: (ms: number) => (time += ms) };
  }

  it('en demande deux à la fois, une seule fois chacune', async () => {
    const { asked, load, answer } = app();
    const got: string[] = [];
    for (const key of ['a', 'b', 'c', 'a']) load(key, (url) => got.push(url));
    expect(asked).toEqual(['a', 'b']);
    await answer('a', 'data:a');
    expect(asked).toEqual(['a', 'b', 'c']);
    expect(got).toEqual(['data:a', 'data:a']);
    load('a', (url) => got.push(url));
    expect(got).toHaveLength(3);
    expect(asked).toHaveLength(3);
  });

  it('oublie une ligne refermée avant son tour', async () => {
    const { asked, load, answer } = app();
    load('a', () => {});
    load('b', () => {});
    load('c', () => {})();
    await answer('a', null);
    expect(asked).toEqual(['a', 'b']);
  });

  it("ne redemande une image absente qu'après un moment", async () => {
    const { asked, load, answer, wait } = app();
    load('a', () => {});
    await answer('a', null);
    load('a', () => {});
    expect(asked).toEqual(['a']);
    wait(3 * 60_000);
    load('a', () => {});
    expect(asked).toEqual(['a', 'a']);
  });

  it('ne garde pas des images sans limite', async () => {
    const { asked, load, answer } = app();
    const big = 'x'.repeat(9_000_000);
    for (const key of ['a', 'b']) {
      load(key, () => {});
      await answer(key, big);
    }
    load('b', () => {});
    expect(asked).toEqual(['a', 'b']);
    load('a', () => {});
    expect(asked).toEqual(['a', 'b', 'a']);
  });
});
