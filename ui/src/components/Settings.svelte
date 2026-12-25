<script lang="ts">
  import { onMount, tick } from 'svelte';

  import { api, errorText, type NotifyMode, type SettingsView, type Theme } from '../lib/api';
  import { coverApi, tc } from '../lib/covers.svelte';
  import { exportDiagnostic } from '../lib/diagnostic';
  import { ti } from '../lib/invite';
  import { t } from '../lib/strings';
  import { applyTheme } from '../lib/theme';
  import { showToast } from '../lib/toast.svelte';
  import Confirm from './Confirm.svelte';
  import Header from './Header.svelte';
  import Icon from './Icon.svelte';
  import Updates from './Updates.svelte';

  let {
    onBack,
    onUnlinked,
    onInvite,
  }: { onBack: () => void; onUnlinked: () => void; onInvite: () => void } = $props();

  let settings = $state<SettingsView | null>(null);
  let confirming = $state(false);
  let steamInput = $state('');
  let steamError = $state('');
  let steamBusy = $state(false);
  let activating = $state(false);
  let removingOptions = $state(false);
  let gridKey = $state('');
  let gridSaved = $state(false);
  let gridError = $state('');

  const notifyOptions: { value: NotifyMode; label: string }[] = [
    { value: 'problems', label: t.notifyProblems },
    { value: 'all', label: t.notifyAll },
    { value: 'none', label: t.notifyNone },
  ];
  const themeOptions: { value: Theme; label: string }[] = [
    { value: 'system', label: t.themeSystem },
    { value: 'light', label: t.themeLight },
    { value: 'dark', label: t.themeDark },
  ];

  async function load() {
    settings = await api.getSettings();
    steamInput = settings.steamDir ?? '';
    gridSaved = (await coverApi.settings()).steamgriddb;
  }

  async function setGridKey(key: string | null) {
    gridError = '';
    try {
      await coverApi.setSteamGridDbKey(key);
      gridKey = '';
      gridSaved = key !== null;
      if (key) showToast({ message: tc.steamGridDbSaved });
    } catch (error) {
      gridError = errorText(error);
    }
  }

  async function save(action: () => Promise<void>) {
    try {
      await action();
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    }
    await load();
  }

  function setAutostart(event: Event) {
    const enabled = (event.currentTarget as HTMLInputElement).checked;
    save(() => api.setAutostart(enabled));
  }

  function setPrefill(event: Event) {
    const enabled = (event.currentTarget as HTMLInputElement).checked;
    save(() => api.setPrefill(enabled));
  }

  function setAutoRetrieve(event: Event) {
    const enabled = (event.currentTarget as HTMLInputElement).checked;
    save(() => api.setAutoRetrieve(enabled));
  }

  function setAutoOptions(event: Event) {
    const enabled = (event.currentTarget as HTMLInputElement).checked;
    save(() => api.setAutoOptions(enabled));
  }

  async function activateNow() {
    activating = true;
    try {
      await api.activateLaunchOptions();
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    } finally {
      activating = false;
    }
    await load();
  }

  async function removeOptions() {
    removingOptions = false;
    try {
      const count = await api.removeLaunchOptions();
      showToast({ message: t.removedOptions(count) });
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    }
    await load();
  }

  function setNotifications(mode: NotifyMode) {
    save(() => api.setNotifications(mode));
  }

  function setTheme(theme: Theme) {
    applyTheme(theme);
    save(() => api.setTheme(theme));
  }

  async function setSteam(path: string | null) {
    steamBusy = true;
    steamError = '';
    try {
      await api.setSteamDir(path);
      await load();
    } catch (error) {
      steamError = errorText(error);
    } finally {
      steamBusy = false;
    }
  }

  async function unlink() {
    confirming = false;
    try {
      await api.unlink();
      onUnlinked();
    } catch (error) {
      showToast({ message: errorText(error), error: true });
    }
  }

  onMount(() => {
    load().then(async () => {
      await tick();
      document.querySelector<HTMLElement>('main button, main input')?.focus();
    });
  });
</script>

<Header title={t.settings} {onBack} />

<main class="page">
  {#if !settings}
    <div class="row muted"><span class="spinner"></span>{t.loading}</div>
  {:else}
    <section class="card setting">
      <div class="label">
        <h2>{t.server}</h2>
        {#if settings.linked}
          <p class="value">{settings.serverName} · {t.linked}</p>
          <p class="muted small">{settings.serverAddress}</p>
        {:else}
          <p class="value">Aucun serveur</p>
        {/if}
      </div>
      <div class="server-actions">
        {#if settings.linked}
          <button onclick={() => (confirming = true)}>{t.change}</button>
        {/if}
        <button class="ghost" onclick={onInvite}>{ti.haveInvitation}</button>
      </div>
    </section>

    <section class="card setting">
      <div class="label">
        <h2>{t.deviceName}</h2>
        <p class="value">{settings.deviceName}</p>
        <p class="muted small">{t.deviceNameHelp}</p>
      </div>
    </section>

    <section class="card setting">
      <label class="label" for="autostart">
        <h2>{t.autostart}</h2>
        <p class="muted small">{t.autostartHelp}</p>
      </label>
      <span class="switch">
        <input id="autostart" type="checkbox" role="switch" checked={settings.autostart} onchange={setAutostart} />
        <span class="track" aria-hidden="true"></span>
      </span>
    </section>

    <section class="card setting">
      <label class="label" for="auto-retrieve">
        <h2>{t.autoRetrieve}</h2>
        <p class="muted small">{t.autoRetrieveHelp}</p>
      </label>
      <span class="switch">
        <input
          id="auto-retrieve"
          type="checkbox"
          role="switch"
          checked={settings.autoRetrieve}
          onchange={setAutoRetrieve}
        />
        <span class="track" aria-hidden="true"></span>
      </span>
    </section>

    <section class="card stack">
      <div class="setting">
        <label class="label" for="auto-options">
          <h2>{t.autoOptions}</h2>
          <p class="muted small">{t.autoOptionsHelp}</p>
        </label>
        <span class="switch">
          <input
            id="auto-options"
            type="checkbox"
            role="switch"
            checked={settings.launchOptions.enabled}
            disabled={settings.launchOptions.sandboxed && !settings.launchOptions.enabled}
            onchange={setAutoOptions}
          />
          <span class="track" aria-hidden="true"></span>
        </span>
      </div>
      {#if settings.launchOptions.sandboxed}
        <p class="muted small">{t.autoOptionsSandboxed}</p>
      {:else if settings.launchOptions.enabled && settings.launchOptions.launcherMissing}
        <p class="notice warn">{t.autoOptionsLauncherMissing}</p>
      {:else if settings.launchOptions.enabled && settings.launchOptions.waiting > 0}
        <div class="row">
          <p class="grow small">{t.autoOptionsWaiting} {t.autoOptionsNowHelp}</p>
          <button type="button" disabled={activating} onclick={activateNow}>
            {#if activating}<span class="spinner"></span>{/if}
            {t.autoOptionsNow}
          </button>
        </div>
      {:else if settings.launchOptions.removing}
        <p class="small">
          {settings.launchOptions.removalFailed ? t.autoOptionsRemovalFailed : t.autoOptionsOff}
        </p>
      {/if}
      {#if settings.launchOptions.unreadable}
        <p class="notice warn">{t.autoOptionsUnreadable}</p>
      {/if}
    </section>

    <section class="card setting column">
      <h2 id="notifications-label">{t.notifications}</h2>
      <div class="options" role="radiogroup" aria-labelledby="notifications-label">
        {#each notifyOptions as option (option.value)}
          <label class:selected={settings.notifications === option.value}>
            <input
              type="radio"
              name="notifications"
              value={option.value}
              checked={settings.notifications === option.value}
              onchange={() => setNotifications(option.value)}
            />
            {option.label}
          </label>
        {/each}
      </div>
    </section>

    <section class="card setting column">
      <h2 id="theme-label">{t.theme}</h2>
      <div class="options" role="radiogroup" aria-labelledby="theme-label">
        {#each themeOptions as option (option.value)}
          <label class:selected={settings.theme === option.value}>
            <input
              type="radio"
              name="theme"
              value={option.value}
              checked={settings.theme === option.value}
              onchange={() => setTheme(option.value)}
            />
            {option.label}
          </label>
        {/each}
      </div>
    </section>

    <details class="advanced">
      <summary>{t.advanced}</summary>
      {#if settings.prefillAvailable}
        <section class="card setting">
          <label class="label" for="prefill">
            <h3>{t.prefill}</h3>
            <p class="muted small">{t.prefillHelp}</p>
          </label>
          <span class="switch">
            <input id="prefill" type="checkbox" role="switch" checked={settings.prefill} onchange={setPrefill} />
            <span class="track" aria-hidden="true"></span>
          </span>
        </section>
      {/if}
      {#if settings.launchOptions.active > 0 || !settings.launchOptions.enabled}
        <section class="card stack tight">
          <button type="button" onclick={() => (removingOptions = true)}>{t.removeOptions}</button>
        </section>
      {/if}
      <div class="card stack">
        <div class="stack tight">
          <h3>{t.steamFolder}</h3>
          {#if settings.steamFound.length > 0}
            <p class="muted small">{t.steamFound}</p>
            {#each settings.steamFound as root (root)}
              <p class="mono">{root}</p>
            {/each}
          {:else}
            <p class="muted small">{t.steamNotFound}</p>
          {/if}
          <form
            class="stack tight"
            onsubmit={(event) => {
              event.preventDefault();
              setSteam(steamInput);
            }}
          >
            <label for="steam" class="small">{t.steamFolderLabel}</label>
            <input id="steam" type="text" bind:value={steamInput} autocomplete="off" spellcheck="false" />
            {#if steamError}<p class="error small" role="alert">{steamError}</p>{/if}
            <div class="actions">
              <button type="submit" disabled={steamBusy || !steamInput.trim()}>{t.useFolder}</button>
              {#if settings.steamDir}
                <button type="button" class="ghost" disabled={steamBusy} onclick={() => setSteam(null)}>{t.autoDetect}</button>
              {/if}
            </div>
          </form>
        </div>
        <div class="stack tight">
          <h3><label for="steamgriddb">{tc.steamGridDb}</label></h3>
          <p class="muted small">{tc.steamGridDbHelp}</p>
          {#if gridSaved}
            <div class="row">
              <p class="grow small">{tc.steamGridDbSaved}</p>
              <button type="button" class="ghost" onclick={() => setGridKey(null)}>{tc.steamGridDbRemove}</button>
            </div>
          {:else}
            <form
              class="copy-row"
              onsubmit={(event) => {
                event.preventDefault();
                setGridKey(gridKey);
              }}
            >
              <input
                id="steamgriddb"
                type="text"
                bind:value={gridKey}
                autocomplete="off"
                spellcheck="false"
                aria-label={tc.steamGridDbLabel}
                placeholder={tc.steamGridDbLabel}
              />
              <button type="submit" disabled={!gridKey.trim()}>{tc.save}</button>
            </form>
          {/if}
          {#if gridError}<p class="error small" role="alert">{gridError}</p>{/if}
        </div>
        <Updates />
        <div class="stack tight">
          <button onclick={() => exportDiagnostic()}>
            <Icon name="folder" />
            {t.exportDiagnostic}
          </button>
          <p class="muted small">{t.exportDiagnosticHelp}</p>
        </div>
        <button onclick={() => api.openDataFolder().catch((e) => showToast({ message: errorText(e), error: true }))}>
          <Icon name="folder" />
          {t.openDataFolder}
        </button>
        <p class="muted small">{settings.attribution}</p>
        <p class="muted small">{t.appVersion(settings.appVersion)}</p>
      </div>
    </details>
  {/if}
</main>

{#if removingOptions}
  <Confirm
    title={t.removeOptionsTitle}
    body={t.removeOptionsBody}
    confirmLabel={t.removeOptionsConfirm}
    onConfirm={removeOptions}
    onCancel={() => (removingOptions = false)}
  />
{/if}

{#if confirming && settings?.serverName}
  <Confirm
    title={t.unlinkTitle(settings.serverName)}
    body={t.unlinkBody}
    confirmLabel={t.unlink}
    danger
    onConfirm={unlink}
    onCancel={() => (confirming = false)}
  />
{/if}

<style>
  .setting {
    display: flex;
    align-items: center;
    gap: 16px;
  }

  .server-actions {
    flex: none;
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: 4px;
  }

  .setting.column {
    flex-direction: column;
    align-items: stretch;
    gap: 10px;
  }

  .label {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
    font-weight: 400;
    cursor: default;
  }

  h2 {
    color: var(--text);
    font-size: 16px;
  }

  .value {
    font-size: 16px;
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


  .options {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    padding: 4px;
    border-radius: 12px;
    background: var(--bg);
    border: 1px solid var(--line);
  }

  .options label {
    flex: 1 1 120px;
    min-height: 48px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border-radius: 9px;
    cursor: pointer;
    font-weight: 500;
    text-align: center;
    padding: 0 10px;
  }

  .options label.selected {
    background: var(--card);
    box-shadow: 0 1px 3px rgb(0 0 0 / 15%);
    font-weight: 650;
    color: var(--accent);
  }

  .options input {
    position: absolute;
    opacity: 0;
    width: 1px;
    height: 1px;
  }

  .options label:has(input:focus-visible) {
    outline: 3px solid var(--focus);
    outline-offset: 1px;
  }

  .advanced summary {
    padding: 0 8px;
  }

  .advanced .card {
    margin-top: 4px;
  }

  h3 {
    font-size: 15px;
  }

  .tight {
    gap: 6px;
  }

  h3 label {
    font-weight: inherit;
  }

  .copy-row {
    display: flex;
    align-items: flex-start;
    gap: 8px;
  }

  .grow {
    flex: 1;
    min-width: 0;
  }

  .copy-row button {
    flex: none;
  }
</style>
