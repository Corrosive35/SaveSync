import type { FolderPreview, SuggestedFolder, Suggestions } from './api';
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

/** `replaced` : chemin de la carte d'où vient la demande, seule à ne plus être sauvegardée. */
export function folderHelp(adding: boolean, replaced: string | null, choices: number): string {
  if (choices > 0) return t.suggestedHelp;
  if (replaced !== null) return t.replaceGuessHelp(placeTarget(replaced).name);
  return adding ? t.addFolderHelp : t.folderHelp;
}

export interface PlaceTarget {
  /** Les seuls fichiers concernés, quand ce n'est pas tout le dossier. */
  files: string | null;
  folder: string;
  name: string;
}

/** Un même dossier peut avoir une carte par type de fichiers : chacune dit lesquels. */
export function placeTarget(path: string): PlaceTarget {
  const separator = path.includes('/') ? '/' : '\\';
  const parts = path.split(separator);
  const last = parts.pop() ?? '';
  if (!last.includes('*')) return { files: null, folder: path, name: t.placeFolder(last) };
  const deep = last !== '**' && parts[parts.length - 1] === '**';
  if (deep) parts.pop();
  const files = t.placeFiles(last);
  return {
    files: t.placeFilesHere(files, deep),
    folder: parts.join(separator),
    name: t.placeFilesOf(files, parts[parts.length - 1] ?? ''),
  };
}

export function suggestedLine(found: SuggestedFolder, now: number = Date.now()): string {
  return t.suggestedLine(found.files, found.modifiedMs === null ? '' : relativeTime(found.modifiedMs, now));
}

/** Invite à rejouer seulement si SaveSync observe ce jeu et n'a pas déjà cherché en vain. */
export function noFolderHint(found: Suggestions | null): string | null {
  if (!found || found.folders.length > 0) return null;
  if (found.foundNothing) return t.suggestedNothing(found.windows);
  return found.watched ? t.suggestedNone(found.fromSteam) : null;
}

/** Fermée pendant l'enregistrement, la fenêtre perdrait le message d'échec. */
export function cancelUnless(saving: boolean, event: Event, close: () => void): void {
  event.preventDefault();
  if (!saving) close();
}
