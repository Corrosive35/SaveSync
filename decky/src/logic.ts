import { longDate, relativeTime, size } from './format';
import { t } from './strings';
import type { Aside, Game, Status } from './types';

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
  return game.state === 'review' || game.state === 'error' || game.waiting;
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
    case 'new':
      return t.stateNew;
    case 'ok':
      if (game.waiting) return t.waitingLine;
      return game.lastBackupMs === null ? t.stateNew : relativeTime(game.lastBackupMs, now);
  }
}

export function sections(games: Game[], recent: number): { toCheck: Game[]; recent: Game[] } {
  return {
    toCheck: games.filter(needsChoice),
    recent: games.filter((g) => !needsChoice(g)).slice(0, recent),
  };
}

export function steamAppId(game: Pick<Game, 'key' | 'steamAppId'>): number | null {
  return game.key.startsWith('steam:') && game.steamAppId !== null ? game.steamAppId : null;
}

const OURS = /"[^"]*"\s+run\s+--\s+%command%/i;

export function hasOption(current: string, option: string): boolean {
  return current.includes(option);
}

/** Les options déjà présentes sont gardées : SaveSync se glisse devant la commande du jeu. */
export function withOption(current: string, option: string): string {
  const existing = current.trim();
  if (existing === '') return option;
  if (hasOption(existing, option)) return existing;
  const ours = existing.match(OURS);
  if (ours && /save ?sync/i.test(ours[0])) return existing.replace(OURS, () => option);
  if (existing.includes('%command%')) return existing.replace('%command%', () => option);
  return `${option} ${existing}`;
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
  const modified =
    aside.kind === 'leftovers' && aside.filesModifiedMs !== null ? longDate(aside.filesModifiedMs) : null;
  const found = t.asideFound(aside.kind, modified);
  return aside.copyPresent ? `${found} ${t.asideUntil(longDate(aside.untilMs))}` : `${found} ${t.asideInVersions}`;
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
