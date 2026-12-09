<script lang="ts">
  import { t } from '../lib/strings';

  let {
    title,
    body,
    confirmLabel,
    danger = false,
    onConfirm,
    onCancel,
  }: {
    title: string;
    body: string;
    confirmLabel: string;
    danger?: boolean;
    onConfirm: () => void;
    onCancel: () => void;
  } = $props();

  let dialog: HTMLDialogElement;

  $effect(() => {
    dialog.showModal();
  });
</script>

<dialog bind:this={dialog} oncancel={onCancel} aria-labelledby="confirm-title" aria-describedby="confirm-body">
  <div class="stack">
    <h1 id="confirm-title">{title}</h1>
    <p class="muted" id="confirm-body">{body}</p>
    <div class="actions end">
      <button onclick={onCancel}>{t.cancel}</button>
      <button class:danger class:primary={!danger} onclick={onConfirm}>{confirmLabel}</button>
    </div>
  </div>
</dialog>

<style>
  dialog {
    width: min(460px, calc(100vw - 32px));
    border: 1px solid var(--line);
    border-radius: 14px;
    padding: 20px;
    background: var(--card);
    color: var(--text);
  }

  dialog::backdrop {
    background: rgb(0 0 0 / 45%);
  }

  .end {
    justify-content: flex-end;
    margin-top: 8px;
  }
</style>
