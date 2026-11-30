<script lang="ts">
  import type { Snippet } from 'svelte';

  import { t } from '../lib/strings';
  import Icon from './Icon.svelte';

  let {
    title,
    onBack,
    end,
  }: { title: string; onBack?: () => void; end?: Snippet } = $props();
</script>

<header class="bar">
  <div class="inner">
    {#if onBack}
      <button class="ghost icon" onclick={onBack} aria-label={t.back} title={t.back}>
        <Icon name="back" size={22} />
      </button>
    {:else}
      <img class="logo" src="/icon.svg" alt="" width="28" height="28" />
    {/if}
    <h1 class="title">{title}</h1>
    {#if end}{@render end()}{/if}
  </div>
</header>

<style>
  .bar {
    position: sticky;
    top: 0;
    z-index: 5;
    background: var(--card);
    border-bottom: 1px solid var(--line);
  }

  .inner {
    max-width: 680px;
    margin: 0 auto;
    display: flex;
    align-items: center;
    gap: 10px;
    min-height: 64px;
    padding: 8px 8px 8px 16px;
  }

  .logo {
    display: block;
    margin: 0 4px;
  }

  .title {
    flex: 1;
    min-width: 0;
    font-size: 19px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .icon {
    width: 48px;
    padding: 0;
    color: var(--text);
  }
</style>
