<script lang="ts">
  import { onMount, tick } from 'svelte';

  import { api, errorText, type ReviewSideView, type ReviewView } from '../lib/api';
  import { capitalize, dayAndTime, plural, relativeTime, size } from '../lib/format';
  import { t } from '../lib/strings';
  import { showToast } from '../lib/toast.svelte';
  import Header from './Header.svelte';
  import Icon from './Icon.svelte';
  import Thumb from './Thumb.svelte';

  let { key, onBack, onDone }: { key: string; onBack: () => void; onDone: () => void } = $props();

  let review = $state<ReviewView | null>(null);
  let error = $state('');
  let working = $state<string | null>(null);
  let now = $state(Date.now());

  async function load() {
    try {
      review = await api.reviewGame(key);
      error = '';
    } catch (e) {
      error = errorText(e);
    }
    await tick();
    document.querySelector<HTMLElement>('main .keep')?.focus();
  }

  async function undo() {
    try {
      const done = await api.undoRestore(key);
      showToast({ message: done.message });
    } catch (e) {
      showToast({ message: errorText(e), error: true });
    }
  }

  async function keep(side: ReviewSideView) {
    working = side.version.id;
    error = '';
    try {
      const done = await api.keepVersion(key, side.version.id);
      showToast({
        message: done.message,
        action: done.undoKey ? { label: t.undo, run: undo } : undefined,
      });
      onDone();
    } catch (e) {
      error = errorText(e);
      working = null;
      load();
    }
  }

  function device(side: ReviewSideView): string {
    return side.version.deviceName ?? t.removedDevice;
  }

  onMount(() => {
    load();
    const clock = setInterval(() => (now = Date.now()), 30_000);
    return () => clearInterval(clock);
  });
</script>

<Header title={t.reviewTitle} {onBack} />

<main class="page">
  {#if !review && !error}
    <div class="row muted center-row"><span class="spinner"></span>{t.loading}</div>
  {:else if !review}
    <p class="notice danger">{error}</p>
    <div class="actions">
      <button class="primary" onclick={load}>{t.retry}</button>
      <button onclick={onBack}>{t.back}</button>
    </div>
  {:else}
    <section class="intro">
      <div class="row">
        <Thumb name={review.name} key={review.key} size={60} />
        <h1>{review.name}</h1>
      </div>
      <p class="muted">{review.sides.length > 1 ? t.reviewIntro : t.reviewOnlyOne}</p>
    </section>

    {#if !review.needsReview}
      <p class="notice">{t.reviewDone}</p>
    {/if}
    {#if error}
      <p class="notice danger" role="alert">{error}</p>
    {/if}

    <div class="sides" class:single={review.sides.length === 1}>
      {#each review.sides as side (side.version.id)}
        <section class="card side" class:current={side.version.current} aria-label={device(side)}>
          <p class="kind">
            {#if side.version.current}<Icon name="check" size={16} />{/if}
            {side.version.current ? t.sideCurrent : t.sideOther}
          </p>
          <p class="device">
            <Icon name="device" size={22} />
            <span>{device(side)}</span>
          </p>
          {#if side.thisDevice}
            <p class="this-device">{capitalize(t.thisDevice)}</p>
          {/if}
          <dl>
            <div>
              <dt>{t.savedOn}</dt>
              <dd>
                <span class="strong">{relativeTime(side.version.capturedAtMs, now)}</span>
                <span class="muted small">{dayAndTime(side.version.capturedAtMs, now)}</span>
              </dd>
            </div>
            <div>
              <dt>{t.sizeLabel}</dt>
              <dd class="strong">{size(side.version.totalSize)}</dd>
            </div>
            <div>
              <dt>{t.filesLabel}</dt>
              <dd class="strong">{plural(side.version.fileCount, 'fichier', 'fichiers')}</dd>
            </div>
          </dl>
          {#if side.version.label}
            <p class="label">« {side.version.label} »</p>
          {/if}
          <p class="here" class:hidden={!side.here}>
            <Icon name="check" size={18} />
            {t.onThisDevice}
          </p>
          <button
            class="keep"
            onclick={() => keep(side)}
            disabled={working !== null}
            aria-label={t.keepThisLabel(device(side), relativeTime(side.version.capturedAtMs, now))}
          >
            {#if working === side.version.id}<span class="spinner"></span>{t.keeping}{:else}{t.keepThis}{/if}
          </button>
        </section>
      {/each}
    </div>

    <p class="muted small safety">{t.reviewSafety}</p>
  {/if}
</main>

<style>
  .center-row {
    justify-content: center;
    padding: 24px;
  }

  .intro {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }

  .intro h1 {
    overflow-wrap: anywhere;
  }

  .sides {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
    align-items: stretch;
  }

  .sides.single {
    grid-template-columns: minmax(0, 1fr);
  }

  @media (max-width: 600px) {
    .sides {
      grid-template-columns: minmax(0, 1fr);
    }
  }

  .side {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 16px;
  }

  .side.current {
    border-color: var(--accent);
  }

  .kind {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    align-self: flex-start;
    font-size: 13px;
    font-weight: 650;
    padding: 2px 10px;
    border-radius: 999px;
    background: var(--offline-soft);
    color: var(--muted);
  }

  .current .kind {
    background: var(--accent-soft);
    color: var(--accent);
  }

  .device {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 19px;
    font-weight: 650;
    overflow-wrap: anywhere;
  }

  .device :global(svg) {
    flex: none;
    color: var(--muted);
  }

  .this-device {
    margin-top: -6px;
    color: var(--muted);
    font-size: 14px;
  }

  dl {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  dl div {
    display: flex;
    flex-direction: column;
  }

  dt {
    font-size: 13px;
    color: var(--muted);
  }

  dd {
    margin: 0;
    display: flex;
    flex-direction: column;
  }

  .strong {
    font-weight: 600;
    font-size: 16px;
  }

  .label {
    font-style: italic;
    overflow-wrap: anywhere;
  }

  .here {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    color: var(--ok);
    font-size: 14px;
    font-weight: 600;
    margin-top: auto;
  }

  .here.hidden {
    visibility: hidden;
  }

  .keep {
    width: 100%;
  }

  .safety {
    padding: 0 4px;
  }
</style>
