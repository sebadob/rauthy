<script lang="ts">
    import { useI18nAdmin } from '#state/i18n_admin.svelte.ts';
    import { PATTERN_ALNUM } from '#utils/patterns.ts';
    import Button from '#lib/button/Button.svelte';
    import Input from '#lib/form/Input.svelte';
    import InputArea from '#lib/form/InputArea.svelte';
    import LabeledValue from '#lib/LabeledValue.svelte';
    import type { ProviderAppleRequest } from '#api/types/auth_provider.ts';

    let {
        apple = $bindable(),
        inputWidth,
    }: {
        apple: ProviderAppleRequest;
        inputWidth: string;
    } = $props();

    let ta = useI18nAdmin();
    let t = $derived(ta.providers.config.apple);

    const returnUrl = `${window.location.origin}/auth/v1/providers/form_post`;

    let refFile: undefined | HTMLInputElement = $state();

    // The provider list outlives this form, an unsaved key must not.
    $effect(() => {
        const current = apple;
        return () => {
            current.private_key = undefined;
        };
    });

    async function onFile(event: Event & { currentTarget: HTMLInputElement }) {
        const input = event.currentTarget;
        const file = input.files?.[0];
        if (file) {
            apple.private_key = await file.text();
        }
        input.value = '';
    }
</script>

<Input
    bind:value={apple.team_id}
    autocomplete="off"
    label="Team ID"
    placeholder="Team ID"
    required
    pattern={PATTERN_ALNUM}
    maxLength={48}
    width={inputWidth}
/>
<Input
    bind:value={apple.key_id}
    autocomplete="off"
    label="Key ID"
    placeholder="Key ID"
    required
    pattern={PATTERN_ALNUM}
    maxLength={48}
    width={inputWidth}
/>
<div>
    <InputArea
        bind:value={() => apple.private_key ?? '', key => (apple.private_key = key)}
        label={t.key}
        placeholder="-----BEGIN PRIVATE KEY-----"
        rows={6}
        fontMono
        width={inputWidth}
    />
    <input bind:this={refFile} type="file" accept=".p8" hidden onchange={onFile} />
    <Button level={2} onclick={() => refFile?.click()}>{t.keyFile}</Button>
    <p class="ui-muted-copy">{t.keyDesc}</p>
</div>
<div>
    <LabeledValue label="Return URL" mono copyToClip={returnUrl}>{returnUrl}</LabeledValue>
    <p class="ui-muted-copy">{t.returnUrlDesc}</p>
</div>
