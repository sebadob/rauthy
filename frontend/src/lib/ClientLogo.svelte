<script lang="ts">
    import RauthyLogo from '#lib/RauthyLogo.svelte';
    import { useTheme } from '#state/theme.svelte.ts';
    import { themedLogoUrl } from '#utils/helpers.ts';

    let {
        clientId,
        updated,
        updatedDark,
    }: {
        clientId: string | undefined;
        updated: undefined | number;
        updatedDark: undefined | number;
    } = $props();

    let theme = useTheme();
    let failedSrc = $state<string>();
    let src = $derived.by(() => {
        if (!clientId) return undefined;

        return themedLogoUrl(
            `/auth/v1/clients/${clientId}/logo`,
            theme.isDark(),
            updated,
            updatedDark,
        );
    });
    let showDefault = $derived(!src || failedSrc === src);
    // The theme is only known after hydration. Waiting for it avoids loading the wrong logo first.
    let isThemeKnown = $derived(theme.isDark() !== undefined);
</script>

<div class="logo" class:default={showDefault}>
    {#if showDefault}
        <RauthyLogo width="100%" />
    {:else if isThemeKnown}
        <img {src} alt="Client Logo" onerror={() => (failedSrc = src)} />
    {/if}
</div>

<style>
    .logo {
        margin: 0 0.25rem;
        height: 84px;
        max-width: 100%;
        display: flex;
        justify-content: center;
        align-items: center;
    }

    .logo.default {
        width: 84px;
    }

    img {
        height: 100%;
        max-width: 100%;
        object-fit: contain;
    }
</style>
