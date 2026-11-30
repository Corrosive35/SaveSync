<script lang="ts">
  import { hideToast, toasts } from '../lib/toast.svelte';
  import { t } from '../lib/strings';
  import Icon from './Icon.svelte';
</script>

{#if toasts.current}
  {@const toast = toasts.current}
  <div class="toast" class:error={toast.error} role="status" aria-live="polite">
    {#if !toast.error}<Icon name="check" />{/if}
    <span class="message">{toast.message}</span>
    {#if toast.action}
      {@const action = toast.action}
      <button
        class="action"
        onclick={() => {
          hideToast();
          action.run();
        }}
      >
        <Icon name="undo" size={18} />
        {action.label}
      </button>
    {:else}
      <button class="action" onclick={hideToast} aria-label={t.close}>{t.close}</button>
    {/if}
  </div>
{/if}

<style>
  .toast {
    position: fixed;
    left: 50%;
    bottom: 20px;
    transform: translateX(-50%);
    z-index: 20;
    width: min(560px, calc(100vw - 32px));
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px 8px 8px 16px;
    border-radius: 12px;
    background: #1f2630;
    color: #f3f5f8;
    box-shadow: 0 8px 24px rgb(0 0 0 / 25%);
  }

  .toast.error {
    background: #5a1d17;
  }

  .message {
    flex: 1;
  }

  .action {
    background: transparent;
    border-color: transparent;
    color: #8ab4ff;
    padding: 0 14px;
  }

  .action:hover {
    background: rgb(255 255 255 / 8%);
  }
</style>
