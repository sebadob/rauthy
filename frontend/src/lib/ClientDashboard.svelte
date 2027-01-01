<script lang="ts">
    import type { DashboardClientResponse } from '#api/types/clients.ts';
    import RauthyLogo from '#lib/RauthyLogo.svelte';
    import { useTheme } from '#state/theme.svelte.ts';
    import { themedLogoUrl } from '#utils/helpers.ts';
    import SearchBar from '#lib/search_bar/SearchBar.svelte';

    let {
        clients,
        standalone = false,
    }: { clients: DashboardClientResponse[]; standalone?: boolean } = $props();

    let theme = useTheme();
    let searchValue = $state('');
    let dashboardElement = $state<HTMLDivElement>();
    let heightBeforeSearch = $state<number>();
    let lockedHeight = $state<string>();

    // Search only earns its place once the list is long enough to actually need filtering.
    let showSearch = $derived(clients.length > 20);

    function tileHref(c: DashboardClientResponse): string | undefined {
        return c.client_uri.startsWith('https://') ? c.client_uri : undefined;
    }

    let sorted = $derived.by(() =>
        [...clients].sort((a, b) => (a.name ?? a.id).localeCompare(b.name ?? b.id)),
    );

    let filtered = $derived.by(() => {
        let q = searchValue.trim().toLowerCase();
        if (!q) {
            return sorted;
        }
        return sorted.filter(
            c =>
                (c.name ?? '').toLowerCase().includes(q) ||
                c.id.toLowerCase().includes(q) ||
                c.client_uri.toLowerCase().includes(q),
        );
    });

    function captureDashboardHeight() {
        if (dashboardElement) {
            heightBeforeSearch = dashboardElement.getBoundingClientRect().height;
        }
    }

    $effect(() => {
        if (searchValue.trim() === '') {
            lockedHeight = undefined;
            return;
        }
        if (heightBeforeSearch !== undefined) {
            lockedHeight = `${heightBeforeSearch}px`;
        }
    });
</script>

<div class="dashboard" class:standalone bind:this={dashboardElement} style:height={lockedHeight}>
    {#if showSearch}
        <SearchBar bind:value={searchValue} onFocus={captureDashboardHeight} />
    {/if}
    {#snippet tileContent(c: DashboardClientResponse)}
        {#if c.logo_updated !== undefined || (theme.isDark() && c.logo_updated_dark !== undefined)}
            {#if theme.isDark() !== undefined}
                <img
                    src={themedLogoUrl(
                        `/auth/v1/clients/${c.id}/logo`,
                        theme.isDark(),
                        c.logo_updated,
                        c.logo_updated_dark,
                    )}
                    alt=""
                />
            {/if}
        {:else}
            <RauthyLogo width="4.5rem" />
        {/if}
        <span class="name">{c.name ?? c.id}</span>
    {/snippet}

    <ul class="grid">
        {#each filtered as c (c.id)}
            {@const href = tileHref(c)}
            <li>
                {#if href}
                    <a class="tile" {href} target="_blank" rel="noopener noreferrer">
                        {@render tileContent(c)}
                    </a>
                {:else}
                    <span class="tile">{@render tileContent(c)}</span>
                {/if}
            </li>
        {/each}
    </ul>
</div>

<style>
    .dashboard {
        display: flex;
        flex: 0 1 auto;
        flex-direction: column;
        align-items: flex-start;
        align-self: stretch;
        gap: var(--ui-space);
        min-width: 0;
        width: max-content;
        max-width: 100%;
        border-left: 1px solid var(--ui-outline);
        padding-left: 1.5rem;
    }

    .dashboard.standalone {
        border: 0;
        padding: 0;
    }

    .grid {
        display: flex;
        flex-wrap: wrap;
        gap: 1rem;
        min-width: 0;
        width: max-content;
        max-width: 100%;
        max-height: calc(100dvh - 15rem);
        margin: 0;
        padding: 0;
        list-style: none;
        overflow-y: auto;
        scrollbar-color: hsl(var(--bg-high)) var(--ui-surface);
    }

    .grid::-webkit-scrollbar-track {
        background: var(--ui-surface);
    }

    .grid > li {
        flex: 0 0 8rem;
        margin-left: 0;
        text-align: center;
    }

    .grid .tile {
        display: grid;
        justify-items: center;
        gap: 0.5rem;
        padding: 0.75rem;
        border-radius: var(--border-radius);
        color: var(--ui-text);
        text-decoration: none;
        transition:
            background-color 120ms,
            border-color 120ms;
    }

    .grid a.tile:hover {
        background: var(--ui-hover);
    }

    img {
        width: 4.5rem;
        height: 4.5rem;
        border-radius: var(--border-radius);
        object-fit: contain;
    }

    .name {
        max-width: 100%;
        font-size: var(--ui-control-font-size);
        line-height: var(--ui-control-line-height);
        font-weight: 600;
        white-space: normal;
    }
    .dashboard :global(.admin-search .clear-slot) {
        display: flex;
        align-items: center;
        flex: none;
    }

    .dashboard :global(.admin-search .clear-slot.empty) {
        visibility: hidden;
    }

    .dashboard :global(.admin-search .btnDelete) {
        position: static;
        top: auto;
        right: auto;
    }

    .dashboard :global(.admin-search .backspace) {
        display: flex;
        bottom: auto;
    }

    @media (width < 800px) {
        .dashboard {
            border-left: 0;
            padding-left: 0;
            border-top: 1px solid var(--ui-outline);
            padding-top: 1.5rem;
        }
    }
</style>
