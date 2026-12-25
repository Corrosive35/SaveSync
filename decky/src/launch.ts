import { toaster } from '@decky/api';

import { backend } from './backend';
import { canSetLaunchOptions, readLaunchOptions, runningAppId, writeLaunchOptions } from './steam';
import { progressToast } from './logic';
import type { PlannedOption } from './types';

let syncing = false;

/** Mode Jeu : Steam est ouvert, l'option ne peut être posée ou retirée que par son client. */
export async function syncLaunchOptions(): Promise<number> {
  if (syncing || !canSetLaunchOptions()) return 0;
  syncing = true;
  try {
    const plan = await backend.launchPlan();
    if (!plan.ok || !(plan.data.enabled || plan.data.removing) || plan.data.appids.length === 0) return 0;
    const current: { appid: number; options: string }[] = [];
    for (const appid of plan.data.appids) {
      const options = await readLaunchOptions(appid);
      // Options illisibles : on n'y touche pas plutôt que de risquer de les effacer.
      if (options !== null) current.push({ appid, options });
    }
    const decided = await backend.launchDecide(current);
    if (!decided.ok || decided.data.length === 0) return 0;
    const applied: PlannedOption[] = [];
    for (const planned of decided.data) {
      writeLaunchOptions(planned.appid, planned.options);
      if ((await readLaunchOptions(planned.appid)) === planned.options) applied.push(planned);
    }
    if (applied.length > 0) await backend.launchApplied(applied);
    return applied.length;
  } catch {
    return 0;
  } finally {
    syncing = false;
  }
}

const POLL = 1_000;
const WATCH_FOR = 5 * 60_000;
const MAX_TOASTS = 2;

/** Un jeu démarre : la récupération avant le lancement est suivie, au plus deux toasts. */
export function watchLaunches(): () => void {
  let lastApp: number | null = null;
  let until = 0;
  let shown = 0;
  let seen = '';
  let since = 0;
  const tick = async () => {
    const app = runningAppId();
    if (app !== null && app !== lastApp) {
      until = Date.now() + WATCH_FOR;
      shown = 0;
      since = Date.now() - 10_000;
    }
    lastApp = app;
    if (Date.now() > until || shown >= MAX_TOASTS) return;
    const result = await backend.launchProgress();
    if (!result.ok || !result.data || result.data.updatedMs < since) return;
    const id = `${result.data.game}:${result.data.phase}:${result.data.startedMs}`;
    if (id === seen) return;
    const toast = progressToast(result.data, Date.now());
    if (toast) {
      seen = id;
      toaster.toast(toast);
      shown += 1;
    }
  };
  const timer = setInterval(tick, POLL);
  return () => clearInterval(timer);
}
