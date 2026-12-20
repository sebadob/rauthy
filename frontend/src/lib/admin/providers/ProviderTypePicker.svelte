<script module lang="ts">
    export type ProviderMode = 'OIDC' | 'Auto' | 'Custom' | 'Apple' | 'GitHub' | 'Google';
</script>

<script lang="ts">
    import { tick, type Component } from 'svelte';
    import type { IconProps } from '#icons/props.ts';
    import IconGlobe from '#icons/IconGlobe.svelte';
    import IconLink from '#icons/IconLink.svelte';
    import IconAdjustments from '#icons/IconAdjustments.svelte';
    import IconCircleStack from '#icons/IconCircleStack.svelte';
    import IconBrandApple from '#icons/IconBrandApple.svelte';
    import IconBrandGitHub from '#icons/IconBrandGitHub.svelte';
    import IconBrandGoogle from '#icons/IconBrandGoogle.svelte';
    import IconMagnify from '#icons/IconMagnify.svelte';
    import { useI18nAdmin } from '#state/i18n_admin.svelte.ts';

    let { value = $bindable('OIDC') }: { value: ProviderMode } = $props();

    let ta = useI18nAdmin();

    interface Item {
        mode: ProviderMode;
        label: string;
        desc: string;
        icon: Component<IconProps>;
        kind?: string;
    }

    let generic: Item[] = $derived.by(() => {
        let c = ta.providers.config;
        return [
            { mode: 'OIDC', label: c.modeOidc, desc: c.modeOidcDesc, icon: IconGlobe },
            { mode: 'Auto', label: c.modeAuto, desc: c.modeAutoDesc, icon: IconLink },
            { mode: 'Custom', label: c.modeCustom, desc: c.modeCustomDesc, icon: IconAdjustments },
        ];
    });

    // A new preset is one entry here plus its mode in `ProviderAddNew`.
    let presets: Item[] = $derived.by(() => {
        let c = ta.providers.config;
        return [
            {
                mode: 'Apple',
                label: 'Apple',
                desc: c.modeAppleDesc,
                icon: IconBrandApple,
                kind: c.kindFixed,
            },
            {
                mode: 'GitHub',
                label: 'GitHub',
                desc: c.modeGithubDesc,
                icon: IconBrandGitHub,
                kind: c.kindOauth,
            },
            {
                mode: 'Google',
                label: 'Google',
                desc: c.modeGoogleDesc,
                icon: IconBrandGoogle,
                kind: c.kindFixed,
            },
        ];
    });

    // The Presets tab shows the search list, the other tabs hide it. Once a preset is picked,
    // the list folds into a summary row until "Change" opens it again.
    let pickedPreset = $derived(presets.find(p => p.mode === value));
    let lastPreset: ProviderMode = $state('GitHub');
    let listOpen = $state(true);
    let search = $state('');
    let presetsShown = $derived.by(() => {
        let q = search.trim().toLowerCase();
        return q ? presets.filter(p => p.label.toLowerCase().includes(q)) : presets;
    });

    let refTabs: HTMLButtonElement[] = $state([]);
    let refRows: Record<string, HTMLButtonElement> = $state({});
    let refSearch: undefined | HTMLInputElement = $state();
    let refChange: undefined | HTMLButtonElement = $state();

    // the item under the pointer / keyboard focus previews its description
    let peek: undefined | ProviderMode = $state();
    let hint = $derived([...generic, ...presets].find(i => i.mode === (peek ?? value))?.desc ?? '');

    $effect(() => {
        if (pickedPreset) lastPreset = pickedPreset.mode;
    });

    async function openList() {
        listOpen = true;
        await tick();
        refSearch?.focus();
    }

    async function openPresets() {
        value = lastPreset;
        await openList();
    }

    async function pickPreset(mode: ProviderMode) {
        value = mode;
        listOpen = false;
        search = '';
        peek = undefined;
        await tick();
        refChange?.focus();
    }

    function selectTab(idx: number) {
        if (idx < generic.length) {
            value = generic[idx].mode;
        } else {
            openPresets();
        }
    }

    function onKeydownTab(ev: KeyboardEvent, idx: number) {
        // 3 generic modes + the Presets tab
        let count = generic.length + 1;
        let next: number;
        switch (ev.key) {
            case 'ArrowRight':
            case 'ArrowDown':
                next = (idx + 1) % count;
                break;
            case 'ArrowLeft':
            case 'ArrowUp':
                next = (idx - 1 + count) % count;
                break;
            case 'Home':
                next = 0;
                break;
            case 'End':
                next = count - 1;
                break;
            default:
                return;
        }
        ev.preventDefault();
        selectTab(next);
        refTabs[next]?.focus();
    }

    function onKeydownRow(ev: KeyboardEvent, mode: ProviderMode) {
        let idx = presetsShown.findIndex(p => p.mode === mode);
        let next: number;
        if (ev.key === 'ArrowDown') {
            next = Math.min(idx + 1, presetsShown.length - 1);
        } else if (ev.key === 'ArrowUp') {
            if (idx === 0) {
                ev.preventDefault();
                refSearch?.focus();
                return;
            }
            next = idx - 1;
        } else {
            return;
        }
        ev.preventDefault();
        value = presetsShown[next].mode;
        refRows[value]?.focus();
    }

    function onKeydownSearch(ev: KeyboardEvent) {
        if (ev.key === 'ArrowDown' && presetsShown.length > 0) {
            ev.preventDefault();
            refRows[presetsShown[0].mode]?.focus();
        } else if (ev.key === 'Enter' && presetsShown.length > 0) {
            ev.preventDefault();
            pickPreset(presetsShown[0].mode);
        } else if (ev.key === 'Escape' && pickedPreset) {
            // fold the list instead of closing the dialog
            ev.preventDefault();
            ev.stopPropagation();
            listOpen = false;
        }
    }
</script>

<div class="picker" role="presentation" onpointerleave={() => (peek = undefined)}>
    <div class="tabs" role="radiogroup" aria-label={ta.providers.config.mode}>
        {#each generic as item, idx (item.mode)}
            {@const selected = item.mode === value}
            <button
                bind:this={refTabs[idx]}
                type="button"
                role="radio"
                aria-checked={selected}
                aria-describedby={selected ? 'provider-mode-hint' : undefined}
                tabindex={selected ? 0 : -1}
                class:selected
                onclick={() => (value = item.mode)}
                onkeydown={ev => onKeydownTab(ev, idx)}
                onpointerenter={() => (peek = item.mode)}
                onfocus={() => (peek = item.mode)}
                onblur={() => (peek = undefined)}
            >
                <item.icon width="1rem" opacity={1} />
                <span class="label">{item.label}</span>
            </button>
        {/each}
        <button
            bind:this={refTabs[generic.length]}
            type="button"
            role="radio"
            aria-checked={!!pickedPreset}
            tabindex={pickedPreset ? 0 : -1}
            class:selected={!!pickedPreset}
            onclick={openPresets}
            onkeydown={ev => onKeydownTab(ev, generic.length)}
            onpointerenter={() => (peek = undefined)}
        >
            <IconCircleStack width="1rem" opacity={1} />
            <span class="label">{ta.providers.config.modePresets}</span>
        </button>
    </div>

    {#if pickedPreset && !listOpen}
        <div class="picked">
            <pickedPreset.icon width="1.1rem" opacity={1} />
            <span class="label">{pickedPreset.label}</span>
            <span class="kind">· {pickedPreset.kind}</span>
            <span class="spacer"></span>
            <button bind:this={refChange} type="button" class="link" onclick={openList}>
                {ta.providers.config.modeChange}
            </button>
            <button
                type="button"
                class="link clear"
                aria-label={ta.providers.config.modeClear}
                onclick={() => (value = 'OIDC')}
            >
                ✕
            </button>
        </div>
    {:else if pickedPreset}
        <div class="listbox">
            <label class="search">
                <IconMagnify width="1rem" />
                <input
                    bind:this={refSearch}
                    type="search"
                    placeholder={ta.providers.config.modeSearch}
                    aria-label={ta.providers.config.modeSearch}
                    bind:value={search}
                    onkeydown={onKeydownSearch}
                />
            </label>
            <div class="rows" role="radiogroup" aria-label={ta.providers.config.modePresets}>
                {#each presetsShown as item (item.mode)}
                    {@const selected = item.mode === value}
                    <button
                        bind:this={refRows[item.mode]}
                        type="button"
                        role="radio"
                        aria-checked={selected}
                        tabindex={selected ? 0 : -1}
                        class="row"
                        class:selected
                        onclick={() => pickPreset(item.mode)}
                        onkeydown={ev => onKeydownRow(ev, item.mode)}
                        onpointerenter={() => (peek = item.mode)}
                        onfocus={() => (peek = item.mode)}
                        onblur={() => (peek = undefined)}
                    >
                        <item.icon width="1.1rem" opacity={1} />
                        <span class="label">{item.label}</span>
                        <span class="kind">{item.kind}</span>
                    </button>
                {:else}
                    <div class="empty">{ta.providers.config.modeNoMatch}</div>
                {/each}
            </div>
        </div>
    {/if}

    <p id="provider-mode-hint" class="hint" class:peek={peek && peek !== value} aria-live="polite">
        {hint}
    </p>
</div>

<style>
    .picker {
        display: flex;
        flex-direction: column;
        gap: 0.5rem;
        /* clears the dialog close button in the top right corner */
        margin: 1.5rem 0 1.25rem;
    }

    .tabs {
        display: grid;
        grid-template-columns: repeat(4, 1fr);
        gap: 0.2rem;
        padding: 0.2rem;
        border: 1px solid var(--ui-outline);
        border-radius: calc(var(--border-radius) + 0.2rem);
        background: hsl(var(--bg-high));
    }

    button {
        min-width: 0;
        display: flex;
        align-items: center;
        gap: 0.4rem;
        border: 1px solid transparent;
        border-radius: var(--border-radius);
        background: transparent;
        color: var(--ui-muted);
        font: inherit;
        cursor: pointer;
        transition:
            background-color 120ms ease,
            color 120ms ease,
            border-color 120ms ease,
            box-shadow 120ms ease;
    }

    button:hover:not(.selected) {
        background: var(--ui-hover);
        color: var(--ui-text);
    }

    button:focus-visible {
        outline: 2px solid var(--ui-primary);
        outline-offset: 1px;
    }

    button.selected,
    .picked {
        background: var(--ui-surface);
        border-color: hsl(var(--action) / 0.45);
        color: hsl(var(--action));
        box-shadow: 0 1px 3px hsl(var(--text) / 0.12);
    }

    .tabs button {
        justify-content: center;
        padding: 0.4rem 0.5rem;
    }

    .label {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font-size: 0.8rem;
        font-weight: 500;
        line-height: 1.1rem;
    }

    button.selected .label,
    .picked .label {
        color: var(--ui-text);
    }

    .kind {
        font-size: 0.7rem;
        color: var(--ui-muted);
    }

    .picked {
        display: flex;
        align-items: center;
        gap: 0.5rem;
        min-height: 2.4rem;
        padding: 0 0.4rem 0 0.65rem;
        border: 1px solid hsl(var(--action) / 0.45);
        border-radius: calc(var(--border-radius) + 0.2rem);
    }

    .spacer {
        flex: 1;
    }

    .link {
        padding: 0.25rem 0.5rem;
        font-size: 0.78rem;
        color: hsl(var(--action));
    }

    .link.clear {
        color: var(--ui-muted);
    }

    .listbox {
        border: 1px solid var(--ui-outline);
        border-radius: calc(var(--border-radius) + 0.2rem);
        overflow: hidden;
    }

    .search {
        display: flex;
        align-items: center;
        gap: 0.5rem;
        padding: 0 0.65rem;
        border-bottom: 1px solid var(--ui-outline);
        color: var(--ui-muted);
    }

    .search input {
        flex: 1;
        min-width: 0;
        height: 2.2rem;
        border: 0;
        background: transparent;
        color: var(--ui-text);
        font: inherit;
        font-size: 0.85rem;
        outline: none;
    }

    .rows {
        display: flex;
        flex-direction: column;
        gap: 0.15rem;
        /* about four rows, then it scrolls */
        max-height: 9.5rem;
        overflow-y: auto;
        padding: 0.25rem;
    }

    .row {
        width: 100%;
        padding: 0.35rem 0.5rem;
        text-align: left;
    }

    .row .label {
        flex: 1;
    }

    .empty {
        padding: 0.6rem;
        font-size: 0.8rem;
        color: var(--ui-muted);
    }

    .hint {
        /* reserve three lines, so switching between descriptions does not move the form */
        min-height: 3.75rem;
        margin: 0;
        padding: 0 0.2rem;
        font-size: 0.82rem;
        line-height: 1.25rem;
        color: var(--ui-muted);
        transition: color 120ms ease;
    }

    .hint.peek {
        color: var(--ui-text);
    }

    @media (prefers-reduced-motion: reduce) {
        button,
        .hint {
            transition: none;
        }
    }
</style>
