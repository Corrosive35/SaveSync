<script lang="ts">
  import { untrack } from 'svelte';

  import { api, errorText, type VersionView } from '../lib/api';
  import { plural, size, versionDate } from '../lib/format';
  import { t } from '../lib/strings';

  let {
    gameKey,
    version,
    onClose,
  }: { gameKey: string; version: VersionView; onClose: (updated: VersionView | null) => void } = $props();

  const initialLabel = untrack(() => version.label ?? '');
  const initialPinned = untrack(() => version.pinned);
  let dialog: HTMLDialogElement;
  let label = $state(initialLabel);
  let pinned = $state(initialPinned);
  let saving = $state(false);
  let error = $state('');

  const changed = $derived(label.trim() !== initialLabel || pinned !== initialPinned);

  $effect(() => {
    dialog.showModal();
  });

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!changed) {
      onClose(null);
      return;
    }
    saving = true;
    error = '';
    try {
      const updated = await api.updateVersion(
        gameKey,
        version.id,
        pinned !== initialPinned ? pinned : null,
        label.trim() !== initialLabel ? label.trim() : null,
      );
      onClose(updated);
    } catch (e) {
      error = errorText(e);
      saving = false;
    }
  }
</script>

<dialog bind:this={dialog} oncancel={() => onClose(null)} aria-labelledby="version-title">
  <form class="stack" onsubmit={save}>
    <div class="stack tight">
      <h1 id="version-title">{t.versionTitle(versionDate(version.createdAtMs))}</h1>
      <p class="muted small">
        {version.deviceName ?? t.removedDevice} · {plural(version.fileCount, 'fichier', 'fichiers')} · {size(version.totalSize)}
      </p>
    </div>
    {#if version.archive}
      <p class="muted small">{t.archiveLabelFixed}</p>
    {:else}
      <div class="stack tight">
        <label for="version-label">{t.labelField}</label>
        <input
          id="version-label"
          type="text"
          maxlength="80"
          placeholder={t.labelPlaceholder}
          bind:value={label}
          autocomplete="off"
        />
      </div>
    {/if}
    <label class="pin">
      <input type="checkbox" bind:checked={pinned} />
      <span class="stack tight">
        <span>{t.pinField}</span>
        <span class="muted small">{t.pinHelp}</span>
      </span>
    </label>
    {#if error}<p class="error small" role="alert">{error}</p>{/if}
    <div class="actions end">
      <button type="button" onclick={() => onClose(null)} disabled={saving}>{t.cancel}</button>
      <button type="submit" class="primary" disabled={saving}>
        {#if saving}<span class="spinner"></span>{/if}
        {t.save}
      </button>
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: min(480px, calc(100vw - 32px));
    border: 1px solid var(--line);
    border-radius: 14px;
    padding: 20px;
    background: var(--card);
    color: var(--text);
  }

  dialog::backdrop {
    background: rgb(0 0 0 / 45%);
  }

  h1 {
    font-size: 20px;
  }

  .tight {
    gap: 6px;
  }

  .pin {
    display: flex;
    align-items: flex-start;
    gap: 12px;
    min-height: 48px;
    padding: 10px 12px;
    border: 1px solid var(--line);
    border-radius: 10px;
    cursor: pointer;
  }

  .pin .muted {
    font-weight: 400;
  }

  .pin input {
    flex: none;
    width: 22px;
    height: 22px;
    margin: 1px 0 0;
    accent-color: var(--accent);
  }

  .pin:has(input:focus-visible) {
    outline: 3px solid var(--focus);
    outline-offset: 2px;
  }

  .end {
    justify-content: flex-end;
  }
</style>
