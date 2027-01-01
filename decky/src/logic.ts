import { longDate, relativeTime, size } from './format';
import { t } from './strings';
import type { Aside, Game, LaunchProgress, Status } from './types';

export type Tone = 'ok' | 'busy' | 'warn' | 'offline' | 'off';

export interface Banner {
  tone: Tone;
  title: string;
  detail: string | null;
}

function serverAndTime(status: Status, now: number): string | null {
  const when = status.lastBackupMs === null ? null : relativeTime(status.lastBackupMs, now);
  return [status.serverName, when].filter((part): part is string => !!part).join(' · ') || null;
}

export function banner(status: Status, now: number = Date.now()): Banner {
  switch (status.health) {
    case 'up_to_date':
      return { tone: 'ok', title: status.headline, detail: serverAndTime(status, now) };
    case 'busy':
      return { tone: 'busy', title: status.headline, detail: status.busy.join(', ') || null };
    case 'offline':
      return { tone: 'offline', title: status.headline, detail: t.waiting(status.queuedGames) };
    case 'attention':
      return { tone: 'warn', title: status.headline, detail: serverAndTime(status, now) };
    case 'needs_link':
      return { tone: 'warn', title: status.headline, detail: status.message };
    case 'unlinked':
    case 'setup':
      return { tone: 'off', title: status.headline, detail: t.setupDesktop };
  }
}

export function needsChoice(game: Game): boolean {
  return game.state === 'review' || game.state === 'error' || game.state === 'missing' || game.waiting;
}

export function rowLine(game: Game, now: number = Date.now()): string {
  switch (game.state) {
    case 'busy':
      return t.stateBusy;
    case 'review':
      return t.stateConflict;
    case 'error':
      return game.message ?? t.stateReview;
    case 'queued':
      return t.stateQueued;
    case 'pending':
      return t.pendingTitle(game.pendingFrom);
    case 'new':
      return t.stateNew;
    case 'missing':
      return t.stateMissing;
    case 'ok':
      if (game.waiting) return t.waitingLine;
      if (game.message) return game.message;
      return game.lastBackupMs === null ? t.stateNew : relativeTime(game.lastBackupMs, now);
  }
}

export function sections(games: Game[], recent: number): { toCheck: Game[]; recent: Game[] } {
  return {
    toCheck: games.filter(needsChoice),
    recent: games.filter((g) => !needsChoice(g)).slice(0, recent),
  };
}

/** Le numéro d'un jeu Steam reste connu par sa clé quand il n'est pas installé ici. */
export function steamAppId(game: Pick<Game, 'key' | 'steamAppId'>): number | null {
  const fromKey = /^steam:(\d+)$/.exec(game.key);
  return game.steamAppId ?? (fromKey ? Number(fromKey[1]) : null);
}

export interface Problem {
  id: string;
  body: string;
}

export function problems(status: Status, games: Game[]): Problem[] {
  const found: Problem[] = [];
  if (status.health === 'needs_link') found.push({ id: 'needs_link', body: t.toastNeedsLink });
  for (const game of games) {
    if (game.state === 'review') found.push({ id: `review:${game.key}`, body: t.toastReview(game.name) });
    if (game.state === 'error') found.push({ id: `error:${game.key}`, body: t.toastError(game.name, game.message) });
  }
  return found;
}

/** Une fois par problème : il ne revient qu'après avoir été réglé puis être réapparu. */
export function fresh(current: Problem[], seen: string[]): { show: Problem[]; seen: string[] } {
  const known = new Set(seen);
  return {
    show: current.filter((p) => !known.has(p.id)),
    seen: current.map((p) => p.id),
  };
}

export function worthChecking(status: Status): boolean {
  return status.health === 'needs_link' || status.review > 0 || status.problems > 0;
}

/** Le texte de la carte : la date des fichiers et l'échéance viennent de cet appareil, jamais de l'étiquette. */
export function asideParagraph(aside: Aside): string {
  const modified = aside.filesModifiedMs !== null ? longDate(aside.filesModifiedMs) : null;
  return t.asideFound(aside.fromDevice, modified, aside.copyPresent ? longDate(aside.untilMs) : null);
}

export function forgetBody(aside: Aside): string {
  const server =
    aside.versionPresent === null
      ? t.forgetUnreachable
      : aside.versionPresent
        ? t.forgetStillThere
        : t.forgetGone;
  return `${t.forgetCopy(aside.copySize === null ? null : size(aside.copySize))} ${server}`;
}

export function missingNote(lastSeenMs: number | null, serverNote: string | null): string {
  const seen = lastSeenMs ? t.missingSeen(longDate(lastSeenMs)) : '';
  return [`${t.stateMissing}.`, seen, serverNote ?? ''].filter(Boolean).join(' ');
}

/** Un même dossier peut avoir une carte par type de fichiers : chacune dit lesquels. */
export function placeLines(path: string): string[] {
  const parts = path.split('/');
  const last = parts.pop() ?? '';
  if (!last.includes('*')) return [path];
  const deep = last !== '**' && parts[parts.length - 1] === '**';
  if (deep) parts.pop();
  return [t.placeFiles(last, deep), parts.join('/')];
}

/** Une récupération instantanée ne dit rien : seulement au-delà de 2 s, ou en cas d'échec. */
export const SHOW_AFTER = 2_000;

export function progressToast(
  progress: LaunchProgress,
  now: number,
): { title: string; body: string; duration?: number } | null {
  if (progress.phase === 'retrieving' && now - progress.startedMs >= SHOW_AFTER)
    return { title: t.app, body: t.launchToast(progress.device, progress.name) };
  if (progress.phase === 'failed' && progress.reason)
    return { title: t.app, body: t.launchFailed(progress.name, progress.device, progress.reason), duration: 8_000 };
  return null;
}
