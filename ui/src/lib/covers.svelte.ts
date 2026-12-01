import { convertFileSrc, invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

export interface CoverSettings {
  steamgriddb: boolean;
}

export const coverApi = {
  settings: () => invoke<CoverSettings>('cover_settings'),
  setSteamGridDbKey: (key: string | null) => invoke<void>('set_steamgriddb_key', { key }),
};

/** Change quand une image arrive : l'adresse change aussi, l'image est relue. */
export const coverVersions = $state<{ all: number; byKey: Record<string, number> }>({ all: 0, byKey: {} });

let listening = false;

export function watchCovers(): void {
  if (listening) return;
  listening = true;
  listen<{ key: string }>('cover-ready', (event) => {
    const key = event.payload.key;
    coverVersions.byKey[key] = (coverVersions.byKey[key] ?? 0) + 1;
  });
  listen('covers-changed', () => {
    coverVersions.all += 1;
  });
}

export function coverQuery(name: string, version: number): string {
  return `name=${encodeURIComponent(name)}&v=${version}`;
}

export function coverSrc(key: string, name: string, version: number): string {
  return `${convertFileSrc(key, 'cover')}?${coverQuery(name, version)}`;
}

export const tc = {
  steamGridDb: 'Jaquettes des jeux hors de Steam',
  steamGridDbHelp:
    "SaveSync affiche l'image de Steam ou du lanceur de chaque jeu. Pour les autres, il peut demander une jaquette à SteamGridDB avec votre clé d'API (compte gratuit sur steamgriddb.com, Préférences › API).",
  steamGridDbLabel: "Clé d'API SteamGridDB",
  steamGridDbSaved: 'Clé enregistrée.',
  steamGridDbRemove: 'Retirer la clé',
  save: 'Enregistrer',
};
