<script lang="ts">
  import { onMount } from 'svelte';

  import Dashboard from './components/Dashboard.svelte';
  import FirstRun from './components/FirstRun.svelte';
  import GamePage from './components/GamePage.svelte';
  import Review from './components/Review.svelte';
  import Settings from './components/Settings.svelte';
  import Setup from './components/Setup.svelte';
  import Toast from './components/Toast.svelte';
  import { api, errorText, on, type StatusView } from './lib/api';
  import { installKeyboard } from './lib/keys';
  import { t } from './lib/strings';
  import { applyTheme } from './lib/theme';

  type Route =
    | { name: 'loading' }
    | { name: 'setup' }
    | { name: 'first-run' }
    | { name: 'dashboard' }
    | { name: 'game'; key: string }
    | { name: 'review'; key: string; from: Route }
    | { name: 'settings'; from: Route };

  let status = $state<StatusView | null>(null);
  let route = $state<Route>({ name: 'loading' });
  let failure = $state('');

  function home(current: StatusView): Route {
    if (!current.linked) return { name: 'setup' };
    if (current.health === 'setup') return { name: 'first-run' };
    return { name: 'dashboard' };
  }

  function go(next: Route) {
    route = next;
    window.scrollTo(0, 0);
  }

  function back() {
    if (route.name === 'game') go({ name: 'dashboard' });
    else if (route.name === 'settings' || route.name === 'review') go(route.from);
  }

  async function relink() {
    try {
      await api.unlink();
      go({ name: 'setup' });
    } catch (error) {
      failure = errorText(error);
    }
  }

  onMount(() => {
    const stopKeys = installKeyboard(back);
    const unlisten = on<StatusView>('status', (next) => {
      status = next;
      if (!next.linked && route.name !== 'setup' && route.name !== 'loading') go({ name: 'setup' });
    });
    Promise.all([api.getStatus(), api.getSettings()])
      .then(([current, settings]) => {
        applyTheme(settings.theme);
        status = current;
        go(home(current));
      })
      .catch((error) => (failure = errorText(error)));
    return () => {
      stopKeys();
      unlisten.then((stop) => stop());
    };
  });
</script>

{#if failure}
  <main class="page"><p class="notice danger">{failure}</p></main>
{:else if route.name === 'loading' || !status}
  <main class="page loading" aria-busy="true"><span class="spinner large"></span><span class="sr-only">{t.loading}</span></main>
{:else if route.name === 'setup'}
  <Setup onLinked={() => go({ name: 'first-run' })} />
{:else if route.name === 'first-run'}
  <FirstRun onDone={() => go({ name: 'dashboard' })} onSettings={() => go({ name: 'settings', from: route })} />
{:else if route.name === 'dashboard'}
  <Dashboard
    {status}
    onOpenGame={(key) => go({ name: 'game', key })}
    onOpenReview={(key) => go({ name: 'review', key, from: { name: 'dashboard' } })}
    onSettings={() => go({ name: 'settings', from: { name: 'dashboard' } })}
    onRelink={relink}
  />
{:else if route.name === 'game'}
  {@const game = route}
  {#key game.key}
    <GamePage key={game.key} onBack={back} onReview={() => go({ name: 'review', key: game.key, from: game })} />
  {/key}
{:else if route.name === 'review'}
  {@const review = route}
  {#key review.key}
    <Review key={review.key} onBack={back} onDone={() => go({ name: 'game', key: review.key })} />
  {/key}
{:else if route.name === 'settings'}
  <Settings onBack={back} onUnlinked={() => go({ name: 'setup' })} />
{/if}

<Toast />

<style>
  .loading {
    align-items: center;
    justify-content: center;
    min-height: 60vh;
  }
</style>
