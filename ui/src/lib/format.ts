const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

const timeFormat = new Intl.DateTimeFormat('fr-FR', { hour: '2-digit', minute: '2-digit' });
const dayFormat = new Intl.DateTimeFormat('fr-FR', { weekday: 'long', day: 'numeric', month: 'long' });
const dayYearFormat = new Intl.DateTimeFormat('fr-FR', {
  weekday: 'long',
  day: 'numeric',
  month: 'long',
  year: 'numeric',
});
const dateFormat = new Intl.DateTimeFormat('fr-FR', { day: 'numeric', month: 'long' });
const dateYearFormat = new Intl.DateTimeFormat('fr-FR', { day: 'numeric', month: 'long', year: 'numeric' });

export function capitalize(text: string): string {
  return text.charAt(0).toLocaleUpperCase('fr-FR') + text.slice(1);
}

export function plural(count: number, one: string, many: string): string {
  return `${count} ${count > 1 ? many : one}`;
}

function startOfDay(ms: number): number {
  const date = new Date(ms);
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
}

/** Écart en jours de calendrier, insensible aux changements d'heure. */
function calendarDays(ms: number, now: number): number {
  return Math.round((startOfDay(now) - startOfDay(ms)) / DAY);
}

export function longDate(ms: number): string {
  return dateYearFormat.format(new Date(ms));
}

export function timeOfDay(ms: number): string {
  return timeFormat.format(new Date(ms));
}

export function relativeTime(ms: number, now: number = Date.now()): string {
  const diff = Math.max(0, now - ms);
  if (diff < MINUTE) return "à l'instant";
  if (diff < HOUR) return `il y a ${Math.floor(diff / MINUTE)} min`;
  const days = calendarDays(ms, now);
  if (days <= 0) return `il y a ${Math.floor(diff / HOUR)} h`;
  if (days === 1) return `hier ${timeOfDay(ms)}`;
  if (days < 7) return `il y a ${days} jours`;
  const sameYear = new Date(ms).getFullYear() === new Date(now).getFullYear();
  return `le ${(sameYear ? dateFormat : dateYearFormat).format(new Date(ms))}`;
}

export function dayLabel(ms: number, now: number = Date.now()): string {
  const days = calendarDays(ms, now);
  if (days <= 0) return "Aujourd'hui";
  if (days === 1) return 'Hier';
  const sameYear = new Date(ms).getFullYear() === new Date(now).getFullYear();
  return capitalize((sameYear ? dayFormat : dayYearFormat).format(new Date(ms)));
}

export function dayAndTime(ms: number, now: number = Date.now()): string {
  return `${dayLabel(ms, now)} à ${timeOfDay(ms)}`;
}

export function versionDate(ms: number, now: number = Date.now()): string {
  const days = calendarDays(ms, now);
  if (days <= 0) return `d'aujourd'hui à ${timeOfDay(ms)}`;
  if (days === 1) return `d'hier à ${timeOfDay(ms)}`;
  const sameYear = new Date(ms).getFullYear() === new Date(now).getFullYear();
  return `du ${(sameYear ? dateFormat : dateYearFormat).format(new Date(ms))} à ${timeOfDay(ms)}`;
}

export interface DayGroup<T> {
  label: string;
  items: T[];
}

/** Garde l'ordre reçu : les versions arrivent de la plus récente à la plus ancienne. */
export function groupByDay<T>(items: T[], at: (item: T) => number, now: number = Date.now()): DayGroup<T>[] {
  const groups: DayGroup<T>[] = [];
  for (const item of items) {
    const label = dayLabel(at(item), now);
    const last = groups[groups.length - 1];
    if (last && last.label === label) last.items.push(item);
    else groups.push({ label, items: [item] });
  }
  return groups;
}

const UNITS = ['o', 'Ko', 'Mo', 'Go', 'To'];

export function size(bytes: number): string {
  let value = Math.max(0, bytes);
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  if (unit === 0) return `${value} o`;
  const digits = value < 10 ? 1 : 0;
  const text = value.toFixed(digits).replace('.', ',').replace(/,0$/, '');
  return `${text} ${UNITS[unit]}`;
}

export function fileCounts(added: number, replaced: number): string {
  const parts: string[] = [];
  if (replaced > 0) parts.push(`${plural(replaced, 'fichier remplacé', 'fichiers remplacés')}`);
  if (added > 0) {
    const word = added > 1 ? 'ajoutés' : 'ajouté';
    parts.push(parts.length ? `${added} ${word}` : `${plural(added, 'fichier', 'fichiers')} ${word}`);
  }
  return parts.length ? parts.join(', ') : 'aucun fichier';
}

export function initial(name: string): string {
  const match = name.match(/[\p{L}\p{N}]/u);
  return match ? match[0].toLocaleUpperCase('fr-FR') : '?';
}

const HUES = [214, 262, 330, 8, 28, 152, 188, 290, 345, 120, 45, 240];

/** Teinte stable par jeu, en attendant les jaquettes ; une palette espacée évite deux vignettes presque pareilles. */
export function hue(name: string): number {
  let hash = 0;
  for (const char of name) hash = (hash * 31 + (char.codePointAt(0) ?? 0)) >>> 0;
  return HUES[hash % HUES.length];
}

const GENERIC_FOLDERS = new Set([
  'save',
  'saves',
  'saved',
  'savegame',
  'savegames',
  'savedgames',
  'save games',
  'saved games',
  'savedata',
  'save data',
  'sauvegarde',
  'sauvegardes',
  'profiles',
  'profile',
  'profils',
  'profil',
  'data',
  'userdata',
  'user',
]);

/** Nom proposé pour un dossier de sauvegardes : « Saves » cède la place au dossier du jeu qui le contient. */
export function suggestedName(folder: string): string {
  const parts = folder.split(/[\\/]+/).filter((part) => part.length > 0 && !/^[A-Za-z]:$/.test(part));
  let index = parts.length - 1;
  while (index > 0 && GENERIC_FOLDERS.has(parts[index].toLowerCase())) index -= 1;
  return parts[index] ?? '';
}
