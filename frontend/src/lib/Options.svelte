<script lang="ts">
    import Popover from '#lib/Popover.svelte';
    import Button from '#lib/button/Button.svelte';
    import SearchBar from '#lib/search_bar/SearchBar.svelte';
    import IconChevronDown from '#icons/IconChevronDown.svelte';
    import { untrack } from 'svelte';

    let {
        ref = $bindable(),
        ariaLabel,
        options = [],
        name,
        value = $bindable(),
        maxHeight = '16rem',
        offsetTop,
        offsetLeft,
        anchored,
        fitViewport,
        placement,
        showTitle = true,
        borderless = false,
        withSearch = false,
        uppercase = false,
        hideScrollbar = false,
        onChange,
        onLeft,
        onRight,
        onUp,
        onDown,
    }: {
        ref?: undefined | HTMLButtonElement;
        ariaLabel: string;
        options: string[] | number[];
        name?: string;
        value?: string | number;
        maxHeight?: string;
        offsetTop?: string;
        offsetLeft?: string;
        anchored?: boolean;
        fitViewport?: boolean;
        placement?: 'above' | 'below';
        showTitle?: boolean;
        borderless?: boolean;
        withSearch?: boolean;
        uppercase?: boolean;
        hideScrollbar?: boolean;
        onChange?: (value: string | number | undefined) => void;
        onLeft?: () => void;
        onRight?: () => void;
        onUp?: () => void;
        onDown?: () => void;
    } = $props();

    $inspect(options).with(() => {
        if (options.length > 0 && typeof options[0] !== typeof value) {
            console.warn("type of 'options' does not match the one of 'value'", options, value);
        }
    });

    let refOptions: undefined | HTMLElement = $state();
    let close: undefined | (() => void) = $state();

    let selected = $state(untrack(() => withSearch) ? -1 : 0);
    let focusSearch: undefined | (() => void) = $state();

    let searchValue = $state('');
    let optionsFiltered = $derived.by(() => {
        if (!withSearch) {
            return options;
        }

        if (typeof value === 'string') {
            return options.filter(opt =>
                (opt as string).toLowerCase().includes(searchValue.toLowerCase()),
            );
        }

        let searchInt = Number.parseInt(searchValue) || value;
        return options.filter(opt => opt === searchInt);
    });

    let isInitialized = false;
    $effect(() => {
        let v = value;
        if (isInitialized) {
            onChange?.(v);
        } else {
            isInitialized = true;
        }
    });

    $effect(() => {
        if (selected === -1) {
            refOptions?.scrollTo({
                top: 0,
                behavior: 'smooth',
            });
        }

        if (withSearch) {
            if (selected < 0 || selected > optionsFiltered.length - 1) {
                selected = -1;
                focusSearch?.();
                return;
            }
        } else {
            if (selected < 0) {
                selected = optionsFiltered.length - 1;
            } else if (selected > optionsFiltered.length - 1) {
                selected = 0;
            }
            focusCurrElem();
        }
    });

    let needsGutter = $state(false);

    function updateGutter() {
        const el = refOptions;
        if (!el) {
            return;
        }

        const count = optionsFiltered.length;
        needsGutter = count > 0 && !hideScrollbar && el.scrollHeight > el.clientHeight + 1;
    }

    $effect(() => {
        updateGutter();
    });

    function focusCurrElem() {
        if (refOptions) {
            let button = refOptions.getElementsByTagName('button')[selected];
            button?.scrollIntoView({ behavior: 'smooth', block: 'center' });
            button?.focus();
        } else {
            console.error('refOptions is undefined');
        }
    }

    function onToggle(newState: string) {
        if (newState === 'open') {
            if (withSearch) {
                selected = -1;
                focusSearch?.();
            } else {
                selected = options.findIndex(opt => opt === value) || 0;
                focusCurrElem();
            }
            updateGutter();
        }
    }

    function onkeydown(ev: KeyboardEvent) {
        let code = ev.code;

        if (code === 'ArrowDown' || code === 'Tab') {
            ev.preventDefault();
            if (hasFilteredItems()) {
                selected += 1;
            }
        } else if (code === 'ArrowUp') {
            ev.preventDefault();
            if (hasFilteredItems()) {
                selected -= 1;
            }
        } else if (code === 'Enter') {
            if (selected > -1) {
                select(ev, optionsFiltered[selected]);
            } else if (selected === -1 && optionsFiltered.length === 1) {
                select(ev, optionsFiltered[0]);
            }
        }
    }

    function hasFilteredItems() {
        if (optionsFiltered.length > 0) {
            return true;
        }
        selected = -1;
        return false;
    }

    function select(ev: Event, option: string | number) {
        ev.preventDefault();
        value = option;
        searchValue = '';

        setTimeout(() => {
            close?.();
        }, 20);
    }
</script>

<Popover
    bind:ref
    ariaLabel={ariaLabel || value?.toString() || 'Options'}
    roleButton="combobox"
    btnInvisible
    bind:close
    {offsetTop}
    {offsetLeft}
    {anchored}
    {fitViewport}
    {placement}
    {onToggle}
    {onLeft}
    {onRight}
    {onUp}
    {onDown}
>
    {#snippet button()}
        <div class="btn admin-select-trigger" data-border={!borderless}>
            <div class="btnText" class:uppercase title={showTitle ? ariaLabel : undefined}>
                {value}
            </div>
            <IconChevronDown width=".8rem" />
        </div>
    {/snippet}

    <div role="listbox" tabindex="0" class="popover" style:max-height={maxHeight} {onkeydown}>
        {#if withSearch}
            <SearchBar
                bind:value={searchValue}
                bind:focus={focusSearch}
                onFocus={() => (selected = -1)}
            />
        {/if}

        <div
            bind:this={refOptions}
            class="popoverOptions"
            class:hide-scrollbar={hideScrollbar}
            class:needs-gutter={needsGutter}
        >
            {#each optionsFiltered as option, i}
                <Button invisible invisibleOutline onclick={ev => select(ev, option)}>
                    <div
                        class="optPopover"
                        class:uppercase
                        aria-selected={value === option}
                        data-focus={selected === i}
                    >
                        {option}
                    </div>
                </Button>
            {/each}
        </div>
    </div>
    <input type="hidden" {name} aria-hidden="true" bind:value />
</Popover>

<style>
    .btn {
        padding: 0.15rem;
        display: inline-flex;
        color: hsl(var(--text));
        border-radius: var(--border-radius);
        font-weight: normal;
        font-size: 0.9rem;
        transition: all 150ms;
    }

    .btn[data-border='true'] {
        padding: 0.15rem 0.33rem 0.3rem 0.5rem;
        border: 1px solid hsla(var(--text) / 0.2);
        border-radius: var(--border-radius);
    }

    .uppercase {
        text-transform: uppercase;
    }

    .btnText {
        margin: 0 0.25rem;
        text-wrap: nowrap;
    }

    .btn:hover {
        color: hsl(var(--action));
    }

    .optPopover {
        width: 100%;
        text-align: left;
        padding: 0.25rem 0.7rem;
        overflow-wrap: anywhere;
        color: hsl(var(--text));
        font-weight: normal;
        border-radius: var(--border-radius);
        cursor: pointer;
        transition: all 150ms;
    }

    .optPopover[aria-selected='true'] {
        color: hsl(var(--text-high));
    }

    .optPopover:hover {
        color: hsl(var(--action));
    }

    .optPopover[data-focus='true'] {
        color: hsl(var(--action));
        background: hsl(var(--bg-high));
    }

    .popover {
        display: flex;
        flex-direction: column;
        inline-size: max-content;
        max-inline-size: calc(100dvw - 2rem);
    }

    .popoverOptions {
        display: flex;
        flex-direction: column;
        min-block-size: 0;
        overflow: auto;
    }

    /* only reserve the gutter while a bar is actually rendered, short lists hug content */
    .popoverOptions.needs-gutter {
        scrollbar-gutter: stable;
    }

    .popoverOptions.hide-scrollbar {
        scrollbar-width: none;
    }

    .popoverOptions.hide-scrollbar::-webkit-scrollbar {
        display: none;
    }

    :global(.ui-shell) .admin-select-trigger:not(:global(.branding-preview *)) {
        display: inline-flex;
        align-items: center;
        justify-content: space-between;
        gap: 10px;
        min-height: var(--ui-option-height, 36px);
        padding: var(--ui-option-padding, 0 12px);
        border: 1px solid transparent;
        border-radius: var(--border-radius);
        font-family: inherit;
        font-size: var(--ui-control-font-size);
        font-weight: var(--ui-option-font-weight, 500);
        line-height: var(--ui-control-line-height);
        color: var(--ui-text);
        background: transparent;
    }
    :global(.ui-shell) .admin-select-trigger[data-border='true']:not(:global(.branding-preview *)) {
        border-color: var(--ui-outline);
        background: var(--ui-surface);
    }
    :global(.ui-shell) .admin-select-trigger:not(:global(.branding-preview *)) :global(.btnText) {
        margin: 0;
        line-height: var(--ui-control-line-height);
    }
    :global(.ui-shell) .popoverOptions:not(:global(.branding-preview *)) {
        padding: 4px;
    }
    :global(.ui-shell) .popoverOptions:not(:global(.branding-preview *)) :global(.admin-control) {
        width: 100%;
        justify-content: flex-start;
        height: auto;
        min-height: 40px;
        padding: 0;
        border-radius: var(--border-radius);
    }
    :global(.ui-shell)
        .popoverOptions:not(:global(.branding-preview *))
        :global(.admin-control)
        > :global(.children) {
        width: 100%;
        justify-content: flex-start;
    }
    :global(.ui-shell) .optPopover:not(:global(.branding-preview *)) {
        width: 100%;
        padding: 10px 12px;
        text-align: left;
        border-radius: var(--border-radius);
        font-size: 14px;
        line-height: 20px;
    }
    :global(.ui-shell) .optPopover[aria-selected='true']:not(:global(.branding-preview *)) {
        background: var(--ui-tonal);
        color: var(--ui-primary);
    }
</style>
