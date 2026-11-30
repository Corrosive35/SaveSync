<script lang="ts">
  import { onMount, tick } from 'svelte';

  import { api, errorText, on, type GameDetailView, type VersionView } from '../lib/api';
  import { groupByDay, plural, relativeTime, size, timeOfDay, versionDate } from '../lib/format';
  import { t } from '../lib/strings';
  import { showToast } from '../lib/toast.svelte';
  import Header from './Header.svelte';
  import Icon from './Icon.svelte';
  import RestorePreview from './RestorePreview.svelte';
  import Thumb from './Thumb.svelte';

  let { key, onBack }: { key: string; onBack: () => void } = $props();

  let detail = $state<GameDetailView | null>(null);
  let versions = $state<VersionView[]>([]);
  let more = $state(false);
  let loadError = $state('');
  let saving = $state(false);
  let loadingMore = $state(false);
  let previewing = $state<VersionView | null>(null);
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

  /** Une version « conflit » est la partie qui a pris la place de l'actuelle : c'est la précédente qui a été gardée. */
  function tags(version: VersionView): string[] {
    const list: string[] = [];
    const index = versions.indexOf(version);
    if (version.current) list.push(t.current);
    if (version.pinned) list.push(t.pinned);
    if (index > 0 && versions[index - 1].reason === 'conflict') list.push(t.conflict);
    if (version.reason === 'pre_restore') list.push(t.preRestore);
    if (version.label) list.push(`« ${version.label} »`);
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
        if (!previewing && !saving) load();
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
          <Thumb name={detail.name} size={64} />
          <div class="hero-text">
            <h1>{detail.name}</h1>
            <p class="muted">{summary || t.stateNew}</p>
          </div>
        </div>
        {#if detail.state === 'review'}
          <p class="notice warn"><strong>{t.stateReview}.</strong> {t.reviewHelp}</p>
        {:else if detail.state === 'error' && detail.message}
          <p class="notice warn"><strong>{t.stateReview}.</strong> {detail.message}</p>
        {:else if detail.state === 'queued'}
          <p class="notice">Une sauvegarde de ce jeu attend le retour du serveur.</p>
        {/if}
        {#if detail.untracked}
          <p class="notice">{detail.untracked}.</p>
        {:else}
          <button class="primary wide" onclick={backupNow} disabled={saving || detail.state === 'busy'}>
            {#if saving || detail.state === 'busy'}<span class="spinner"></span>{/if}
            {t.backupNow}
          </button>
        {/if}
      </section>

      {#if detail.lastRestore && !detail.lastRestore.finished}
        <div class="notice danger row wrap">
          <span class="grow">{t.interrupted}</span>
          <button onclick={undo}>{t.putBack}</button>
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
                        <span class="muted small">{plural(version.fileCount, 'fichier', 'fichiers')} · {size(version.totalSize)}</span>
                      </p>
                    </div>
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
          <p class="muted small">{t.gameId} : <span class="mono">{detail.key}</span></p>
        </div>
      </details>
    {/if}
  </main>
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
    gap: 12px;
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
