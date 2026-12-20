<script lang="ts">
    import { useI18nAdmin } from '#state/i18n_admin.svelte.ts';
    import {
        PATTERN_APPLE_ID,
        PATTERN_APPLE_SERVICES_ID,
        PATTERN_CLAIM_VALUE,
        PATTERN_CLIENT_NAME,
        PATTERN_JSON_PATH,
        PATTERN_SCOPE_SPACE,
        PATTERN_URI,
    } from '#utils/patterns.ts';
    import Input from '#lib/form/Input.svelte';
    import InputArea from '#lib/form/InputArea.svelte';
    import InputPassword from '#lib/form/InputPassword.svelte';
    import LabeledValue from '#lib/LabeledValue.svelte';
    import InputCheckbox from '#lib/form/InputCheckbox.svelte';
    import { slide } from 'svelte/transition';
    import type { Snippet } from 'svelte';
    import Section from '#lib/Section.svelte';
    import ProviderClaimMappings from '#lib/admin/providers/blocks/ProviderClaimMappings.svelte';
    import type { AuthProviderType, ClaimMapping } from '#api/types/auth_provider.ts';

    let {
        scope = $bindable(),
        name = $bindable(),

        clientId = $bindable(),
        clientSecret = $bindable(),
        clientSecretBasic = $bindable(),
        clientSecretPost = $bindable(),

        adminClaimPath = $bindable(),
        adminClaimValue = $bindable(),
        mfaClaimPath = $bindable(),
        mfaClaimValue = $bindable(),
        claimMappings = $bindable(),

        usePKCE,
        inputWidth,
        clientControls,

        typ,
        appleTeamId = $bindable(''),
        appleKeyId = $bindable(''),
        applePem = $bindable(''),
        appleKeyStored = false,
        returnUrl,
    }: {
        scope: string;
        name: string;

        clientId: string;
        clientSecret: undefined | string;
        clientSecretBasic: boolean;
        clientSecretPost: boolean;

        adminClaimPath: undefined | string;
        adminClaimValue: undefined | string;
        mfaClaimPath: undefined | string;
        mfaClaimValue: undefined | string;
        claimMappings: undefined | ClaimMapping[];

        usePKCE: boolean;
        inputWidth: string;
        clientControls?: Snippet;

        typ: AuthProviderType;
        // Apple only: its credentials replace the client secret
        appleTeamId?: string;
        appleKeyId?: string;
        // the `.p8` key, only ever sent and never shown again
        applePem?: string;
        // a key is stored already, so an empty input keeps it
        appleKeyStored?: boolean;
        returnUrl?: string;
    } = $props();

    // Upper bound of the backend for a `.p8` key as PEM
    const APPLE_KEY_MAX_LEN = 1024;

    let ta = useI18nAdmin();

    let isApple = $derived(typ === 'apple');

    // Reading a key file is asynchronous. When the provider type changes in the meantime, the
    // key belongs to a form that is gone and must not end up in the next one.
    let keyRead = 0;
    $effect(() => {
        if (typ) {
            keyRead += 1;
        }
    });

    async function onKeyFile(ev: Event & { currentTarget: EventTarget & HTMLInputElement }) {
        let input = ev.currentTarget;
        let file = input.files?.[0];
        if (!file) {
            return;
        }
        let read = keyRead;
        // The file is only read here in the browser. It is sent with the form, like a typed key.
        let pem = file.size <= APPLE_KEY_MAX_LEN ? await file.text() : '';
        input.value = '';
        if (read === keyRead && typ === 'apple') {
            applePem = pem.trim();
        }
    }
</script>

<Section title={ta.providers.config.sections.client}>
    <div class="credentials">
        <div class="fields" class:integrated={!!clientControls}>
            <Input
                bind:value={name}
                autocomplete="off"
                label={ta.providers.config.clientName}
                placeholder={ta.providers.config.clientName}
                description={ta.providers.config.descClientName}
                required
                pattern={PATTERN_CLIENT_NAME}
                width={inputWidth}
            />
            <Input
                bind:value={scope}
                autocomplete="off"
                label="Scope"
                placeholder="openid profile email"
                description={ta.providers.config.descScope}
                required
                pattern={PATTERN_SCOPE_SPACE}
                width={inputWidth}
            />
            {#if isApple}
                <Input
                    bind:value={clientId}
                    autocomplete="off"
                    label={ta.providers.config.appleServicesId}
                    placeholder="com.example.web"
                    description={ta.providers.config.appleServicesIdDesc}
                    required
                    pattern={PATTERN_APPLE_SERVICES_ID}
                    width={inputWidth}
                />
                <Input
                    bind:value={appleTeamId}
                    autocomplete="off"
                    label={ta.providers.config.appleTeamId}
                    placeholder={ta.providers.config.appleTeamId}
                    description={ta.providers.config.appleTeamIdDesc}
                    required
                    pattern={PATTERN_APPLE_ID}
                    width={inputWidth}
                />
                <Input
                    bind:value={appleKeyId}
                    autocomplete="off"
                    label={ta.providers.config.appleKeyId}
                    placeholder={ta.providers.config.appleKeyId}
                    description={ta.providers.config.appleKeyIdDesc}
                    required
                    pattern={PATTERN_APPLE_ID}
                    width={inputWidth}
                />
            {:else}
                <Input
                    bind:value={clientId}
                    autocomplete="off"
                    label="Client ID"
                    placeholder="Client ID"
                    description={ta.providers.config.descClientId}
                    required
                    pattern={PATTERN_URI}
                    width={inputWidth}
                />
                <InputPassword
                    bind:value={clientSecret}
                    autocomplete="off"
                    label="Client Secret"
                    placeholder="Client Secret"
                    description={ta.providers.config.descClientSecret}
                    maxLength={256}
                    errMsg={ta.providers.config.errConfidential}
                    required={!usePKCE}
                    width={inputWidth}
                />
            {/if}
        </div>
    </div>
    {#if isApple}
        <div class="methods">
            <InputArea
                bind:value={applePem}
                label={ta.providers.config.applePrivateKey}
                placeholder="-----BEGIN PRIVATE KEY-----"
                rows={6}
                fontMono
                maxLength={APPLE_KEY_MAX_LEN}
                required={!appleKeyStored}
                width={inputWidth}
            />
            <label class="key-file">
                <span>{ta.providers.config.applePrivateKeyFile}</span>
                <input type="file" accept=".p8,.pem,.txt" onchange={onKeyFile} />
            </label>
            <p class="ui-muted-copy">
                {ta.providers.config.applePrivateKeyDesc}
                {#if appleKeyStored}
                    {ta.providers.config.applePrivateKeyKeep}
                {/if}
            </p>
            {#if returnUrl}
                <LabeledValue
                    label={ta.providers.config.appleReturnUrl}
                    mono
                    copyToClip={returnUrl}
                >
                    {returnUrl}
                </LabeledValue>
                <p class="ui-muted-copy">{ta.providers.config.appleReturnUrlDesc}</p>
            {/if}
        </div>
    {:else}
        <div class="methods">
            <h4>{ta.providers.config.sections.tokenAuth}</h4>
            <div class="switches">
                {@render clientControls?.()}
                <InputCheckbox ariaLabel="client_secret_basic" bind:checked={clientSecretBasic}>
                    client_secret_basic
                </InputCheckbox>
                <InputCheckbox ariaLabel="client_secret_post" bind:checked={clientSecretPost}>
                    client_secret_post
                </InputCheckbox>
            </div>
            <p class="ui-muted-copy">{@html ta.providers.config.descAuthMethod}</p>
            {#if !usePKCE && !clientSecretBasic && !clientSecretPost}
                <div class="err" transition:slide={{ duration: 150 }}>
                    {ta.providers.config.errNoAuthMethod}
                </div>
            {/if}
        </div>
    {/if}
</Section>

<Section title={ta.providers.config.sections.claims}>
    <div class="claims">
        <p class="ui-muted-copy">{ta.providers.config.jsonPath.p1}</p>
        <fieldset class="claim-pair">
            <legend>{ta.providers.config.sections.adminMapping}</legend>
            <p class="ui-muted-copy">{ta.providers.config.mapUser}</p>
            <Input
                bind:value={adminClaimPath}
                autocomplete="off"
                label={ta.providers.config.pathAdminClaim}
                placeholder="$.roles.*"
                pattern={PATTERN_JSON_PATH}
                width={inputWidth}
            />
            <Input
                bind:value={adminClaimValue}
                autocomplete="off"
                label={ta.providers.config.valueAdminClaim}
                placeholder="rauthy_admin"
                pattern={PATTERN_CLAIM_VALUE}
                width={inputWidth}
                required={!!adminClaimPath}
            />
        </fieldset>
        <fieldset class="claim-pair">
            <legend>{ta.providers.config.sections.mfaMapping}</legend>
            <p class="ui-muted-copy">{ta.providers.config.mapMfa}</p>
            <Input
                bind:value={mfaClaimPath}
                autocomplete="off"
                label={ta.providers.config.pathMfaClaim}
                placeholder="$.amr.*"
                pattern={PATTERN_JSON_PATH}
                width={inputWidth}
            />
            <Input
                bind:value={mfaClaimValue}
                autocomplete="off"
                label={ta.providers.config.valueMfaClaim}
                placeholder="mfa"
                pattern={PATTERN_CLAIM_VALUE}
                width={inputWidth}
                required={!!mfaClaimPath}
            />
        </fieldset>
        <ProviderClaimMappings bind:claimMappings {inputWidth} />
    </div>
</Section>

<style>
    .credentials,
    .claims {
        container-type: inline-size;
    }

    .fields,
    .methods,
    .claims,
    .claim-pair {
        display: grid;
        gap: var(--ui-space);
        align-items: start;
        --ui-field-margin: 0;
    }

    .methods {
        padding-top: var(--ui-space);
        border-top: 1px solid var(--ui-outline);
        gap: 0.5rem;
    }

    h4,
    legend {
        color: var(--ui-text);
        font-size: var(--ui-control-font-size);
        font-weight: 600;
    }

    .switches {
        display: flex;
        flex-wrap: wrap;
        gap: 0.5rem 1rem;
    }

    .key-file {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 0.5rem 1rem;
        color: var(--ui-text);
        font-size: var(--ui-control-font-size);
    }

    .claim-pair {
        min-inline-size: 0;
        padding: 0.75rem;
        border: 1px solid var(--ui-outline);
        border-radius: var(--border-radius);
        gap: 0.75rem 1rem;
    }

    legend {
        padding-inline: 0.375rem;
    }

    .claim-pair > p {
        grid-column: 1 / -1;
    }

    @container (width >= 34rem) {
        .fields.integrated,
        .claim-pair {
            grid-template-columns: repeat(2, minmax(0, 1fr));
        }
    }

    .fields :global(.admin-password-field) {
        margin-block: 0;
    }
</style>
