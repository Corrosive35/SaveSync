const KEY = 'savesync.launchNewSeen';

export function launchOfferSeen(): boolean {
  try {
    return localStorage.getItem(KEY) === '1';
  } catch {
    return false;
  }
}

export function seeLaunchOffer() {
  try {
    localStorage.setItem(KEY, '1');
  } catch {
    // Sans stockage, la proposition reviendra au prochain démarrage.
  }
}
