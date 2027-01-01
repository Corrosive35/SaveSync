type Store = Window['appStore'];
type Overview = { BIsModOrShortcut(): boolean };

const LOOPBACK = 'https://steamloopback.host';
const FIRST_SHORTCUT = 0x80000000;

function attempt<T>(read: () => T): T | null {
  try {
    return read() ?? null;
  } catch {
    return null;
  }
}

/** Relatives chez Steam, et « undefined/… » tant qu'il n'a pas chargé ses adresses. */
function absolute(url: unknown): string | null {
  if (typeof url !== 'string') return null;
  if (/^\/[^/]/.test(url)) return LOOPBACK + url;
  return /^https?:\/\//.test(url) ? url : null;
}

/** Dans l'ordre de la bibliothèque de Steam ; le magasin n'a rien pour un raccourci. */
export function capsules(store: Store | undefined, appId: number | null): string[] {
  const app = appId === null ? null : attempt(() => store?.GetAppOverviewByAppID(appId));
  if (!store || !app || appId === null) return [];
  const reads: (() => unknown)[] = [() => store.GetCustomVerticalCapsuleURLs(app)];
  if (!(attempt(() => (app as unknown as Overview).BIsModOrShortcut()) ?? appId >= FIRST_SHORTCUT)) {
    reads.push(
      () => store.GetCachedVerticalCapsuleURL(app),
      () => store.GetVerticalCapsuleURLForApp(app),
      () => store.GetPregeneratedVerticalCapsuleForApp(app),
    );
  }
  const urls = reads.flatMap((read) => attempt(read)).map(absolute);
  return [...new Set(urls.filter((url): url is string => url !== null))];
}

const AT_ONCE = 2;
const RETRY_AFTER = 2 * 60_000;
const MAX_KEPT = 16_000_000;

/** Images demandées à l'app : peu à la fois, gardées en mémoire, et aucune pour une ligne déjà refermée. */
export function coverLoader(fetch: (key: string) => Promise<string | null>, now: () => number = Date.now) {
  const kept = new Map<string, string>();
  const missed = new Map<string, number>();
  const waiting = new Map<string, Set<(url: string) => void>>();
  const running = new Set<string>();
  let size = 0;

  const keep = (key: string, url: string) => {
    kept.set(key, url);
    size += url.length;
    for (const [old, image] of kept) {
      if (size <= MAX_KEPT || old === key) break;
      kept.delete(old);
      size -= image.length;
    }
  };

  const run = async (key: string) => {
    running.add(key);
    const url = await fetch(key).catch(() => null);
    running.delete(key);
    if (url) keep(key, url);
    else missed.set(key, now());
    const listeners = waiting.get(key);
    waiting.delete(key);
    if (url) listeners?.forEach((done) => done(url));
    next();
  };

  const next = () => {
    for (const key of waiting.keys()) {
      if (running.size >= AT_ONCE) return;
      if (!running.has(key)) run(key);
    }
  };

  return function load(key: string, done: (url: string) => void): () => void {
    const known = kept.get(key);
    if (known) {
      done(known);
      return () => {};
    }
    if (now() - (missed.get(key) ?? -Infinity) < RETRY_AFTER) return () => {};
    const listeners = waiting.get(key) ?? new Set();
    waiting.set(key, listeners.add(done));
    next();
    return () => {
      listeners.delete(done);
      if (listeners.size === 0 && !running.has(key)) waiting.delete(key);
    };
  };
}
