const FOCUSABLE =
  'button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

function visible(element: HTMLElement): boolean {
  return element.getClientRects().length > 0 && getComputedStyle(element).visibility !== 'hidden';
}

/** Haut et bas parcourent l'écran comme Tab : la croix directionnelle suffit sur le Steam Deck. */
export function moveFocus(step: 1 | -1): void {
  const root = document.querySelector<HTMLElement>('dialog[open]') ?? document.body;
  const items = [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(visible);
  if (items.length === 0) return;
  const current = items.indexOf(document.activeElement as HTMLElement);
  const next =
    current < 0 ? (step > 0 ? 0 : items.length - 1) : Math.min(items.length - 1, Math.max(0, current + step));
  items[next].focus();
  items[next].scrollIntoView({ block: 'nearest' });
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

export function installKeyboard(onBack: () => void): () => void {
  const handler = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.altKey || event.ctrlKey || event.metaKey) return;
    const target = event.target instanceof HTMLElement ? event.target : null;
    const typing = target?.matches('input[type="text"], textarea') ?? false;
    if (event.key === 'Escape') {
      if (document.querySelector('dialog[open]')) return;
      event.preventDefault();
      if (typing) target?.blur();
      else (backHandlers[backHandlers.length - 1] ?? onBack)();
      return;
    }
    if (typing) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      moveFocus(event.key === 'ArrowDown' ? 1 : -1);
    }
  };
  window.addEventListener('keydown', handler);
  return () => window.removeEventListener('keydown', handler);
}
