import type { FolderPreview } from './api';
import { relativeTime, size } from './format';
import { t } from './strings';

export function previewText(preview: FolderPreview, adding: boolean): string {
  if (preview.files > 0) return t.folderContent(preview.files, size(preview.size));
  return preview.onServer && !adding ? t.folderEmptyOnServer : t.folderEmpty;
}

/** Avec un second dossier, le jeu est déjà à jour : rien n'est à départager avec le serveur. */
export function previewNotes(preview: FolderPreview, adding: boolean, now: number = Date.now()): string[] {
  const notes: string[] = [];
  if (preview.newestMs !== null) notes.push(t.folderNewest(relativeTime(preview.newestMs, now)));
  if (preview.replaces) notes.push(t.folderReplaces);
  if (preview.onServer && preview.files > 0 && !adding) notes.push(t.folderOnServer);
  return notes;
}

/** Fermée pendant l'enregistrement, la fenêtre perdrait le message d'échec. */
export function cancelUnless(saving: boolean, event: Event, close: () => void): void {
  event.preventDefault();
  if (!saving) close();
}
