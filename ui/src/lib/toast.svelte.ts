export interface ToastAction {
  label: string;
  run: () => void;
}

export interface Toast {
  message: string;
  error?: boolean;
  action?: ToastAction;
}

export const toasts = $state<{ current: Toast | null }>({ current: null });

let timer: ReturnType<typeof setTimeout> | undefined;

export function showToast(toast: Toast, seconds = toast.action ? 20 : 6): void {
  toasts.current = toast;
  clearTimeout(timer);
  timer = setTimeout(() => (toasts.current = null), seconds * 1000);
}

export function hideToast(): void {
  clearTimeout(timer);
  toasts.current = null;
}
