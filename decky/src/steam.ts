import { Router } from '@decky/ui';

export function capsule(appId: number | null): string | null {
  if (appId === null) return null;
  try {
    const overview = window.appStore?.GetAppOverviewByAppID(appId);
    return overview ? window.appStore.GetVerticalCapsuleURLForApp(overview) || null : null;
  } catch {
    return null;
  }
}

export function runningAppId(): number | null {
  try {
    return Router.MainRunningApp?.appid ?? null;
  } catch {
    return null;
  }
}

export function canSetLaunchOptions(): boolean {
  return typeof window.SteamClient?.Apps?.SetAppLaunchOptions === 'function';
}

export function readLaunchOptions(appId: number): Promise<string | null> {
  try {
    const known = window.appDetailsStore?.GetAppDetails(appId)?.strLaunchOptions;
    if (typeof known === 'string') return Promise.resolve(known);
  } catch {
    // Pas encore chargées : on les demande au client ci-dessous.
  }
  return new Promise((resolve) => {
    let done = false;
    let stop: (() => void) | null = null;
    const finish = (value: string | null) => {
      if (done) return;
      done = true;
      stop?.();
      resolve(value);
    };
    try {
      const registration = window.SteamClient.Apps.RegisterForAppDetails(appId, (details) =>
        finish(typeof details?.strLaunchOptions === 'string' ? details.strLaunchOptions : null),
      );
      stop = () => registration.unregister();
      if (done) stop();
    } catch {
      finish(null);
    }
    setTimeout(() => finish(null), 3000);
  });
}

export function writeLaunchOptions(appId: number, options: string): void {
  window.SteamClient.Apps.SetAppLaunchOptions(appId, options);
}
