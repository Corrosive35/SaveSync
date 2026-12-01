<script lang="ts">
  import { coverSrc, coverVersions } from '../lib/covers.svelte';
  import { hue, initial } from '../lib/format';

  let { name, key = null, size = 56 }: { name: string; key?: string | null; size?: number } = $props();

  let failed = $state('');
  let loaded = $state('');
  const width = $derived(Math.round((size * 2) / 3));
  const src = $derived(
    key ? coverSrc(key, name, coverVersions.all * 1000 + (coverVersions.byKey[key] ?? 0)) : '',
  );
</script>

<span
  class="thumb"
  class:covered={src && loaded === src}
  aria-hidden="true"
  style:width="{width}px"
  style:height="{size}px"
  style:font-size="{Math.round(width * 0.55)}px"
  style:--h={hue(name)}
>
  {initial(name)}
  {#if src && failed !== src}
    <img
      {src}
      alt=""
      loading="lazy"
      decoding="async"
      onload={() => (loaded = src)}
      onerror={() => (failed = src)}
    />
  {/if}
</span>

<style>
  .thumb {
    position: relative;
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    overflow: hidden;
    border-radius: 8px;
    background: hsl(var(--h) var(--thumb-s) var(--thumb-l));
    color: #fff;
    font-weight: 700;
    letter-spacing: -0.02em;
  }

  .thumb.covered {
    box-shadow: 0 0 0 1px var(--line);
  }

  img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
    opacity: 0;
    transition: opacity 0.2s;
  }

  .covered img {
    opacity: 1;
  }
</style>
