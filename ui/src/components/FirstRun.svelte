<script lang="ts">
  import { onMount, tick } from 'svelte';

  import {
    api,
    errorText,
    on,
    type BatchSummary,
    type FirstRunView,
    type OverviewGame,
    type ProgressView,
  } from '../lib/api';
  import { longDate, plural } from '../lib/format';
  import { pushBack } from '../lib/keys';
  import { seeLaunchOffer } from '../lib/offer';
  import { t } from '../lib/strings';
  import Icon from './Icon.svelte';
  import Thumb from './Thumb.svelte';

  let { onDone, onSettings }: { onDone: () => void; onSettings: () => void } = $props();

  type RestoreView = Extract<FirstRunView, { kind: 'restore' }>;
  type Phase =
    | { kind: 'loading' }
    | { kind: 'error'; message: string }
    | { kind: 'ready'; view: FirstRunView }
    | { kind: 'choose'; view: RestoreView }
    | { kind: 'working'; mode: 'backup' | 'restore' }
    | { kind: 'done'; mode: 'backup' | 'restore'; summary: BatchSummary }
    | { kind: 'answered'; keepHere: boolean; summary: BatchSummary };

  let phase = $state<Phase>({ kind: 'loading' });
  let progress = $state<ProgressView | null>(null);
  let picked = $state<Record<string, boolean>>({});
  let finishing = $state(false);
  let showGames = $state(false);
  let launchOffer = $state<'none' | 'open' | 'accepted'>('none');

  const pickedKeys = $derived(Object.keys(picked).filter((key) => picked[key]));

  async function focusFirst() {
    await tick();
    document.querySelector<HTMLElement>('main [data-autofocus]')?.focus();
  }

  async function load() {
    phase = { kind: 'loading' };
    try {
      phase = { kind: 'ready', view: await api.firstRun() };
    } catch (error) {
      phase = { kind: 'error', message: errorText(error) };
    }
    focusFirst();
  }

  async function run(mode: 'backup' | 'restore', keys: string[] | null = null) {
    progress = null;
    phase = { kind: 'working', mode };
    try {
      const summary = mode === 'backup' ? await api.backupAll() : await api.restoreAll(keys);
      const offer = (await api.getSettings().catch(() => null))?.launchOptions.offer;
      phase = { kind: 'done', mode, summary };
      if (offer) {
        launchOffer = 'open';
        seeLaunchOffer();
      }
    } catch (error) {
      phase = { kind: 'error', message: errorText(error) };
    }
    focusFirst();
  }

  async function answer(keepHere: boolean) {
    progress = null;
    phase = { kind: 'working', mode: keepHere ? 'backup' : 'restore' };
    try {
      const summary = await api.answerFirstLink(keepHere);
      phase = { kind: 'answered', keepHere, summary };
    } catch (error) {
      phase = { kind: 'error', message: errorText(error) };
    }
    focusFirst();
  }

  function choose(view: RestoreView) {
    picked = Object.fromEntries(view.games.filter((g) => g.restorable).map((g) => [g.key, true]));
    phase = { kind: 'choose', view };
    focusFirst();
  }

  async function tryLaunchOption() {
    try {
      await api.setAutoOptions(true);
      launchOffer = 'accepted';
      focusFirst();
    } catch (error) {
      phase = { kind: 'error', message: errorText(error) };
    }
  }

  async function finish() {
    finishing = true;
    try {
      await api.finishFirstRun();
      onDone();
    } catch (error) {
      phase = { kind: 'error', message: errorText(error) };
      finishing = false;
    }
  }

  function statusText(game: OverviewGame): string {
    switch (game.status) {
      case 'ready':
        return 'Restaurable maintenant';
      case 'local_differs':
        return 'Restaurable · ' + (game.detail ?? '');
      case 'up_to_date':
        return 'Déjà à jour';
      case 'not_installed':
        return game.detail ?? 'Pas encore installé sur cet appareil';
      case 'steam_cloud':
        return 'Remis en place par Steam Cloud';
      default:
        return game.detail ?? '';
    }
  }

  function restoreSummary(view: RestoreView): string {
    const parts = [`${view.restorable} restaurable${view.restorable > 1 ? 's' : ''} maintenant`];
    if (view.notInstalled > 0) {
      parts.push(`${view.notInstalled} pas encore installé${view.notInstalled > 1 ? 's' : ''}`);
    }
    if (view.toAssociate > 0) {
      parts.push(`${view.toAssociate} ajouté${view.toAssociate > 1 ? 's' : ''} à la main, dossier à choisir`);
    }
    const others = view.total - view.restorable - view.notInstalled - view.toAssociate;
    if (others > 0) parts.push(`${others} autre${others > 1 ? 's' : ''}`);
    return parts.join(', ');
  }

  // B ou Échap valent la réponse par défaut : la question n'est jamais reposée.
  $effect(() => {
    if (phase.kind !== 'ready' || phase.view.kind !== 'question') return;
    return pushBack(() => answer(false));
  });

  $effect(() => {
    if (phase.kind !== 'choose') return;
    const view = phase.view;
    return pushBack(() => (phase = { kind: 'ready', view }));
  });

  onMount(() => {
    const unlisten = on<ProgressView>('progress', (p) => (progress = p));
    load();
    return () => {
      unlisten.then((stop) => stop());
    };
  });
</script>

<main class="page first-run">
  {#if phase.kind === 'loading'}
    <div class="hero">
      <div class="spinner large"></div>
      <h1>{t.lookingForGames}</h1>
      <p class="muted">{t.lookingForGamesHint}</p>
    </div>
  {:else if phase.kind === 'error'}
    <div class="hero">
      <span class="hero-icon danger"><Icon name="alert" size={30} /></span>
      <h1>{phase.message}</h1>
    </div>
    <button class="primary" data-autofocus onclick={load}>{t.retry}</button>
  {:else if phase.kind === 'ready' && phase.view.kind === 'backup'}
    {@const view = phase.view}
    {#if view.withSaves > 0}
      <div class="hero">
        <span class="hero-icon ok"><Icon name="check" size={30} /></span>
        <h1>{plural(view.withSaves, 'jeu avec des sauvegardes trouvé', 'jeux avec des sauvegardes trouvés')}</h1>
        <p class="muted">Ils seront gardés sur votre serveur {view.serverName}.</p>
      </div>
      <button class="primary wide" data-autofocus onclick={() => run('backup')}>{t.backupAll}</button>
    {:else}
      <div class="hero">
        <span class="hero-icon"><Icon name="search" size={30} /></span>
        <h1>{t.noGamesYet}</h1>
        <p class="muted">{t.noGamesYetHelp}</p>
      </div>
      <button class="primary wide" data-autofocus disabled={finishing} onclick={finish}>{t.continue}</button>
      <button class="ghost" onclick={onSettings}>{t.openSettings}</button>
    {/if}
  {:else if phase.kind === 'ready' && phase.view.kind === 'question'}
    {@const view = phase.view}
    {@const count = view.games.length}
    <div class="hero">
      <img src="/icon.svg" alt="" width="56" height="56" />
      <h1>{t.firstLinkTitle(count, view.games[0]?.name ?? '')}</h1>
      <p class="muted">{t.firstLinkText(count)}</p>
    </div>
    <button class="primary wide" data-autofocus aria-describedby="keep-server-help" onclick={() => answer(false)}>
      {t.keepServer(count)}
    </button>
    <p id="keep-server-help" class="muted small center-text">{t.keepServerHelp}</p>
    <button class="wide" aria-describedby="keep-here-help" onclick={() => answer(true)}>{t.keepHere(count)}</button>
    <p id="keep-here-help" class="muted small center-text">{t.keepHereHelp}</p>
    {#if count > 1 || showGames}
      <button class="ghost" aria-expanded={showGames} onclick={() => (showGames = !showGames)}>
        {t.seeGames(count)}
      </button>
    {/if}
    {#if showGames || count === 1}
      <ul class="card games">
        {#each view.games as game (game.key)}
          <li class="pick">
            <Thumb name={game.name} key={game.key} size={48} />
            <span class="grow">
              <span class="name">{game.name}</span>
              <span class="muted small">
                {t.firstLinkLine(
                  game.hereMs === null ? null : longDate(game.hereMs),
                  longDate(game.serverMs),
                  game.serverDevice,
                )}
              </span>
            </span>
          </li>
        {/each}
      </ul>
    {/if}
  {:else if phase.kind === 'answered'}
    {@const summary = phase.summary}
    {@const clean = summary.failed.length === 0 && summary.queued === 0 && summary.waiting.length === 0}
    <div class="hero">
      <span class="hero-icon" class:ok={clean} class:warn={!clean}>
        <Icon name={clean ? 'check' : 'alert'} size={30} />
      </span>
      {#if phase.keepHere}
        <h1>{t.firstLinkHereDone(summary.done)}</h1>
      {:else if summary.done > 0}
        <h1>{t.firstLinkServerDone(summary.done)}</h1>
      {:else}
        <h1>{t.firstLinkNoted}</h1>
      {/if}
    </div>
    {#if summary.waiting.length > 0}
      <p class="muted">{t.firstLinkWaiting(summary.waiting.join(', '), summary.waiting.length)}</p>
    {/if}
    {#if summary.failed.length > 0}
      <ul class="card failures">
        {#each summary.failed as failure (failure.name)}
          <li><strong>{failure.name}</strong> <span class="muted">{failure.message}</span></li>
        {/each}
      </ul>
    {/if}
    <button class="primary wide" data-autofocus onclick={load}>{t.continue}</button>
  {:else if phase.kind === 'ready' && phase.view.kind === 'restore'}
    {@const view = phase.view}
    <div class="hero">
      <img src="/icon.svg" alt="" width="56" height="56" />
      <h1>Votre serveur {view.serverName} a les sauvegardes de {plural(view.total, 'jeu', 'jeux')}</h1>
      <p class="muted">{restoreSummary(view)}</p>
    </div>
    {#if view.restorable > 0}
      <button class="primary wide" data-autofocus onclick={() => run('restore')}>{t.restoreAll}</button>
      <button class="wide" onclick={() => choose(view)}>{t.chooseGames}</button>
      <p class="muted small center-text">
        Une sauvegarde différente sur cet appareil n'est jamais remplacée sans être gardée d'abord.
      </p>
      <button class="ghost" disabled={finishing} onclick={finish}>{t.later}</button>
    {:else}
      <div class="card stack">
        <p><strong>{t.nothingToRestore}</strong></p>
        <p class="muted">{t.nothingToRestoreHelp}</p>
        {#if view.toAssociate > 0}<p class="muted">{t.associateLater}</p>{/if}
      </div>
      <button class="primary wide" data-autofocus disabled={finishing} onclick={finish}>{t.continue}</button>
    {/if}
  {:else if phase.kind === 'choose'}
    {@const view = phase.view}
    <div class="hero">
      <h1>{t.chooseGames}</h1>
    </div>
    <ul class="card games">
      {#each view.games as game (game.key)}
        <li>
          <label class="pick" class:disabled={!game.restorable}>
            <input type="checkbox" bind:checked={picked[game.key]} disabled={!game.restorable} />
            <Thumb name={game.name} key={game.key} size={48} />
            <span class="grow">
              <span class="name">{game.name}</span>
              <span class="muted small">{statusText(game)}</span>
            </span>
          </label>
        </li>
      {/each}
    </ul>
    <button class="primary wide" data-autofocus disabled={pickedKeys.length === 0} onclick={() => run('restore', pickedKeys)}>
      {t.restoreSelected} ({pickedKeys.length})
    </button>
    <button class="wide" onclick={() => (phase = { kind: 'ready', view })}>{t.back}</button>
  {:else if phase.kind === 'working'}
    <div class="hero">
      <div class="spinner large"></div>
      <h1>{phase.mode === 'backup' ? t.backingUp : t.restoring}</h1>
      {#if progress && progress.total > 0}
        <p class="muted">{Math.min(progress.done + 1, progress.total)} sur {progress.total}{#if progress.current}&nbsp;· {progress.current}{/if}</p>
      {/if}
    </div>
    {#if progress && progress.total > 0}
      <div class="bar" role="progressbar" aria-valuemin="0" aria-valuemax={progress.total} aria-valuenow={progress.done}>
        <span style:width="{(100 * progress.done) / progress.total}%"></span>
      </div>
    {/if}
  {:else if phase.kind === 'done'}
    {@const summary = phase.summary}
    {@const clean = summary.failed.length === 0 && summary.queued === 0}
    <div class="hero">
      <span class="hero-icon" class:ok={clean} class:warn={!clean}>
        <Icon name={clean ? 'check' : 'alert'} size={30} />
      </span>
      {#if phase.mode === 'backup'}
        <h1>{clean ? t.allSaved : summary.offline ? 'Serveur injoignable' : 'Sauvegarde terminée'}</h1>
        {#if summary.queued > 0}
          <p class="muted">
            {plural(summary.queued, 'jeu sera sauvegardé', 'jeux seront sauvegardés')} dès le retour du serveur.
          </p>
        {/if}
        <p class="muted">{t.watchingNow}</p>
      {:else}
        <h1>{plural(summary.done, 'jeu restauré', 'jeux restaurés')}</h1>
        <p class="muted">Les jeux pas encore installés pourront être restaurés depuis leur fiche.</p>
      {/if}
    </div>
    {#if summary.failed.length > 0}
      <ul class="card failures">
        {#each summary.failed as failure (failure.name)}
          <li><strong>{failure.name}</strong> <span class="muted">{failure.message}</span></li>
        {/each}
      </ul>
    {/if}
    {#if launchOffer !== 'none'}
      <section class="card stack">
        <p class="small">{launchOffer === 'accepted' ? t.launchTried : t.launchOffer}</p>
        {#if launchOffer === 'open'}
          <div class="actions"><button onclick={tryLaunchOption}>{t.launchTry}</button></div>
        {/if}
      </section>
    {/if}
    <button class="primary wide" data-autofocus disabled={finishing} onclick={finish}>{t.finish}</button>
  {/if}
</main>

<style>
  .first-run {
    max-width: 520px;
    padding-top: 40px;
  }

  .center-text {
    text-align: center;
  }

  .games,
  .failures {
    list-style: none;
    margin: 0;
    padding: 4px 8px;
  }

  .games li + li,
  .failures li + li {
    border-top: 1px solid var(--line);
  }

  .failures li {
    padding: 10px 6px;
    display: flex;
    flex-direction: column;
  }

  .pick {
    display: flex;
    align-items: center;
    gap: 12px;
    min-height: 60px;
    padding: 6px;
    font-weight: 400;
    cursor: pointer;
  }

  .pick:has(input:focus-visible) {
    outline: 3px solid var(--focus);
    outline-offset: 2px;
    border-radius: 10px;
  }

  .pick.disabled {
    cursor: default;
    opacity: 0.6;
  }

  .pick input {
    width: 24px;
    height: 24px;
    accent-color: var(--accent);
    flex: none;
  }

  .grow {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }

  .name {
    font-weight: 600;
  }

  .bar {
    height: 8px;
    border-radius: 4px;
    background: var(--line);
    overflow: hidden;
  }

  .bar span {
    display: block;
    height: 100%;
    background: var(--accent);
    transition: width 0.3s;
  }
</style>
