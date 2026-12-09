<script lang="ts">
  import { onMount, tick } from 'svelte';

  import { api, errorText, on, type GameDetailView, type VersionView } from '../lib/api';
  import { asideParagraph, forgetBody } from '../lib/aside';
  import { groupByDay, plural, relativeTime, size, timeOfDay, versionDate } from '../lib/format';
  import { t } from '../lib/strings';
  import { showToast } from '../lib/toast.svelte';
  import Confirm from './Confirm.svelte';
  import Header from './Header.svelte';
  import Icon from './Icon.svelte';
  import RestorePreview from './RestorePreview.svelte';
  import Thumb from './Thumb.svelte';
  import VersionOptions from './VersionOptions.svelte';

  let { key, onBack, onReview }: { key: string; onBack: () => void; onReview: () => void } = $props();

  let detail = $state<GameDetailView | null>(null);
  let versions = $state<VersionView[]>([]);
  let more = $state(false);
  let loadError = $state('');
  let saving = $state(false);
  let loadingMore = $state(false);
  let previewing = $state<VersionView | null>(null);
  let editing = $state<VersionView | null>(null);
  let removing = $state(false);
  let asking = $state<'take' | 'forget' | null>(null);
  let taking = $state(false);
  let now = $state(Date.now());

  const groups = $derived(groupByDay(versions, (v) => v.createdAtMs, now));

  const summary = $derived.by(() => {
    if (!detail) return '';
    const parts: string[] = [];
    if (detail.lastBackupMs) parts.push(t.saved(relativeTime(detail.lastBackupMs, now)));
    if (detail.versionCount !== null) parts.push(t.versionCount(detail.versionCount));
    if (detail.size > 0) parts.push(size(detail.size));
    return parts.join(' · ');
  });

  async function load() {
    try {
      const fresh = await api.gameDetail(key);
      detail = fresh;
      if (!more || versions.length <= fresh.versions.length) {
        versions = fresh.versions;
        more = fresh.moreVersions;
      }
      loadError = '';
    } catch (error) {
      loadError = errorText(error);
    }
  }

  async function loadMore() {
    const last = versions[versions.length - 1];
    if (!last) return;
    loadingMore = true;
    try {
      const page = await api.gameVersions(key, last.seq);
      versions = [...versions, ...page];
      more = page.length >= 30;
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    } finally {
      loadingMore = false;
    }
  }

  async function backupNow() {
    saving = true;
    try {
      const done = await api.backupGame(key);
      showToast({ message: done.message });
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    } finally {
      saving = false;
      load();
    }
  }

  async function undo() {
    try {
      const done = await api.undoRestore(key);
      showToast({ message: done.message });
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    }
    load();
  }

  async function takeAside() {
    asking = null;
    taking = true;
    try {
      const done = await api.takeAside(key);
      showToast({ message: done.message, action: done.undoKey ? { label: t.undo, run: undo } : undefined });
      await load();
      await tick();
      document.querySelector<HTMLElement>('.toast .action')?.focus();
    } catch (error) {
      showToast({ message: errorText(error), error: true });
      load();
    } finally {
      taking = false;
    }
  }

  async function forgetAside() {
    asking = null;
    try {
      const done = await api.forgetAside(key);
      showToast({ message: done.message });
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    }
    await load();
    await tick();
    document.querySelector<HTMLElement>('[data-backup]')?.focus();
  }

  async function closePreview(restored: boolean) {
    const version = previewing;
    previewing = null;
    if (restored) {
      showToast({ message: t.restored, action: { label: t.undo, run: undo } });
      load();
    }
    await tick();
    const button = version && document.querySelector<HTMLElement>(`[data-version="${version.seq}"]`);
    (button ?? document.querySelector<HTMLElement>('main button'))?.focus();
  }

  async function closeOptions(updated: VersionView | null) {
    const version = editing;
    editing = null;
    if (updated) {
      versions = versions.map((v) => (v.id === updated.id ? updated : v));
      showToast({ message: t.versionSaved });
    }
    await tick();
    if (version) document.querySelector<HTMLElement>(`[data-options="${version.seq}"]`)?.focus();
  }

  async function remove() {
    removing = false;
    try {
      const done = await api.removeGame(key);
      showToast({ message: done.message });
      onBack();
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    }
  }

  /** Une version « conflit » est la partie qui a pris la place de l'actuelle : c'est la précédente qui a été gardée. */
  function tags(version: VersionView): string[] {
    const list: string[] = [];
    const index = versions.indexOf(version);
    if (version.current) list.push(t.current);
    if (version.pinned) list.push(t.pinned);
    if (index > 0 && versions[index - 1].reason === 'conflict') list.push(t.conflict);
    if (version.reason === 'pre_restore') list.push(t.preRestore);
    return list;
  }

  onMount(() => {
    load().then(async () => {
      await tick();
      document.querySelector<HTMLElement>('main .primary')?.focus();
    });
    let timer: ReturnType<typeof setTimeout> | undefined;
    const unlisten = on('games-changed', () => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        if (!previewing && !editing && !saving) load();
      }, 800);
    });
    const clock = setInterval(() => (now = Date.now()), 30_000);
    return () => {
      clearTimeout(timer);
      clearInterval(clock);
      unlisten.then((stop) => stop());
    };
  });
</script>

{#if previewing && detail}
  <RestorePreview gameKey={key} version={previewing} onClose={closePreview} />
{:else}
  <Header title={detail?.name ?? ''} {onBack} />

  <main class="page">
    {#if loadError && !detail}
      <p class="notice danger">{loadError}</p>
    {:else if !detail}
      <div class="row muted loading"><span class="spinner"></span>{t.loading}</div>
    {:else}
      <section class="card game-hero">
        <div class="row">
          <Thumb name={detail.name} key={detail.key} size={96} />
          <div class="hero-text">
            <h1>{detail.name}</h1>
            <p class="muted">{summary || t.stateNew}</p>
          </div>
        </div>
        {#if detail.state === 'review'}
          <p class="notice warn"><strong>{t.stateReview}.</strong> {t.reviewHelp}</p>
          <button class="primary wide" onclick={onReview}>
            <Icon name="alert" />
            {t.compare}
          </button>
        {:else if detail.state === 'error' && detail.message}
          <p class="notice warn"><strong>{t.stateReview}.</strong> {detail.message}</p>
        {:else if detail.state === 'queued'}
          <p class="notice">Une sauvegarde de ce jeu attend le retour du serveur.</p>
        {/if}
        {#if detail.untracked}
          <p class="notice">{detail.untracked}.</p>
        {:else}
          <button
            class="wide"
            class:primary={detail.state !== 'review'}
            onclick={backupNow}
            disabled={saving || detail.state === 'busy'}
            data-backup
          >
            {#if saving || detail.state === 'busy'}<span class="spinner"></span>{/if}
            {t.backupNow}
          </button>
        {/if}
      </section>

      {#if detail.aside}
        {@const aside = detail.aside}
        <section class="card aside stack">
          <div class="row aside-text">
            <Icon name="undo" />
            <p id="aside-text">{asideParagraph(aside)}</p>
          </div>
          <div class="actions">
            {#if aside.gameRunning}
              <p class="muted">{t.closeToTake}</p>
            {:else}
              <button aria-describedby="aside-text" onclick={() => (asking = 'take')} disabled={taking}>
                {#if taking}<span class="spinner"></span>{/if}
                {t.takeAside}
              </button>
            {/if}
            {#if aside.copyPresent}
              <button class="ghost" aria-describedby="aside-text" onclick={() => (asking = 'forget')}>
                {t.forgetAside}
              </button>
            {/if}
          </div>
        </section>
      {/if}

      {#if detail.manualWaiting}
        {@const waiting = detail.manualWaiting}
        <div class="notice warn stack">
          <p>{t.manualWaiting(waiting.deviceName, detail.manualUnwatched)}</p>
          <div class="actions">
            <button onclick={() => (previewing = waiting)}>{t.checkVersion}</button>
          </div>
        </div>
      {/if}

      {#if detail.lastRestore && !detail.lastRestore.finished}
        <div class="notice danger row wrap">
          <span class="grow">{t.interrupted}</span>
          <button onclick={undo}>{t.putBack}</button>
        </div>
      {:else if detail.lastRestore?.retrieved}
        <div class="card row wrap last-restore">
          <Icon name="sync" />
          <span class="grow">{t.retrievedFrom(detail.lastRestore.retrievedFrom, relativeTime(detail.lastRestore.createdAtMs, now))}</span>
          {#if !(detail.aside && detail.lastRestore.aside)}
            <button class="ghost" onclick={undo}>{t.undo}</button>
          {/if}
        </div>
      {:else if detail.lastRestore}
        <div class="card row wrap last-restore">
          <Icon name="undo" />
          <span class="grow">{t.lastRestore(relativeTime(detail.lastRestore.createdAtMs, now), detail.lastRestore.versionSeq)}</span>
          <button class="ghost" onclick={undo}>{detail.lastRestore.versionSeq === null ? t.undo : t.undoRestore}</button>
        </div>
      {/if}

      {#if detail.steamCloud}
        <p class="muted small note">{t.steamCloudNote}</p>
      {/if}
      {#if detail.needsConfirmation}
        <p class="muted small note">{t.confirmNote}</p>
      {/if}

      <section class="stack">
        <h2>{t.versions}</h2>
        {#if !detail.reachable && versions.length === 0}
          <p class="notice">{t.serverUnreachable}</p>
        {:else if versions.length === 0}
          <p class="muted">{t.noVersions}</p>
        {:else}
          {#each groups as group (group.label)}
            <div class="day">
              <h3 class="day-label">{group.label}</h3>
              <ul class="card versions">
                {#each group.items as version (version.id)}
                  <li>
                    <div class="version-info">
                      <p>
                        <span class="time">{timeOfDay(version.createdAtMs)}</span>
                        <span class="muted">{version.deviceName ?? 'Appareil retiré'}</span>
                      </p>
                      <p class="tags">
                        {#each tags(version) as tag (tag)}
                          <span class="tag" class:current={tag === t.current}>{tag}</span>
                        {/each}
                        {#if version.label}
                          <span class="tag label">« {version.label} »</span>
                        {/if}
                        <span class="muted small">{plural(version.fileCount, 'fichier', 'fichiers')} · {size(version.totalSize)}</span>
                      </p>
                    </div>
                    <button
                      class="ghost options"
                      data-options={version.seq}
                      onclick={() => (editing = version)}
                      aria-label={t.versionOptionsLabel(versionDate(version.createdAtMs, now))}
                      title={t.versionOptions}
                    >
                      <Icon name={version.pinned ? 'pin' : 'more'} size={22} />
                    </button>
                    <button
                      data-version={version.seq}
                      onclick={() => (previewing = version)}
                      aria-label={t.restoreThisLabel(versionDate(version.createdAtMs, now))}
                    >
                      {t.restoreThis}
                    </button>
                  </li>
                {/each}
              </ul>
            </div>
          {/each}
          {#if more}
            <button onclick={loadMore} disabled={loadingMore}>
              {#if loadingMore}<span class="spinner"></span>{/if}
              {t.moreVersions}
            </button>
          {/if}
        {/if}
      </section>

      <details class="advanced">
        <summary>{t.advanced}</summary>
        <div class="card stack">
          {#if detail.folder}
            <button onclick={() => api.openSaveFolder(key).catch((e) => showToast({ message: errorText(e), error: true }))}>
              <Icon name="folder" />
              {t.openFolder}
            </button>
          {/if}
          <div class="stack tight">
            <h3>{t.locations}</h3>
            {#if detail.locations.length === 0}
              <p class="muted small">Aucun fichier trouvé sur cet appareil.</p>
            {/if}
            <ul class="locations">
              {#each detail.locations as location (location.logical)}
                <li>
                  <span class="mono">{location.path}</span>
                  <span class="mono muted">{location.logical} · {size(location.size)}</span>
                </li>
              {/each}
            </ul>
            {#if detail.moreLocations > 0}
              <p class="muted small">{t.moreLocations(detail.moreLocations)}</p>
            {/if}
          </div>
          {#if detail.steamCloudLocations}
            <p class="muted small">{t.steamCloudLocations}</p>
          {/if}
          <p class="muted small">{t.launcher} : {detail.launcher}</p>
          <p class="muted small">{t.gameId} : <span class="mono">{detail.key}</span></p>
          {#if detail.otherKeys.length > 0}
            <p class="muted small">{t.otherKeys} : <span class="mono">{detail.otherKeys.join(', ')}</span></p>
          {/if}
          {#if detail.addedByHand}
            <button onclick={() => (removing = true)}>{t.removeGame}</button>
          {/if}
        </div>
      </details>
    {/if}
  </main>
{/if}

{#if editing}
  <VersionOptions gameKey={key} version={editing} onClose={closeOptions} />
{/if}

{#if asking === 'take' && detail?.aside}
  <Confirm
    title={t.takeTitle(detail.aside.kind)}
    body={detail.state === 'review' ? `${t.takeBody} ${t.takeEndsReview}` : t.takeBody}
    confirmLabel={t.takeAside}
    onConfirm={takeAside}
    onCancel={() => (asking = null)}
  />
{:else if asking === 'forget' && detail?.aside}
  <Confirm
    title={t.forgetTitle(detail.aside.kind)}
    body={forgetBody(detail.aside)}
    confirmLabel={t.forgetAside}
    danger={detail.aside.versionPresent !== true}
    onConfirm={forgetAside}
    onCancel={() => (asking = null)}
  />
{/if}

{#if removing && detail}
  <Confirm
    title={t.removeTitle(detail.name)}
    body={t.removeBody}
    confirmLabel={t.remove}
    onConfirm={remove}
    onCancel={() => (removing = false)}
  />
{/if}

<style>
  .loading {
    justify-content: center;
    padding: 24px;
  }

  .game-hero {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }

  .hero-text {
    min-width: 0;
  }

  .hero-text h1 {
    overflow-wrap: anywhere;
  }

  .wrap {
    flex-wrap: wrap;
  }

  .grow {
    flex: 1 1 200px;
  }

  .last-restore {
    padding: 8px 8px 8px 16px;
    color: var(--muted);
  }

  .aside-text {
    align-items: flex-start;
  }

  .aside-text p {
    flex: 1;
    min-width: 0;
  }

  .note {
    padding: 0 4px;
  }

  h2 {
    padding: 0 4px;
  }

  .day {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }

  .day-label {
    font-size: 14px;
    font-weight: 600;
    color: var(--muted);
    padding: 0 4px;
  }

  .versions {
    list-style: none;
    margin: 0;
    padding: 4px 8px 4px 16px;
  }

  .versions li {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 64px;
    padding: 8px 0;
  }

  .versions li + li {
    border-top: 1px solid var(--line);
  }

  .version-info {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .options {
    width: 48px;
    padding: 0;
    flex: none;
    color: var(--muted);
  }

  .time {
    font-weight: 650;
    font-variant-numeric: tabular-nums;
    margin-right: 8px;
  }

  .tags {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }

  .tag {
    font-size: 13px;
    font-weight: 550;
    padding: 1px 8px;
    border-radius: 999px;
    background: var(--offline-soft);
    color: var(--muted);
  }

  .tag.current {
    background: var(--ok-soft);
    color: var(--ok);
  }

  .tag.label {
    background: var(--accent-soft);
    color: var(--accent);
    overflow-wrap: anywhere;
  }

  .advanced summary {
    padding: 0 8px;
  }

  .advanced .card {
    margin-top: 4px;
  }

  .advanced h3 {
    font-size: 15px;
  }

  .tight {
    gap: 6px;
  }

  .locations {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .locations li {
    display: flex;
    flex-direction: column;
  }
</style>
