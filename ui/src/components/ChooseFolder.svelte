<script lang="ts">
  import { onMount, tick } from 'svelte';

  import { api, errorText, on, type ActionDone, type FolderPreview, type PlaceToConfirm, type Suggestions } from '../lib/api';
  import {
    cancelUnless,
    folderHelp,
    noFolderHint,
    previewNotes,
    previewText,
    suggestedLine,
  } from '../lib/folder';
  import { t } from '../lib/strings';
  import Icon from './Icon.svelte';

  let {
    gameKey,
    name,
    adding = false,
    replaced = null,
    onClose,
  }: {
    gameKey: string;
    name: string;
    adding?: boolean;
    replaced?: PlaceToConfirm | null;
    onClose: (done: ActionDone | null) => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let preview = $state<FolderPreview | null>(null);
  let suggestions = $state<Suggestions | null>(null);
  let looking = $state('');
  let last = $state('');
  let picking = $state(false);
  let saving = $state(false);
  let error = $state('');

  const sure = $derived(preview !== null && (preview.files > 0 || preview.onServer));
  const folders = $derived(suggestions?.folders ?? []);
  const first = $derived(folders.some((f) => f.folder === last) ? last : folders[0]?.folder);
  const hint = $derived(noFolderHint(suggestions));
  const busy = $derived(picking || looking !== '');

  $effect(() => {
    dialog.showModal();
  });

  onMount(() => {
    suggest().then(() => {
      if (!preview && !busy) focusNext();
    });
    // « Revenez ici » : la fenêtre a pu rester ouverte pendant la partie.
    const again = () => {
      if (folders.length === 0) suggest();
    };
    const unlisten = on('games-changed', again);
    window.addEventListener('focus', again);
    return () => {
      window.removeEventListener('focus', again);
      unlisten.then((stop) => stop());
    };
  });

  async function suggest() {
    suggestions = await api.suggestedFolders(gameKey).catch(() => null);
  }

  // Le bouton qui avait le focus vient de disparaître ou d'être désactivé : à la manette, on repartirait de nulle part.
  async function focusNext() {
    await tick();
    dialog?.querySelector<HTMLElement>('[data-autofocus]')?.focus();
  }

  async function show(folder: string) {
    preview = null;
    preview = await api.checkFolder(gameKey, folder);
  }

  async function pick() {
    picking = true;
    error = '';
    try {
      const chosen = await api.pickFolder(gameKey);
      if (chosen) await show(chosen);
    } catch (e) {
      error = errorText(e);
    } finally {
      picking = false;
      await focusNext();
    }
  }

  async function look(folder: string) {
    if (busy) return;
    last = looking = folder;
    error = '';
    try {
      await show(folder);
    } catch (e) {
      error = errorText(e);
      await suggest();
    } finally {
      looking = '';
      await focusNext();
    }
  }

  async function change() {
    if (folders.length === 0) return pick();
    preview = null;
    error = '';
    await focusNext();
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!preview || saving) return;
    saving = true;
    error = '';
    try {
      onClose(await api.chooseFolder(gameKey, preview.folder, replaced?.pattern ?? null));
    } catch (e) {
      error = errorText(e);
      saving = false;
      await focusNext();
    }
  }
</script>

<dialog bind:this={dialog} oncancel={(event) => cancelUnless(saving, event, () => onClose(null))} aria-labelledby="folder-title">
  <form class="stack" onsubmit={submit}>
    <div class="stack tight">
      <h1 id="folder-title">{t.folderTitle(name)}</h1>
      <p class="muted small">{folderHelp(adding, replaced?.path ?? null, preview ? 0 : folders.length)}</p>
    </div>
    {#if preview}
      <div class="folder">
        <span class="icon"><Icon name="folder" /></span>
        <span class="path mono">{preview.folder}</span>
        <button
          type="button"
          class="ghost change"
          onclick={change}
          disabled={picking || saving}
          data-autofocus={sure ? undefined : ''}
        >
          {#if picking}<span class="spinner"></span>{/if}
          {t.changeFolder}
        </button>
      </div>
      <div id="folder-preview" class="stack tight" aria-live="polite">
        <p>{previewText(preview, adding)}</p>
        {#if preview.names.length > 0}
          <ul class="names">
            {#each preview.names as file (file)}
              <li class="mono small">{file}</li>
            {/each}
            {#if preview.files > preview.names.length}
              <li class="muted small">{t.folderMore(preview.files - preview.names.length)}</li>
            {/if}
          </ul>
        {/if}
        {#each previewNotes(preview, adding) as note (note)}
          <p class="muted small">{note}</p>
        {/each}
      </div>
    {:else}
      {#if folders.length > 0}
        <ul class="found">
          {#each folders as found (found.folder)}
            <li>
              <button
                type="button"
                onclick={() => look(found.folder)}
                disabled={busy}
                data-autofocus={found.folder === first ? '' : undefined}
              >
                <span class="icon">
                  {#if looking === found.folder}<span class="spinner"></span>{:else}<Icon name="folder" />{/if}
                </span>
                <span class="place">
                  <span class="mono">{found.short}</span>
                  <span class="muted small">{suggestedLine(found)}</span>
                </span>
                <span class="icon"><Icon name="chevron" size={18} /></span>
              </button>
            </li>
          {/each}
        </ul>
      {/if}
      <button
        type="button"
        class={folders.length > 0 ? 'ghost other' : 'primary wide'}
        onclick={pick}
        disabled={busy}
        data-autofocus={folders.length > 0 ? undefined : ''}
      >
        {#if picking}<span class="spinner"></span>{:else}<Icon name="folder" />{/if}
        {folders.length > 0 ? t.chooseOtherFolder : t.chooseFolder}
      </button>
      {#if hint}<p class="muted small">{hint}</p>{/if}
    {/if}
    {#if error}<p class="error small" role="alert">{error}</p>{/if}
    <div class="actions end">
      <button type="button" onclick={() => onClose(null)} disabled={saving}>{t.cancel}</button>
      <button
        type="submit"
        class:primary={preview !== null}
        disabled={!preview || busy || saving}
        data-autofocus={sure ? '' : undefined}
        aria-describedby="folder-preview"
      >
        {#if saving}<span class="spinner"></span>{/if}
        {t.associate}
      </button>
    </div>
  </form>
</dialog>

<style>
  dialog {
    width: min(520px, calc(100vw - 32px));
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
    overflow-wrap: anywhere;
  }

  .tight {
    gap: 6px;
  }

  .folder {
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 52px;
    padding: 6px 6px 6px 12px;
    border: 1px solid var(--line);
    border-radius: 10px;
  }

  .icon {
    flex: none;
    display: inline-flex;
    color: var(--muted);
  }

  .path {
    flex: 1;
    min-width: 0;
  }

  .change {
    flex: none;
    padding: 0 12px;
  }

  .found {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .found button {
    width: 100%;
    min-height: 60px;
    padding: 8px 12px;
    justify-content: flex-start;
    gap: 12px;
    text-align: left;
    font-weight: 400;
  }

  .place {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    overflow-wrap: anywhere;
  }

  .other {
    align-self: flex-start;
    gap: 8px;
    padding: 0 12px;
  }

  .names {
    list-style: none;
    margin: 0;
    padding: 0;
    overflow-wrap: anywhere;
  }

  .end {
    justify-content: flex-end;
  }
</style>
