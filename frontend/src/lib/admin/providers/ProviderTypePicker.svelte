<script module lang="ts">
    export type ProviderMode = 'OIDC' | 'Auto' | 'Custom' | 'Apple' | 'GitHub' | 'Google';
</script>

<script lang="ts">
    import IconBrandApple from '#icons/IconBrandApple.svelte';
    import IconBrandGitHub from '#icons/IconBrandGitHub.svelte';
    import IconBrandGoogle from '#icons/IconBrandGoogle.svelte';
    import Button from '#lib/button/Button.svelte';
    import Tabs from '#lib/tabs/Tabs.svelte';
    import { useI18nAdmin } from '#state/i18n_admin.svelte.ts';

    let { value = $bindable('OIDC') }: { value: ProviderMode } = $props();

    let ta = useI18nAdmin();
    let t = $derived(ta.providers.config.mode);

    let generic: { mode: ProviderMode; label: string; desc: string }[] = $derived([
        { mode: 'OIDC', label: t.oidc, desc: t.oidcDesc },
        { mode: 'Auto', label: t.auto, desc: t.autoDesc },
        { mode: 'Custom', label: t.custom, desc: t.customDesc },
    ]);

    // A new preset is one entry here plus its mode in `ProviderAddNew`.
    let presets = $derived([
        { mode: 'GitHub', desc: t.githubDesc, Icon: IconBrandGitHub },
        { mode: 'Google', desc: t.googleDesc, Icon: IconBrandGoogle },
        { mode: 'Apple', desc: t.appleDesc, Icon: IconBrandApple },
    ] as const);

    let isPreset = $derived(presets.some(p => p.mode === value));
    let desc = $derived([...generic, ...presets].find(m => m.mode === value)?.desc);

    function selectedTab() {
        return generic.find(g => g.mode === value)?.label ?? t.presets;
    }

    function selectTab(label: string) {
        let mode = generic.find(g => g.label === label)?.mode;
        if (mode) {
            value = mode;
        } else if (!isPreset) {
            value = presets[0].mode;
        }
    }
</script>

<div class="picker" role="group" aria-label={t.label}>
    <Tabs tabs={[...generic.map(g => g.label), t.presets]} bind:selected={selectedTab, selectTab} />

    {#if isPreset}
        <div class="flex gap-05">
            {#each presets as { mode, Icon } (mode)}
                <Button
                    level={mode === value ? 1 : 2}
                    ariaPressed={mode === value}
                    onclick={() => (value = mode)}
                >
                    <Icon width="1.1rem" color="currentColor" opacity={1} />
                    {mode}
                </Button>
            {/each}
        </div>
    {/if}

    <p aria-live="polite">{desc}</p>
</div>

<style>
    .picker {
        --ui-tabs-margin: 0;
        display: flex;
        flex-direction: column;
        gap: 0.75rem;
        /* clears the dialog close button in the top right corner */
        margin: 1.5rem 0 1.25rem;
    }

    p {
        margin: 0;
    }
</style>
