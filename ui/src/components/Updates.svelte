<script lang="ts">
  import { onDestroy, onMount } from 'svelte';

  import { errorText, on } from '../lib/api';
  import { tu, updateAction, updateApi, updateLine, type UpdateView } from '../lib/updates';

  let view = $state<UpdateView | null>(null);
  let busy = $state(false);
  let error = $state('');
  let stop: (() => void) | undefined;

  const line = $derived(view ? updateLine(view) : null);
  const action = $derived(view ? updateAction(view) : null);
  const working = $derived(busy || view?.phase === 'checking' || view?.phase === 'downloading');

  async function run(task: () => Promise<UpdateView>) {
    busy = true;
    error = '';
    try {
      view = await task();
    } catch (failure) {
      error = errorText(failure);
    } finally {
      busy = false;
    }
  }

  function setPrerelease(event: Event) {
    const enabled = (event.currentTarget as HTMLInputElement).checked;
    run(() => updateApi.setPrerelease(enabled));
  }

  onMount(async () => {
    stop = await on<UpdateView>('update', (next) => (view = next));
    view = await updateApi.status();
  });

  onDestroy(() => stop?.());
</script>

{#if view}
  <div class="stack updates">
    <h3>{tu.title}</h3>
    <p class="muted small">{view.mode === 'install' ? tu.automatic : tu.manual}</p>
    <div class="row">
      <label class="label" for="prerelease">
        <span>{tu.prerelease}</span>
        <span class="muted small">{tu.prereleaseHelp}</span>
      </label>
      <span class="switch">
        <input
          id="prerelease"
          type="checkbox"
          role="switch"
          checked={view.prerelease}
          disabled={working}
          onchange={setPrerelease}
        />
        <span class="track" aria-hidden="true"></span>
      </span>
    </div>
    {#if line}<p class="small" role="status">{line}</p>{/if}
    {#if error}<p class="error small" role="alert">{error}</p>{/if}
    <div class="actions">
      {#if action}
        <button class="primary" disabled={working} onclick={() => run(updateApi.install)}>{action}</button>
      {/if}
      <button disabled={working} onclick={() => run(updateApi.check)}>
        {#if view.phase === 'checking'}<span class="spinner"></span>{/if}
        {tu.check}
      </button>
    </div>
  </div>
{/if}

<style>
  .updates {
    gap: 6px;
  }

  h3 {
    font-size: 15px;
  }

  .label {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-weight: 400;
  }

  .switch {
    position: relative;
    flex: none;
    width: 60px;
    height: 48px;
    display: inline-flex;
    align-items: center;
  }

  .switch input {
    position: absolute;
    z-index: 1;
    inset: 0;
    width: 100%;
    height: 100%;
    margin: 0;
    opacity: 0;
    cursor: pointer;
  }

  .track {
    width: 56px;
    height: 32px;
    border-radius: 16px;
    background: var(--line);
    position: relative;
    transition: background 0.15s;
  }

  .track::after {
    content: '';
    position: absolute;
    top: 4px;
    left: 4px;
    width: 24px;
    height: 24px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 2px rgb(0 0 0 / 30%);
    transition: transform 0.15s;
  }

  .switch input:checked + .track {
    background: var(--accent);
  }

  .switch input:checked + .track::after {
    transform: translateX(24px);
  }

  .switch input:focus-visible + .track {
    outline: 3px solid var(--focus);
    outline-offset: 2px;
  }

  .switch input:disabled {
    cursor: default;
  }
</style>
