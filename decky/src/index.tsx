import { definePlugin, toaster } from '@decky/api';
import { staticClasses } from '@decky/ui';

import { backend } from './backend';
import { syncLaunchOptions, watchLaunches } from './launch';
import { fresh, problems, worthChecking } from './logic';
import { Panel } from './Panel';
import { SaveSyncIcon } from './parts';
import { t } from './strings';

const SEEN_KEY = 'savesync.notified';
const FIRST_CHECK = 30_000;
const CHECK_EVERY = 60_000;
const LAUNCH_OPTIONS_EVERY = 10 * 60_000;

function loadSeen(): string[] {
  try {
    const raw = JSON.parse(localStorage.getItem(SEEN_KEY) ?? '[]');
    return Array.isArray(raw) ? raw.filter((id): id is string => typeof id === 'string') : [];
  } catch {
    return [];
  }
}

function saveSeen(seen: string[]): void {
  try {
    localStorage.setItem(SEEN_KEY, JSON.stringify(seen));
  } catch {
    // Sans stockage, un problème déjà signalé pourra l'être une fois de plus.
  }
}

/** Un toast seulement pour un problème nouveau : le reste se lit dans le panneau. */
function watchProblems(): () => void {
  let seen = loadSeen();
  let checking = false;
  const check = async () => {
    if (checking) return;
    checking = true;
    try {
      const status = await backend.status();
      if (!status.ok) return;
      const worth = worthChecking(status.data);
      if (!worth && seen.length === 0) return;
      const games = worth ? await backend.games() : null;
      if (games && !games.ok) return;
      const result = fresh(problems(status.data, games?.data.games ?? []), seen);
      seen = result.seen;
      saveSeen(seen);
      for (const problem of result.show) toaster.toast({ title: t.app, body: problem.body });
    } finally {
      checking = false;
    }
  };
  const first = setTimeout(check, FIRST_CHECK);
  const timer = setInterval(check, CHECK_EVERY);
  return () => {
    clearTimeout(first);
    clearInterval(timer);
  };
}

function keepLaunchOptions(): () => void {
  const first = setTimeout(syncLaunchOptions, FIRST_CHECK);
  const timer = setInterval(syncLaunchOptions, LAUNCH_OPTIONS_EVERY);
  return () => {
    clearTimeout(first);
    clearInterval(timer);
  };
}

export default definePlugin(() => {
  const stops = [watchProblems(), keepLaunchOptions(), watchLaunches()];
  const stop = () => stops.forEach((s) => s());
  return {
    name: 'SaveSync',
    titleView: <div className={staticClasses.Title}>SaveSync</div>,
    content: <Panel />,
    icon: <SaveSyncIcon />,
    onDismount: stop,
  };
});
