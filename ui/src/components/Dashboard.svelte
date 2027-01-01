<script lang="ts">
  import { onMount } from 'svelte';

  import {
    api,
    errorText,
    on,
    type ActionDone,
    type AddMode,
    type DashboardView,
    type GameRow,
    type StatusView,
  } from '../lib/api';
  import { plural, relativeTime } from '../lib/format';
  import { launchOfferSeen, seeLaunchOffer } from '../lib/offer';
  import { missingLine, serverLine, t } from '../lib/strings';
  import { showToast } from '../lib/toast.svelte';
  import AddGame from './AddGame.svelte';
  import ChooseFolder from './ChooseFolder.svelte';
  import Header from './Header.svelte';
  import Icon from './Icon.svelte';
  import Thumb from './Thumb.svelte';

  let {
    status,
    onOpenGame,
    onOpenReview,
    onSettings,
    onRelink,
  }: {
    status: StatusView;
    onOpenGame: (key: string) => void;
    onOpenReview: (key: string) => void;
    onSettings: () => void;
    onRelink: () => void;
  } = $props();

  let view = $state<DashboardView | null>(null);
  let loadError = $state('');
  let backingUp = $state(false);
  let adding = $state<AddMode | null>(null);
  let choosing = $state<{ key: string; name: string } | null>(null);
  let unfolded = $state(false);
  let now = $state(Date.now());
  let launchOffer = $state(false);

  async function checkLaunchOffer() {
    launchOffer = !launchOfferSeen() && (await api.getSettings().catch(() => null))?.launchOptions.offer === true;
  }

  async function answerLaunchOffer(accepted: boolean) {
    launchOffer = false;
    seeLaunchOffer();
    if (!accepted) return;
    try {
      await api.setAutoOptions(true);
      showToast({ message: t.launchTried });
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    }
  }

  async function load() {
    try {
      view = await api.listGames();
      loadError = '';
    } catch (error) {
      loadError = errorText(error);
    }
  }

  async function backupNow() {
    backingUp = true;
    try {
      const summary = await api.backupAll();
      if (summary.failed.length > 0) {
        showToast({ message: `${summary.failed[0].name} : ${summary.failed[0].message}`, error: true });
      } else if (summary.queued > 0) {
        showToast({ message: 'Serveur injoignable : vos jeux seront sauvegardés dès son retour.', error: true });
      } else {
        showToast({ message: `${t.allSaved}.` });
      }
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    } finally {
      backingUp = false;
    }
  }

  async function undoRestore(key: string) {
    try {
      showToast({ message: (await api.undoRestore(key)).message });
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    }
    load();
  }

  function closeAdd(done: ActionDone | null) {
    adding = null;
    choosing = null;
    if (!done) return;
    const key = done.undoKey;
    showToast({ message: done.message, action: key ? { label: t.undo, run: () => undoRestore(key) } : undefined });
    load();
  }

  const banner = $derived.by(() => {
    const server = serverLine(status.serverName);
    const last = status.lastBackupMs ? relativeTime(status.lastBackupMs, now) : '';
    const serverAndTime = [server, last].filter(Boolean).join(' · ');
    switch (status.health) {
      case 'busy':
        return { tone: 'busy', icon: 'sync', title: status.headline, line: status.busy.join(', ') } as const;
      case 'offline':
        return {
          tone: 'offline',
          icon: 'offline',
          title: status.headline,
          line:
            status.queuedGames > 0
              ? `${plural(status.queuedGames, 'jeu sera sauvegardé', 'jeux seront sauvegardés')} dès son retour`
              : 'Vos jeux seront sauvegardés dès son retour',
        } as const;
      case 'attention':
        return { tone: 'warn', icon: 'alert', title: status.headline, line: serverAndTime } as const;
      case 'needs_link':
        return { tone: 'danger', icon: 'alert', title: status.headline, line: status.message ?? '' } as const;
      default:
        return { tone: 'ok', icon: 'check', title: status.headline, line: serverAndTime } as const;
    }
  });

  const toCheck = $derived(view?.untracked.filter((row) => row.suggested).length ?? 0);
  const worthOpening = $derived(view !== null && (view.games.length === 0 || toCheck > 0));

  // Une seule fois : chaque actualisation de la liste rouvrirait ou refermerait ce que l'utilisateur a choisi.
  $effect(() => {
    if (worthOpening) unfolded = true;
  });

  function subline(row: GameRow): string {
    switch (row.state) {
      case 'busy':
        return 'Sauvegarde en cours…';
      case 'queued':
        return 'En attente du serveur';
      case 'pending':
        return `${t.pendingTitle(row.pendingFrom)}. ${row.message ?? ''}`.trim();
      case 'new':
        return row.message ?? t.stateNew;
      case 'missing':
        return `${t.stateMissing}. ${missingLine(row.lastSeenMs, row.message)}`.trim();
      case 'error':
        return row.message ?? '';
      default:
        if (row.message) return row.message;
        if (row.retrieved) return t.retrievedLine(row.retrieved.deviceName, relativeTime(row.retrieved.atMs, now));
        return row.lastBackupMs ? relativeTime(row.lastBackupMs, now) : '';
    }
  }

  onMount(() => {
    load().then(checkLaunchOffer);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const unlisten = on('games-changed', () => {
      clearTimeout(timer);
      timer = setTimeout(load, 400);
    });
    const clock = setInterval(() => (now = Date.now()), 30_000);
    const onFocus = () => {
      now = Date.now();
      load();
    };
    window.addEventListener('focus', onFocus);
    return () => {
      clearTimeout(timer);
      clearInterval(clock);
      window.removeEventListener('focus', onFocus);
      unlisten.then((stop) => stop());
    };
  });
</script>

<Header title={t.app}>
  {#snippet end()}
    <button class="ghost settings" onclick={onSettings} aria-label={t.settings} title={t.settings}>
      <Icon name="gear" size={24} />
    </button>
  {/snippet}
</Header>

<main class="page">
  <section class="card banner {banner.tone}" aria-live="polite">
    <span class="badge-icon"><Icon name={banner.icon} size={26} /></span>
    <div class="banner-text">
      <p class="banner-title">{banner.title}</p>
      {#if banner.line}<p class="muted">{banner.line}</p>{/if}
    </div>
    {#if status.health === 'needs_link'}
      <button class="primary" onclick={onRelink}>{t.relinkAction}</button>
    {:else if status.health !== 'offline'}
      <button
        class="ghost now"
        onclick={backupNow}
        disabled={backingUp || status.health === 'busy'}
        aria-label={t.backupNow}
      >
        <Icon name="sync" size={22} />
        <span class="now-label">{t.backupNow}</span>
      </button>
    {/if}
  </section>

  {#if launchOffer}
    <section class="card stack">
      <p class="small">{t.launchOffer}</p>
      <div class="actions">
        <button onclick={() => answerLaunchOffer(true)}>{t.launchTry}</button>
        <button class="ghost" onclick={() => answerLaunchOffer(false)}>{t.launchNotNow}</button>
      </div>
    </section>
  {/if}

  {#if loadError}
    <p class="notice danger">{loadError}</p>
  {/if}

  {#if !view}
    <div class="loading row muted"><span class="spinner"></span>{t.lookingForGames}</div>
  {:else if view.games.length === 0}
    <section class="card stack empty">
      <p class="empty-title">{t.emptyList}</p>
      <p class="muted">{view.untracked.length > 0 ? t.emptyListChoose : t.emptyListHelp}</p>
      <div class="actions">
        <button onclick={() => (adding = { kind: 'add' })}><Icon name="plus" />{t.addGame}</button>
        <button onclick={onSettings}>{t.openSettings}</button>
      </div>
    </section>
  {:else}
    <ul class="card games" aria-label={t.upToDateGames}>
      {#each view.games as row (row.key)}
        <li>
          <button class="game" onclick={() => (row.state === 'review' ? onOpenReview : onOpenGame)(row.key)}>
            <Thumb name={row.name} key={row.key} />
            <span class="info">
              <span class="name">{row.name}</span>
              <span class="sub" class:error={row.state === 'error'} class:wrap={row.state === 'missing' || row.state === 'pending'}>
                {subline(row)}
              </span>
            </span>
            {#if row.state === 'ok'}
              <span class="state ok" title="À jour"><Icon name="check" size={20} /><span class="sr-only">À jour</span></span>
            {:else if row.state === 'busy'}
              <span class="state busy"><span class="spinner"></span>{t.stateBusy}</span>
            {:else if row.state === 'missing'}
              <span class="state warn pill"><Icon name="alert" size={16} />{t.stateMissingShort}</span>
            {:else if row.state === 'review' || row.state === 'error'}
              <span class="state warn pill"><Icon name="alert" size={16} />{t.stateReview}</span>
            {:else if row.state === 'queued' || row.state === 'pending'}
              <span class="state queued pill"><Icon name="clock" size={16} />{t.stateQueued}</span>
            {/if}
            <span class="chevron"><Icon name="chevron" size={18} /></span>
          </button>
        </li>
      {/each}
    </ul>
  {/if}

  {#if view && view.toAssociate.length > 0}
    <section class="stack tight">
      <h2 class="section-title">{t.toAssociate}</h2>
      <ul class="card games">
        {#each view.toAssociate as row (row.key)}
          <li>
            <button
              class="game"
              onclick={() => (adding = { kind: 'associate', key: row.key, name: row.name, deviceName: row.deviceName })}
            >
              <Thumb name={row.name} key={row.key} />
              <span class="info">
                <span class="name">{row.name}</span>
                <span class="sub">{t.associateLine(row.deviceName)}</span>
              </span>
              <span class="state choose pill"><Icon name="folder" size={16} />{t.associateAction}</span>
            </button>
          </li>
        {/each}
      </ul>
    </section>
  {/if}

  {#if view && (view.games.length > 0 || view.untracked.length > 0)}
    <section class="stack tight">
      {#if view.untracked.length > 0}
        <h2 class="section-title">{t.missingGame}</h2>
        {#if view.games.length > 0}<p class="muted small section-help">{t.missingGameHelp}</p>{/if}
        <details class="untracked" bind:open={unfolded}>
          <summary>
            {t.untracked(view.untracked.length)}
            {#if toCheck > 0}<span class="state choose pill">{t.untrackedToCheck(toCheck)}</span>{/if}
          </summary>
          <ul class="card">
            {#each view.untracked as row (row.key)}
              <li>
                <button class="ghost open" onclick={() => onOpenGame(row.key)}>
                  <span class="name">{row.name}</span>
                  <span class="muted small" class:found={row.suggested}>{row.reason}</span>
                </button>
                {#if row.canChoose}
                  <button
                    aria-label={t.chooseFolderFor(row.name)}
                    onclick={() => (choosing = { key: row.key, name: row.name })}
                  >
                    <Icon name="folder" size={16} />
                    {t.chooseFolder}
                  </button>
                {/if}
              </li>
            {/each}
          </ul>
        </details>
      {/if}
      {#if view.games.length > 0}
        <button class="ghost add" onclick={() => (adding = { kind: 'add' })}>
          <Icon name="plus" />
          {t.addGame}
        </button>
      {/if}
    </section>
  {/if}
</main>

{#if adding}
  <AddGame mode={adding} onClose={closeAdd} />
{/if}

{#if choosing}
  <ChooseFolder gameKey={choosing.key} name={choosing.name} onClose={closeAdd} />
{/if}

<style>
  .settings {
    width: 52px;
    padding: 0;
    color: var(--text);
  }

  .banner {
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 16px;
  }

  .badge-icon {
    flex: none;
    width: 48px;
    height: 48px;
    border-radius: 50%;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .banner.ok .badge-icon {
    background: var(--ok-soft);
    color: var(--ok);
  }

  .banner.busy .badge-icon {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .banner.busy .badge-icon :global(svg) {
    animation: spin 1.6s linear infinite;
  }

  .banner.warn .badge-icon {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .banner.danger .badge-icon {
    background: var(--danger-soft);
    color: var(--danger);
  }

  .banner.offline .badge-icon {
    background: var(--offline-soft);
    color: var(--offline);
  }

  .banner-text {
    flex: 1;
    min-width: 0;
  }

  .banner-title {
    font-size: 18px;
    font-weight: 650;
  }

  .now {
    flex: none;
    padding: 0 12px;
  }

  @media (max-width: 520px) {
    .now-label {
      display: none;
    }
  }

  .loading {
    justify-content: center;
    padding: 24px;
  }

  .empty-title {
    font-weight: 650;
    font-size: 17px;
  }

  .games {
    list-style: none;
    margin: 0;
    padding: 4px;
  }

  .games li + li {
    border-top: 1px solid var(--line);
  }

  .game {
    width: 100%;
    min-height: 68px;
    padding: 10px 10px 10px 12px;
    border: none;
    border-radius: 10px;
    background: transparent;
    justify-content: flex-start;
    gap: 14px;
    text-align: left;
    font-weight: 400;
  }

  .game:hover {
    background: var(--card-hover);
  }

  .info {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .name {
    font-weight: 600;
    font-size: 16px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .sub {
    color: var(--muted);
    font-size: 14px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .sub.error {
    color: var(--warn);
  }

  .sub.wrap {
    white-space: normal;
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
  }

  .state {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 14px;
    font-weight: 550;
  }

  .state.ok {
    color: var(--ok);
  }

  .state.busy {
    color: var(--accent);
  }

  .pill {
    padding: 3px 10px;
    border-radius: 999px;
  }

  .state.warn {
    background: var(--warn-soft);
    color: var(--warn);
  }

  .state.choose {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .section-title {
    padding: 0 8px;
    font-size: 15px;
    font-weight: 600;
    color: var(--muted);
  }

  .section-help {
    padding: 0 8px;
  }

  .tight {
    gap: 6px;
  }

  .add {
    align-self: flex-start;
    gap: 8px;
    padding: 0 12px;
  }

  .state.queued {
    background: var(--offline-soft);
    color: var(--offline);
  }

  .chevron {
    color: var(--muted);
    display: inline-flex;
  }

  .untracked summary {
    padding: 0 8px;
  }

  .untracked ul {
    list-style: none;
    margin: 4px 0 0;
    padding: 4px 16px;
  }

  .untracked li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px 12px;
    padding: 6px 0;
  }

  .untracked .open {
    flex: 1;
    min-width: 0;
    flex-direction: column;
    align-items: flex-start;
    gap: 0;
    padding: 6px 8px;
    text-align: left;
  }

  .untracked .open .small {
    font-weight: 400;
  }

  .untracked .found {
    color: var(--accent);
  }

  .untracked li + li {
    border-top: 1px solid var(--line);
  }
</style>
