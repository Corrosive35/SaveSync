import type { AsideView } from './api';
import { longDate, size } from './format';
import { t } from './strings';

/** Le texte de la carte : la date des fichiers et l'échéance viennent de cet appareil, jamais de l'étiquette. */
export function asideParagraph(aside: AsideView): string {
  const modified =
    aside.kind === 'leftovers' && aside.filesModifiedMs !== null ? longDate(aside.filesModifiedMs) : null;
  const found = t.asideFound(aside.kind, modified);
  return aside.copyPresent ? `${found} ${t.asideUntil(longDate(aside.untilMs))}` : `${found} ${t.asideInVersions}`;
}

export function forgetBody(aside: AsideView): string {
  const server =
    aside.versionPresent === null
      ? t.forgetUnreachable
      : aside.versionPresent
        ? t.forgetStillThere
        : t.forgetGone;
  return `${t.forgetCopy(aside.copySize === null ? null : size(aside.copySize))} ${server}`;
}
