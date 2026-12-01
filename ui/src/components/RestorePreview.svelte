<script lang="ts">
  import { onMount, tick } from 'svelte';

  import { api, errorText, type PreviewView, type VersionView } from '../lib/api';
  import { fileCounts, versionDate } from '../lib/format';
  import { pushBack } from '../lib/keys';
  import { t } from '../lib/strings';
  import Header from './Header.svelte';
  import Icon from './Icon.svelte';

  let {
    gameKey,
    version,
    onClose,
  }: { gameKey: string; version: VersionView; onClose: (restored: boolean) => void } = $props();

  let preview = $state<PreviewView | null>(null);
  let error = $state('');
  let working = $state(false);

  const title = $derived(t.previewTitle(versionDate(version.createdAtMs)));

  async function focusMain() {
    await tick();
    document.querySelector<HTMLElement>('main [data-autofocus]')?.focus();
  }

  async function plan(steamCloud = false) {
    preview = null;
    error = '';
    try {
      preview = await api.planRestore(gameKey, version.id, steamCloud);
    } catch (e) {
      error = errorText(e);
    }
    focusMain();
  }

  async function apply() {
    if (!preview) return;
    working = true;
    error = '';
    try {
      await api.applyRestore(preview.planId);
      onClose(true);
    } catch (e) {
      error = errorText(e);
      working = false;
      preview = null;
      focusMain();
    }
  }

  onMount(() => {
    plan();
    return pushBack(() => {
      if (!working) onClose(false);
    });
  });
</script>

<Header title={t.restore} onBack={() => onClose(false)} />

<main class="page">
  <h1>{title}</h1>
  {#if version.deviceName}
    <p class="muted">Sauvegardée sur {version.deviceName}{version.current ? ' · version actuelle' : ''}</p>
  {/if}

  {#if working}
    <div class="card row center-row"><span class="spinner"></span>{t.restoringOne}</div>
  {:else if error}
    <div class="notice danger">{error}</div>
    <div class="actions">
      <button class="primary" data-autofocus onclick={() => plan()}>{t.retry}</button>
      <button onclick={() => onClose(false)}>{t.cancel}</button>
    </div>
  {:else if !preview}
    <div class="card row center-row muted"><span class="spinner"></span>{t.preparing}</div>
  {:else if !preview.ready}
    <section class="card stack">
      <p class="row blocked"><Icon name="alert" /> <strong>{t.blockedTitle}</strong></p>
      <ul class="reasons">
        {#each preview.blockers as blocker (blocker)}
          <li>{blocker}</li>
        {/each}
      </ul>
      {#if preview.steamCloudOnly}
        <p class="muted small">{t.steamCloudExplain}</p>
      {/if}
    </section>
    <div class="actions">
      <button class="primary" data-autofocus onclick={() => plan()}>{t.retry}</button>
      {#if preview.steamCloudOnly}
        <button onclick={() => plan(true)}>{t.restoreAnyway}</button>
      {/if}
      <button onclick={() => onClose(false)}>{t.cancel}</button>
    </div>
  {:else if !preview.hasChanges}
    <p class="notice">{t.alreadyThere}</p>
    <div class="actions">
      <button class="primary" data-autofocus onclick={() => onClose(false)}>{t.back}</button>
    </div>
  {:else}
    {#if preview.unusual.length > 0}
      <section class="notice warn stack unusual" role="alert">
        <p class="row"><Icon name="alert" /> <strong>{t.unusualTitle}</strong></p>
        <p>{t.unusualHelp}</p>
        <ul>
          {#each preview.unusual as file (file.path)}
            <li>
              <span class="mono">{file.path}</span>
              <span class="muted small">{file.reason === 'program' ? t.unusualProgram : t.unusualOutside}</span>
            </li>
          {/each}
        </ul>
      </section>
    {/if}
    {#if preview.ignored.length > 0}
      <section class="notice stack ignored">
        <p><strong>{t.ignoredTitle}</strong></p>
        <p class="small">{t.ignoredHelp}</p>
        <ul>
          {#each preview.ignored as item (item)}
            <li class="mono">{item}</li>
          {/each}
        </ul>
      </section>
    {/if}
    <section class="card stack">
      <p class="counts">{fileCounts(preview.added, preview.replaced)}</p>
      {#if preview.registry.length > 0}
        <div class="stack registry">
          <p>{t.registryRestored}</p>
          <ul>
            {#each preview.registry as key (key)}
              <li class="mono">{key}</li>
            {/each}
          </ul>
        </div>
      {/if}
      <ul class="promises">
        {#if preview.currentKept}
          <li><Icon name="check" size={18} />{t.currentKept}</li>
        {/if}
        {#if preview.savesLocalFirst}
          <li><Icon name="check" size={18} />{t.savesFirst}</li>
        {/if}
        {#if preview.replaced > 0}
          <li><Icon name="check" size={18} />{t.undoable}</li>
        {/if}
        {#if preview.kept > 0}
          <li><Icon name="check" size={18} />{t.kept(preview.kept)}</li>
        {/if}
      </ul>
      <details>
        <summary>{t.showFiles}</summary>
        <ul class="files">
          {#each preview.files as file (file.path)}
            <li>
              <span class="kind" class:added={file.added}>{file.added ? t.added : t.replaced}</span>
              <span class="mono">{file.path}</span>
            </li>
          {/each}
        </ul>
        {#if preview.moreFiles > 0}
          <p class="muted small">{t.moreFiles(preview.moreFiles)}</p>
        {/if}
      </details>
    </section>
    <div class="actions">
      {#if preview.unusual.length > 0}
        <button class="primary" data-autofocus onclick={() => onClose(false)}>{t.cancel}</button>
        <button onclick={apply}>{t.restoreAnyway}</button>
      {:else}
        <button class="primary" data-autofocus onclick={apply}>{t.restore}</button>
        <button onclick={() => onClose(false)}>{t.cancel}</button>
      {/if}
    </div>
  {/if}
</main>

<style>
  .center-row {
    justify-content: center;
    padding: 24px;
  }

  .counts {
    font-size: 18px;
    font-weight: 650;
  }

  .unusual ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .unusual li {
    display: flex;
    flex-direction: column;
  }

  .ignored ul,
  .registry ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
    overflow-wrap: anywhere;
  }

  .promises,
  .reasons {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .promises li {
    display: flex;
    gap: 10px;
    align-items: flex-start;
  }

  .promises :global(svg) {
    color: var(--ok);
    flex: none;
    margin-top: 3px;
  }

  .reasons li {
    padding-left: 32px;
  }

  .blocked {
    color: var(--warn);
  }

  .blocked strong {
    color: var(--text);
  }

  .files {
    list-style: none;
    margin: 0;
    padding: 0 0 0 8px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .files li {
    display: flex;
    gap: 10px;
    align-items: baseline;
  }

  .kind {
    flex: none;
    font-size: 12px;
    font-weight: 600;
    padding: 1px 8px;
    border-radius: 999px;
    background: var(--warn-soft);
    color: var(--warn);
  }

  .kind.added {
    background: var(--ok-soft);
    color: var(--ok);
  }
</style>
