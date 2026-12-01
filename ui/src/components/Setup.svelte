<script lang="ts">
  import { onMount, tick } from 'svelte';

  import { api, errorText, on, type PairingResult, type PairingView, type ServerChoice } from '../lib/api';
  import { ti } from '../lib/invite';
  import { t } from '../lib/strings';
  import Icon from './Icon.svelte';

  let { onLinked, onInvite }: { onLinked: () => void; onInvite: () => void } = $props();

  type Step =
    | { kind: 'searching' }
    | { kind: 'found'; servers: ServerChoice[] }
    | { kind: 'address'; checks: boolean }
    | { kind: 'connecting'; label: string }
    | { kind: 'code'; pairing: PairingView }
    | { kind: 'failed'; message: string; again: 'search' | 'code' };

  let step = $state<Step>({ kind: 'searching' });
  let address = $state('');
  let addressError = $state('');
  let checking = $state(false);
  let renaming = $state(false);
  let newName = $state('');
  let deviceName: string | null = null;

  const delay = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

  async function focusFirst() {
    await tick();
    document.querySelector<HTMLElement>('main [data-autofocus]')?.focus();
  }

  async function search() {
    step = { kind: 'searching' };
    let servers: ServerChoice[] = [];
    try {
      [servers] = await Promise.all([api.discoverServers(), delay(1200)]);
    } catch {
      servers = [];
    }
    step = servers.length ? { kind: 'found', servers } : { kind: 'address', checks: true };
    focusFirst();
  }

  async function pair() {
    step = { kind: 'connecting', label: t.connecting };
    try {
      const pairing = await api.startPairing(deviceName);
      step = { kind: 'code', pairing };
      renaming = false;
    } catch (error) {
      step = { kind: 'failed', message: errorText(error), again: 'code' };
    }
    focusFirst();
  }

  async function useServer(server: ServerChoice) {
    step = { kind: 'connecting', label: t.connecting };
    try {
      await api.chooseServer(server.index);
      await pair();
    } catch (error) {
      step = { kind: 'failed', message: errorText(error), again: 'search' };
      focusFirst();
    }
  }

  async function connectAddress(event: SubmitEvent) {
    event.preventDefault();
    addressError = '';
    checking = true;
    try {
      await api.checkAddress(address);
      checking = false;
      await pair();
    } catch (error) {
      checking = false;
      addressError = errorText(error);
    }
  }

  async function cancel() {
    await api.cancelPairing();
    search();
  }

  async function rename(event: SubmitEvent) {
    event.preventDefault();
    const name = newName.trim();
    if (!name) return;
    deviceName = name;
    await api.cancelPairing();
    await pair();
  }

  function onResult(result: PairingResult) {
    if (step.kind !== 'code') return;
    switch (result.outcome) {
      case 'approved':
        onLinked();
        break;
      case 'rejected':
        step = { kind: 'failed', message: t.rejected, again: 'search' };
        break;
      case 'expired':
        step = { kind: 'failed', message: t.expired, again: 'code' };
        break;
      case 'failed':
        step = { kind: 'failed', message: result.message, again: 'code' };
        break;
    }
    focusFirst();
  }

  onMount(() => {
    const unlisten = on<PairingResult>('pairing', onResult);
    search();
    return () => {
      unlisten.then((stop) => stop());
    };
  });
</script>

<main class="page setup">
  {#if step.kind === 'searching'}
    <div class="hero">
      <div class="spinner large"></div>
      <h1>{t.searching}</h1>
      <p class="muted">{t.searchingHint}</p>
    </div>
  {:else if step.kind === 'found'}
    <div class="hero">
      <img src="/icon.svg" alt="" width="56" height="56" />
      <h1>{step.servers.length > 1 ? t.foundMany : t.foundOne}</h1>
    </div>
    <ul class="servers">
      {#each step.servers as server, index (server.index)}
        <li class="card server">
          <span class="server-icon"><Icon name="server" size={24} /></span>
          <div class="grow">
            <p class="name">SaveSync sur {server.name}</p>
            <p class="muted small">
              {server.address}{#if server.linked}&nbsp;· {t.alreadyLinked}{/if}
            </p>
          </div>
          <button class:primary={index === 0} data-autofocus={index === 0 ? '' : undefined} onclick={() => useServer(server)}>
            {t.useServer}
          </button>
        </li>
      {/each}
    </ul>
    <button class="ghost" onclick={() => (step = { kind: 'address', checks: false })}>{t.otherAddress}</button>
    <button class="ghost" onclick={onInvite}>{ti.haveInvitation}</button>
  {:else if step.kind === 'address'}
    {#if step.checks}
      <div class="hero">
        <span class="hero-icon warn"><Icon name="search" size={30} /></span>
        <h1>{t.notFound}</h1>
      </div>
      <div class="card stack">
        <p>{t.checksIntro}</p>
        <ol class="checks">
          <li><span class="step" aria-hidden="true">1</span>{t.checkOn}</li>
          <li><span class="step" aria-hidden="true">2</span>{t.checkNetwork}</li>
          <li><span class="step" aria-hidden="true">3</span>{t.checkVpn}</li>
        </ol>
        <button class="primary" data-autofocus onclick={search}>{t.retry}</button>
      </div>
    {/if}
    <form class="card stack" onsubmit={connectAddress}>
      <label for="address">{t.addressLabel}</label>
      <input
        id="address"
        type="text"
        bind:value={address}
        placeholder={t.addressPlaceholder}
        autocomplete="off"
        autocapitalize="off"
        spellcheck="false"
        data-autofocus={step.checks ? undefined : ''}
        aria-describedby="address-help"
        aria-invalid={addressError ? 'true' : undefined}
      />
      {#if addressError}
        <p class="error small" id="address-help" role="alert">{addressError}</p>
      {:else}
        <p class="muted small" id="address-help">{t.addressHint}</p>
      {/if}
      <button class:primary={!step.checks} type="submit" disabled={checking || !address.trim()}>
        {#if checking}<span class="spinner"></span>{/if}
        {t.connect}
      </button>
    </form>
    {#if !step.checks}
      <button class="ghost" onclick={search}>{t.retry}</button>
    {/if}
    <button class="ghost" onclick={onInvite}>{ti.haveInvitation}</button>
  {:else if step.kind === 'connecting'}
    <div class="hero">
      <div class="spinner large"></div>
      <h1>{step.label}</h1>
    </div>
  {:else if step.kind === 'code'}
    <div class="hero">
      <h1>{t.authorizeTitle}</h1>
      <p class="muted">SaveSync sur {step.pairing.serverName}</p>
    </div>
    <div class="card stack center">
      <p class="code" aria-label="Code de vérification {step.pairing.code}">{step.pairing.code}</p>
      <p>{t.authorizeHelp}</p>
      <p class="row waiting muted"><span class="spinner"></span>{t.waitingApproval}</p>
    </div>
    <div class="card stack">
      {#if renaming}
        <form class="stack" onsubmit={rename}>
          <label for="device-name">{t.deviceNameLabel}</label>
          <input id="device-name" type="text" bind:value={newName} maxlength="64" data-autofocus />
          <div class="actions">
            <button class="primary" type="submit" disabled={!newName.trim()}>{t.newCode}</button>
            <button type="button" onclick={() => (renaming = false)}>{t.cancel}</button>
          </div>
        </form>
      {:else}
        <div class="row device">
          <p class="grow">{t.deviceNameIs} <strong>{step.pairing.deviceName}</strong>.</p>
          <button
            class="ghost"
            onclick={() => {
              if (step.kind === 'code') newName = step.pairing.deviceName;
              renaming = true;
              focusFirst();
            }}>{t.renameDevice}</button
          >
        </div>
      {/if}
    </div>
    <button onclick={cancel}>{t.cancel}</button>
  {:else if step.kind === 'failed'}
    <div class="hero">
      <span class="hero-icon danger"><Icon name="alert" size={30} /></span>
      <h1>{step.message}</h1>
    </div>
    {#if step.again === 'code'}
      <button class="primary" data-autofocus onclick={pair}>{t.newCode}</button>
    {/if}
    <button class:primary={step.again === 'search'} data-autofocus={step.again === 'search' ? '' : undefined} onclick={search}>
      {t.startAgain}
    </button>
  {/if}
</main>

<style>
  .setup {
    max-width: 520px;
    padding-top: 40px;
  }

  .servers {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .server {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 12px 14px;
  }

  .server-icon {
    width: 44px;
    height: 44px;
    border-radius: 10px;
    background: var(--accent-soft);
    color: var(--accent);
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .grow {
    flex: 1 1 180px;
    min-width: 0;
  }

  .name {
    font-weight: 650;
    font-size: 17px;
  }

  .checks {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .checks li {
    display: flex;
    gap: 10px;
    align-items: center;
  }

  .step {
    flex: none;
    width: 26px;
    height: 26px;
    border-radius: 50%;
    background: var(--accent-soft);
    color: var(--accent);
    font-size: 14px;
    font-weight: 650;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .code {
    font-size: 54px;
    line-height: 1.1;
    font-weight: 700;
    letter-spacing: 0.08em;
    font-variant-numeric: tabular-nums;
    padding: 8px 0 4px;
  }

  .waiting {
    justify-content: center;
    font-size: 15px;
  }

  .device {
    flex-wrap: wrap;
  }
</style>
