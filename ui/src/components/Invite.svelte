<script lang="ts">
  import { onMount, tick } from 'svelte';

  import { api, errorText } from '../lib/api';
  import { inviteApi, isLink, looksComplete, ti } from '../lib/invite';
  import { t } from '../lib/strings';
  import Confirm from './Confirm.svelte';
  import Header from './Header.svelte';
  import Icon from './Icon.svelte';

  let {
    initial = '',
    linkedTo = null,
    onLinked,
    onBack,
  }: {
    initial?: string;
    linkedTo?: string | null;
    onLinked: (serverName: string) => void;
    onBack: () => void;
  } = $props();

  let text = $state('');
  let received = $state<string | null | undefined>(undefined);
  let error = $state('');
  let working = $state(false);
  let deviceName = $state('');
  let renaming = $state(false);
  let newName = $state('');
  let confirming = $state(false);

  function link(event: SubmitEvent) {
    event.preventDefault();
    if (!looksComplete(text) || working) return;
    if (linkedTo) confirming = true;
    else accept(false);
  }

  async function accept(replaceServer: boolean) {
    confirming = false;
    working = true;
    error = '';
    try {
      const done = await inviteApi.accept(text, deviceName || null, replaceServer);
      onLinked(done.serverName);
    } catch (failure) {
      error = errorText(failure);
      await tick();
      document.querySelector<HTMLInputElement>('#invite')?.focus();
    } finally {
      working = false;
    }
  }

  async function focus(selector: string) {
    await tick();
    document.querySelector<HTMLInputElement>(selector)?.focus();
  }

  function rename(event: SubmitEvent) {
    event.preventDefault();
    if (newName.trim()) deviceName = newName.trim();
    renaming = false;
    focus('#invite');
  }

  onMount(async () => {
    if (initial) {
      text = initial.trim();
      try {
        received = (await inviteApi.preview(initial)).server;
      } catch (failure) {
        error = errorText(failure);
      }
    }
    try {
      deviceName = (await api.getSettings()).deviceName;
    } catch {
      deviceName = '';
    }
    await tick();
    document.querySelector<HTMLElement>('#invite')?.focus();
  });
</script>

<Header title={ti.haveInvitation} {onBack} />

<main class="page invite">
  <div class="hero">
    <span class="hero-icon"><Icon name="link" size={30} /></span>
    <h1>{ti.title}</h1>
    <p class="muted">{ti.intro}</p>
  </div>

  {#if received !== undefined}
    <p class="notice warn" role="status">{ti.received(received)}</p>
  {/if}

  <form class="card stack" onsubmit={link}>
    <label for="invite">{ti.field}</label>
    <input
      id="invite"
      type="text"
      class:code={!isLink(text)}
      bind:value={text}
      oninput={() => (error = '')}
      placeholder={ti.placeholder}
      autocomplete="off"
      autocapitalize="characters"
      spellcheck="false"
      aria-describedby="invite-help"
      aria-invalid={error ? 'true' : undefined}
    />
    {#if error}
      <p class="error small" id="invite-help" role="alert">{error}</p>
    {:else}
      <p class="muted small" id="invite-help">{ti.help}</p>
    {/if}
    <button class="primary" type="submit" disabled={working || !looksComplete(text)}>
      {#if working}<span class="spinner"></span>{ti.linking}{:else}{ti.link}{/if}
    </button>
  </form>

  {#if linkedTo}
    <p class="notice">{ti.replaces(linkedTo)}</p>
  {/if}

  {#if deviceName}
    <div class="card">
      {#if renaming}
        <form class="stack" onsubmit={rename}>
          <label for="invite-device">{ti.deviceNameLabel}</label>
          <input
            id="invite-device"
            type="text"
            bind:value={newName}
            maxlength="64"
            onfocus={(event) => event.currentTarget.select()}
          />
          <div class="actions">
            <button class="primary" type="submit" disabled={!newName.trim()}>{ti.keepName}</button>
            <button
              type="button"
              onclick={() => {
                renaming = false;
                focus('#invite');
              }}>{t.cancel}</button
            >
          </div>
        </form>
      {:else}
        <div class="row device">
          <p class="grow">{ti.deviceNameIs} <strong>{deviceName}</strong>.</p>
          <button
            class="ghost"
            onclick={() => {
              newName = deviceName;
              renaming = true;
              focus('#invite-device');
            }}>{ti.renameDevice}</button
          >
        </div>
      {/if}
    </div>
  {/if}
</main>

{#if confirming && linkedTo}
  <Confirm
    title={ti.replaceTitle(linkedTo)}
    body={ti.replaceBody(linkedTo)}
    confirmLabel={ti.replaceConfirm}
    onConfirm={() => accept(true)}
    onCancel={() => {
      confirming = false;
      focus('#invite');
    }}
  />
{/if}

<style>
  .invite {
    max-width: 520px;
    padding-top: 24px;
  }

  .hero p {
    max-width: 420px;
  }

  input.code {
    text-transform: uppercase;
    font-family: ui-monospace, 'SF Mono', 'Cascadia Mono', 'DejaVu Sans Mono', monospace;
    font-size: 26px;
    letter-spacing: 0.12em;
    text-align: center;
    min-height: 60px;
  }

  input.code:placeholder-shown {
    text-transform: none;
  }

  input.code::placeholder {
    color: var(--line);
  }

  .device {
    flex-wrap: wrap;
  }

  .grow {
    flex: 1 1 200px;
    min-width: 0;
  }
</style>
