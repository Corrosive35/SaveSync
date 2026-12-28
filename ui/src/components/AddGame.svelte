<script lang="ts">
  import { untrack } from 'svelte';

  import { api, errorText, type ActionDone, type AddMode } from '../lib/api';
  import { cancelUnless } from '../lib/folder';
  import { suggestedName } from '../lib/format';
  import { t } from '../lib/strings';
  import Icon from './Icon.svelte';

  let { mode, onClose }: { mode: AddMode; onClose: (done: ActionDone | null) => void } = $props();

  const associating = untrack(() => mode.kind === 'associate');
  let dialog: HTMLDialogElement;
  let folder = $state<string | null>(null);
  let name = $state('');
  let nameTouched = $state(false);
  let picking = $state(false);
  let saving = $state(false);
  let error = $state('');

  const ready = $derived(folder !== null && (associating || name.trim().length > 0) && !saving);

  $effect(() => {
    dialog.showModal();
  });

  async function pick() {
    picking = true;
    error = '';
    try {
      const chosen = await api.pickFolder();
      if (chosen) {
        folder = chosen;
        if (!nameTouched) name = suggestedName(chosen);
      }
    } catch (e) {
      error = errorText(e);
    } finally {
      picking = false;
    }
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!ready || folder === null) return;
    saving = true;
    error = '';
    try {
      const done =
        mode.kind === 'associate' ? await api.associateGame(mode.key, folder) : await api.addGame(name.trim(), folder);
      onClose(done);
    } catch (e) {
      error = errorText(e);
      saving = false;
    }
  }
</script>

<dialog bind:this={dialog} oncancel={(event) => cancelUnless(saving, event, () => onClose(null))} aria-labelledby="add-title">
  <form class="stack" onsubmit={submit}>
    <div class="stack tight">
      <h1 id="add-title">{mode.kind === 'associate' ? mode.name : t.addGameTitle}</h1>
      <p class="muted small">{mode.kind === 'associate' ? t.associateHelp(mode.deviceName) : t.addGameHelp}</p>
    </div>
    <div class="stack tight">
      <span class="field">{t.saveFolder}</span>
      {#if folder === null}
        <button type="button" class="primary wide" onclick={pick} disabled={picking || saving} data-autofocus>
          {#if picking}<span class="spinner"></span>{:else}<Icon name="folder" />{/if}
          {associating ? t.associateLong : t.chooseFolder}
        </button>
      {:else}
        <div class="folder">
          <span class="icon"><Icon name="folder" /></span>
          <span class="path mono">{folder}</span>
          <button type="button" class="ghost change" onclick={pick} disabled={picking || saving}>
            {#if picking}<span class="spinner"></span>{/if}
            {t.changeFolder}
          </button>
        </div>
      {/if}
    </div>
    {#if !associating}
      <div class="stack tight">
        <label for="game-name">{t.gameNameField}</label>
        <input
          id="game-name"
          type="text"
          maxlength="120"
          autocomplete="off"
          bind:value={name}
          oninput={() => (nameTouched = true)}
        />
        <p class="muted small">{t.gameNameHelp}</p>
      </div>
    {/if}
    {#if error}<p class="error small" role="alert">{error}</p>{/if}
    <div class="actions end">
      <button type="button" onclick={() => onClose(null)} disabled={saving}>{t.cancel}</button>
      <button type="submit" class:primary={folder !== null} disabled={!ready}>
        {#if saving}<span class="spinner"></span>{/if}
        {associating ? t.associate : t.add}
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

  .field {
    font-weight: 550;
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

  .end {
    justify-content: flex-end;
  }
</style>
