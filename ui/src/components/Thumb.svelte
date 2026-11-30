<script lang="ts">
  import { hue, initial } from '../lib/format';

  let { name, size = 44 }: { name: string; size?: number } = $props();
</script>

<span
  class="thumb"
  aria-hidden="true"
  style:width="{size}px"
  style:height="{size}px"
  style:font-size="{Math.round(size * 0.45)}px"
  style:--h={hue(name)}
>
  {initial(name)}
</span>

<style>
  .thumb {
    flex: none;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border-radius: 10px;
    background: hsl(var(--h) var(--thumb-s) var(--thumb-l));
    color: #fff;
    font-weight: 700;
    letter-spacing: -0.02em;
  }
</style>
