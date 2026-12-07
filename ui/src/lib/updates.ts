import { invoke } from '@tauri-apps/api/core';

export type UpdateMode = 'install' | 'notify';
export type UpdatePhase = 'idle' | 'checking' | 'up_to_date' | 'available' | 'downloading' | 'failed';

export interface UpdateView {
  mode: UpdateMode;
  prerelease: boolean;
  phase: UpdatePhase;
  version: string | null;
  message: string | null;
}

export const updateApi = {
  status: () => invoke<UpdateView>('update_status'),
  check: () => invoke<UpdateView>('check_update'),
  install: () => invoke<UpdateView>('install_update'),
  setPrerelease: (enabled: boolean) => invoke<UpdateView>('set_prerelease', { enabled }),
};

export const tu = {
  title: 'Mises à jour',
  automatic: 'SaveSync se met à jour tout seul, quand vous ne jouez pas et que rien n’est en cours.',
  manual: 'SaveSync est installé par un paquet du système : il vous prévient quand une nouvelle version sort.',
  prerelease: 'Recevoir les préversions',
  prereleaseHelp: 'Versions de test, plus récentes mais moins éprouvées.',
  check: 'Rechercher une mise à jour',
  checking: 'Recherche d’une mise à jour…',
  upToDate: 'SaveSync est à jour.',
  available: (version: string) => `Version ${version} disponible.`,
  availableManual: (version: string) => `La version ${version} est disponible : téléchargez-la depuis sa page.`,
  downloading: 'Téléchargement de la mise à jour…',
  install: 'Installer maintenant',
  openPage: 'Ouvrir la page de téléchargement',
};

export function updateLine(view: UpdateView): string | null {
  if (view.message) return view.message;
  switch (view.phase) {
    case 'checking':
      return tu.checking;
    case 'up_to_date':
      return tu.upToDate;
    case 'downloading':
      return tu.downloading;
    case 'available':
      if (!view.version) return null;
      return view.mode === 'install' ? tu.available(view.version) : tu.availableManual(view.version);
    default:
      return null;
  }
}

export function updateAction(view: UpdateView): string | null {
  if (!view.version) return null;
  if (view.phase === 'available') return view.mode === 'install' ? tu.install : tu.openPage;
  if (view.phase === 'failed') return tu.openPage;
  return null;
}
