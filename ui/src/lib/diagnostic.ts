import { api, errorText } from './api';
import { t } from './strings';
import { showToast } from './toast.svelte';

export async function exportDiagnostic(key: string | null = null): Promise<void> {
  try {
    const saved = await api.exportDiagnostic(key);
    showToast({
      message: t.diagnosticSaved(saved.fileName),
      action: {
        label: t.openTheFolder,
        run: () => api.openDiagnosticFolder().catch((e) => showToast({ message: errorText(e), error: true })),
      },
    });
  } catch (e) {
    showToast({ message: t.diagnosticFailed(errorText(e)), error: true });
  }
}

export async function copyDiagnostic(key: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(await api.gameDiagnostic(key));
    showToast({ message: t.diagnosticCopied });
  } catch (e) {
    showToast({ message: errorText(e), error: true });
  }
}
