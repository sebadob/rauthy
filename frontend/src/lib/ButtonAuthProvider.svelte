<script lang="ts">
    import Button from '#lib/button/Button.svelte';
    import type { AuthProviderTemplate } from '#api/templates/AuthProvider.ts';
    import { useTheme } from '#state/theme.svelte.ts';
    import { themedLogoUrl } from '#utils/helpers.ts';

    let {
        ariaLabel,
        provider,
        onclick,
        isLoading,
        isDisabled,
    }: {
        ariaLabel: string;
        provider: AuthProviderTemplate;
        onclick: (providerId: string) => void;
        isLoading: boolean;
        isDisabled?: boolean;
    } = $props();

    let theme = useTheme();
    let showIcon = $state(false);
</script>

<Button {ariaLabel} level={2} onclick={() => onclick(provider.id)} {isLoading} {isDisabled}>
    <div class="inline">
        {#if theme.isDark() !== undefined}
            <img
                src={themedLogoUrl(
                    `/auth/v1/providers/${provider.id}/img`,
                    theme.isDark(),
                    provider.updated,
                    provider.updated_dark,
                )}
                alt="Provider Logo"
                width="20"
                height="20"
                aria-hidden={!showIcon}
                onload={() => (showIcon = true)}
            />
        {/if}
        <span class="name">
            {provider.name}
        </span>
    </div>
</Button>

<style>
    img {
        transform: translateY(0.15rem);
    }

    img[aria-hidden='true'] {
        display: none;
    }

    .inline {
        display: flex;
        justify-content: center;
        gap: 0.5rem;
    }

    .name {
        margin-bottom: -0.1rem;
    }
</style>
