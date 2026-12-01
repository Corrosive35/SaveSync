const FOCUSABLE =
  'button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

function visible(element: HTMLElement): boolean {
  return element.getClientRects().length > 0 && getComputedStyle(element).visibility !== 'hidden';
}

function focusables(): HTMLElement[] {
  const root = document.querySelector<HTMLElement>('dialog[open]') ?? document.body;
  return [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(visible);
}

/** Une case cachée sous son libellé (réglages) : c'est le libellé qui doit venir à l'écran. */
function focus(element: HTMLElement): void {
  element.focus();
  (element.closest('label') ?? element).scrollIntoView({ block: 'nearest' });
}

/** Haut et bas parcourent l'écran comme Tab : la croix directionnelle suffit sur le Steam Deck. */
export function moveFocus(step: 1 | -1): void {
  const items = focusables();
  if (items.length === 0) return;
  const current = items.indexOf(document.activeElement as HTMLElement);
  const next =
    current < 0 ? (step > 0 ? 0 : items.length - 1) : Math.min(items.length - 1, Math.max(0, current + step));
  focus(items[next]);
}

export interface Box {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/** Le voisin le plus proche sur la même ligne, ou -1 : gauche et droite ne sautent jamais de ligne. */
export function sideNeighbor(current: Box, others: Box[], step: 1 | -1): number {
  const middle = (current.top + current.bottom) / 2;
  let best = -1;
  let bestDistance = Infinity;
  others.forEach((box, index) => {
    const sameLine = box.top <= middle && middle <= box.bottom;
    const distance = step > 0 ? box.left - current.right : current.left - box.right;
    if (sameLine && distance > -1 && distance < bestDistance) {
      best = index;
      bestDistance = distance;
    }
  });
  return best;
}

export function moveSideways(step: 1 | -1): void {
  const items = focusables();
  const active = document.activeElement as HTMLElement | null;
  if (!active || !items.includes(active)) {
    moveFocus(step);
    return;
  }
  const others = items.filter((item) => item !== active);
  const index = sideNeighbor(
    active.getBoundingClientRect(),
    others.map((item) => item.getBoundingClientRect()),
    step,
  );
  if (index >= 0) focus(others[index]);
}

const backHandlers: (() => void)[] = [];

/** Un sous-écran (aperçu de restauration) reprend la touche Échap tant qu'il est affiché. */
export function pushBack(handler: () => void): () => void {
  backHandlers.push(handler);
  return () => {
    const index = backHandlers.lastIndexOf(handler);
    if (index >= 0) backHandlers.splice(index, 1);
  };
}

function typingIn(target: Element | null): boolean {
  return target?.matches('input[type="text"], textarea') ?? false;
}

export function goBack(onBack: () => void): void {
  const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const dialog = document.querySelector<HTMLDialogElement>('dialog[open]');
  if (dialog) {
    if (dialog.dispatchEvent(new Event('cancel', { cancelable: true }))) dialog.close();
  } else if (typingIn(active)) {
    active?.blur();
  } else {
    (backHandlers[backHandlers.length - 1] ?? onBack)();
  }
}

/** A de la manette : Entrée ne coche pas une case, un clic si. */
export function activate(): void {
  const active = document.activeElement;
  if (!(active instanceof HTMLElement) || active === document.body) moveFocus(1);
  else if (!typingIn(active)) active.click();
}

export function installKeyboard(onBack: () => void): () => void {
  const handler = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey) return;
    const target = event.target instanceof HTMLElement ? event.target : null;
    if (event.key === 'Escape') {
      // Une fenêtre ouverte se ferme d'elle-même sur Échap.
      if (document.querySelector('dialog[open]')) return;
      event.preventDefault();
      goBack(onBack);
      return;
    }
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      if (target?.matches('textarea, select')) return;
      event.preventDefault();
      moveFocus(event.key === 'ArrowDown' ? 1 : -1);
      return;
    }
    if (typingIn(target)) return;
    if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
      if (target?.matches('select, input[type="range"]')) return;
      event.preventDefault();
      moveSideways(event.key === 'ArrowRight' ? 1 : -1);
      return;
    }
    if (event.key === 'Enter' && target?.matches('input[type="checkbox"], input[type="radio"]')) {
      event.preventDefault();
      target.click();
    }
  };
  window.addEventListener('keydown', handler);
  return () => window.removeEventListener('keydown', handler);
}
