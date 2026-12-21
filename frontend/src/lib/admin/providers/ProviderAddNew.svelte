<script lang="ts">
    import { untrack } from 'svelte';
    import Button from '#lib/button/Button.svelte';
    import Input from '#lib/form/Input.svelte';
    import CheckIcon from '#lib/CheckIcon.svelte';
    import { fetchGet, fetchPost } from '#api/fetch.ts';
    import { useI18nAdmin } from '#state/i18n_admin.svelte.ts';
    import ProviderTypePicker, {
        type ProviderMode,
    } from '#lib/admin/providers/ProviderTypePicker.svelte';
    import InputCheckbox from '#lib/form/InputCheckbox.svelte';
    import LabeledValue from '#lib/LabeledValue.svelte';
    import IconCheck from '#icons/IconCheck.svelte';
    import type {
        AuthProviderType,
        ProviderLookupRequest,
        ProviderLookupResponse,
        ProviderRedirectUrisResponse,
        ProviderRequest,
    } from '#api/types/auth_provider.ts';
    import { useI18n } from '#state/i18n.svelte.ts';
    import { PATTERN_URI } from '#utils/patterns.ts';
    import Form from '#lib/form/Form.svelte';
    import ProviderConfigURLs from '#lib/admin/providers/blocks/ProviderConfigURLs.svelte';
    import ProviderConfigClientInfo from '#lib/admin/providers/blocks/ProviderConfigClientInfo.svelte';

    let { onSave }: { onSave: () => void } = $props();

    let t = useI18n();
    let ta = useI18nAdmin();

    const inputWidth = '100%';

    let isLoading = $state(false);
    let err = $state('');
    let lookupSuccess = $state(false);
    let success = $state(false);

    let configLookup: ProviderLookupRequest = $state({
        issuer: '',
        metadata_url: '',
    });
    let config: ProviderRequest = $state({
        enabled: true,
        typ: 'oidc',

        // fixed values after lookup
        issuer: '',
        authorization_endpoint: '',
        token_endpoint: '',
        token_auth_method_basic: false,
        userinfo_endpoint: '',
        use_pkce: true,
        client_secret_basic: true,
        client_secret_post: false,
        auto_onboarding: false,
        auto_link: false,
        hide_login: false,

        // user defined values
        name: '',
        client_id: '',
        client_secret: '',
        scope: '',

        admin_claim_path: '',
        admin_claim_value: '',
        mfa_claim_path: '',
        mfa_claim_value: '',
        claim_mappings: [],
        // maybe additional ones in the future like client_logo
    });

    let mode = $state<ProviderMode>('OIDC');
    let isAuto = $derived(mode === 'Auto');
    let isCustom = $derived(mode === 'Custom');
    let isOidc = $derived(mode === 'OIDC');
    let isApple = $derived(mode === 'Apple');
    let isSpecial = $derived(!isAuto && !isCustom && !isOidc);

    // The Apple credentials live outside of `config`, so nothing of them can survive a switch
    // to another preset. The key is only ever sent, it never comes back from the backend.
    let appleTeamId = $state('');
    let appleKeyId = $state('');
    let applePem = $state('');
    let returnUrl = $state('');

    // Bumped with every mode switch: an answer that was requested for another mode is stale.
    let generation = 0;

    let formActionLookup = $derived(!(isSpecial || isCustom || lookupSuccess));
    const urlLookup = '/auth/v1/providers/lookup';
    let formAction = $derived(formActionLookup ? urlLookup : '/auth/v1/providers/create');

    $effect(() => {
        if (mode) {
            let m = mode;
            untrack(() => {
                applyMode(m, true);
            });
        }
    });

    /**
     * Puts the form into the start state of a mode: on a mode switch, and on Reset, so that Reset
     * keeps the preset that is selected instead of leaving its fields half cleared.
     *
     * A switch to Custom (`keepValues`) carries over what the previous selection filled in.
     */
    function applyMode(selected: ProviderMode, keepValues = false) {
        let lookupIssuer = configLookup.issuer;
        // reset values
        generation += 1;
        // whatever the previous mode was still loading is void now
        isLoading = false;
        lookupSuccess = false;
        configLookup = {
            issuer: '',
            metadata_url: '',
        };
        appleTeamId = '';
        appleKeyId = '';
        applePem = '';

        if (selected === 'Custom' && keepValues) {
            // Manual mode keeps whatever the previous selection filled in (preset values or
            // looked-up endpoints), so a preset can be the starting point for e.g. a self-hosted
            // GitHub, where only the origin needs to change. All fields become editable. The
            // Apple credentials are not part of it: they only belong to the Apple preset.
            config = {
                ...config,
                typ: 'custom',
                issuer: config.issuer || lookupIssuer || '',
            };
            return;
        }

        switch (selected) {
            case 'Apple':
                // Apple's endpoints are fixed, and the backend accepts no others.
                config = {
                    enabled: true,
                    issuer: 'https://appleid.apple.com',
                    typ: 'apple',
                    authorization_endpoint: 'https://appleid.apple.com/auth/authorize',
                    token_endpoint: 'https://appleid.apple.com/auth/token',
                    client_secret_basic: false,
                    client_secret_post: true,
                    auto_onboarding: false,
                    auto_link: false,
                    hide_login: false,
                    userinfo_endpoint: '',
                    use_pkce: false,
                    name: 'Apple',
                    client_id: '',
                    client_secret: '',
                    scope: 'name email',
                    admin_claim_path: '',
                    admin_claim_value: '',
                    mfa_claim_path: '',
                    mfa_claim_value: '',
                    claim_mappings: [],
                };
                lookupSuccess = true;
                fetchReturnUrl();
                break;
            case 'GitHub':
                // GitHub does not implement metadata lookup -> configure manually
                config = {
                    enabled: true,

                    // fixed values after lookup
                    issuer: 'github.com',
                    typ: 'github',
                    authorization_endpoint: 'https://github.com/login/oauth/authorize',
                    token_endpoint: 'https://github.com/login/oauth/access_token',
                    client_secret_basic: true,
                    client_secret_post: true,
                    auto_onboarding: false,
                    auto_link: false,
                    hide_login: false,
                    userinfo_endpoint: 'https://api.github.com/user',
                    use_pkce: false,

                    // user defined values
                    name: 'GitHub',
                    client_id: '',
                    client_secret: '',
                    scope: 'user:email',

                    admin_claim_path: '',
                    admin_claim_value: '',
                    mfa_claim_path: '$.two_factor_authentication',
                    mfa_claim_value: 'true',
                    claim_mappings: [],
                    // maybe additional ones in the future like client_logo
                };
                lookupSuccess = true;
                break;
            case 'Google':
                // Google supports oidc metadata lookup. Start from a clean config, so nothing
                // from a previously selected preset (name, MFA claim, ...) is carried over.
                config = {
                    enabled: true,
                    issuer: '',
                    typ: 'google',
                    authorization_endpoint: '',
                    token_endpoint: '',
                    client_secret_basic: true,
                    client_secret_post: false,
                    auto_onboarding: false,
                    auto_link: false,
                    hide_login: false,
                    userinfo_endpoint: '',
                    use_pkce: true,
                    name: 'Google',
                    client_id: '',
                    client_secret: '',
                    scope: '',
                    admin_claim_path: '',
                    admin_claim_value: '',
                    mfa_claim_path: '',
                    mfa_claim_value: '',
                    claim_mappings: [],
                };
                configLookup = {
                    issuer: 'accounts.google.com',
                    metadata_url: '',
                };
                onSubmitLookup(urlLookup);
                break;
            default:
                config = {
                    enabled: true,

                    // fixed values after lookup
                    issuer: '',
                    typ: selected === 'Custom' ? 'custom' : 'oidc',
                    authorization_endpoint: '',
                    token_endpoint: '',
                    client_secret_basic: true,
                    client_secret_post: false,
                    auto_onboarding: false,
                    auto_link: false,
                    hide_login: false,
                    userinfo_endpoint: '',
                    use_pkce: true,

                    // user defined values
                    name: '',
                    client_id: '',
                    client_secret: '',
                    scope: '',

                    admin_claim_path: '',
                    admin_claim_value: '',
                    mfa_claim_path: '',
                    mfa_claim_value: '',
                    claim_mappings: [],
                    // maybe additional ones in the future like client_logo
                };
        }
    }

    $effect(() => {
        if (success) {
            setTimeout(() => {
                onSave();
                resetValues();
            }, 1500);
        }
    });

    async function onSubmit(form: HTMLFormElement, params: URLSearchParams) {
        if (config.issuer === 'atproto') {
            err = 'Must not contain a reserved name';
            return;
        }
        if (formActionLookup) {
            await onSubmitLookup(form.action);
        } else {
            await onSubmitConfig(form.action);
        }
    }

    async function fetchReturnUrl() {
        if (returnUrl) {
            return;
        }
        let res = await fetchGet<ProviderRedirectUrisResponse>('/auth/v1/providers/redirect_uris');
        if (res.body) {
            returnUrl = res.body.form_post;
        }
    }

    async function onSubmitConfig(url: string) {
        if (isApple && !applePem) {
            err = ta.providers.config.appleKeyRequired;
            return;
        }
        // Apple has no client secret: its signed secret makes it a confidential client.
        if (!isApple) {
            if (
                config.client_secret &&
                !(config.client_secret_basic || config.client_secret_post)
            ) {
                err = ta.providers.config.errNoAuthMethod;
                return;
            }
            if (!config.use_pkce && !config.client_secret) {
                err = ta.providers.config.errConfidential;
                return;
            }
        }

        err = '';
        isLoading = true;

        let payload: ProviderRequest = {
            name: config.name,
            typ: isAuto ? 'custom' : (mode.toLowerCase() as AuthProviderType),
            enabled: config.enabled,

            issuer: config.issuer,
            authorization_endpoint: config.authorization_endpoint,
            token_endpoint: config.token_endpoint,
            // an empty value is no endpoint, and the API rejects an empty string
            userinfo_endpoint: config.userinfo_endpoint || undefined,

            use_pkce: config.use_pkce,
            client_secret_basic: config.client_secret_basic,
            client_secret_post: config.client_secret_post,
            auto_onboarding: config.auto_onboarding,
            auto_link: config.auto_link,
            hide_login: config.hide_login,

            client_id: config.client_id,
            client_secret: isApple ? undefined : config.client_secret,
            apple: isApple
                ? { team_id: appleTeamId, key_id: appleKeyId, private_key: applePem }
                : undefined,
            scope: config.scope.trim(),

            admin_claim_path: config.admin_claim_path || undefined,
            admin_claim_value: config.admin_claim_value || undefined,
            mfa_claim_path: config.mfa_claim_path || undefined,
            mfa_claim_value: config.mfa_claim_value || undefined,
            claim_mappings: config.claim_mappings?.length ? config.claim_mappings : undefined,
        };
        let res = await fetchPost(url, payload);
        if (res.error) {
            if (res.error.message.includes('InvalidCertificate')) {
                err = 'Insecure connection not allowed';
            } else {
                err = res.error.message;
            }
        } else {
            success = true;
        }

        isLoading = false;
    }

    async function onSubmitLookup(url: string) {
        if (!configLookup.issuer && !configLookup.metadata_url) {
            err = 'Provide at least one of Issuer / Metadata URL';
            return;
        }

        err = '';
        isLoading = true;

        let payload: ProviderLookupRequest = {
            issuer: configLookup.issuer || undefined,
            metadata_url: configLookup.metadata_url || undefined,
        };
        let requested = generation;
        let res = await fetchPost<ProviderLookupResponse>(url, payload);
        if (requested !== generation) {
            // The mode was switched while the lookup was on its way: the answer is for a form
            // that is gone, and the switch has reset the loading state already.
            return;
        }
        if (res.body) {
            config.issuer = res.body.issuer;
            config.authorization_endpoint = res.body.authorization_endpoint;
            config.token_endpoint = res.body.token_endpoint;
            config.userinfo_endpoint = res.body.userinfo_endpoint;
            config.client_secret_basic = res.body.client_secret_basic;
            config.client_secret_post = res.body.client_secret_post;
            config.use_pkce = res.body.use_pkce;
            config.client_secret_basic = res.body.client_secret_basic;
            // we want to res.enable basic only if it is supported for better compatibility out of the box
            config.client_secret_post =
                !res.body.client_secret_basic && res.body.client_secret_post;
            config.scope = res.body.scope;

            lookupSuccess = true;
        } else if (res.error) {
            if (res.error.message.includes('InvalidCertificate')) {
                err = 'Insecure connection not allowed';
            } else {
                err = res.error.message;
            }
        }

        isLoading = false;
    }

    function resetValues() {
        success = false;
        applyMode(mode);
    }
</script>

<div class="container">
    <ProviderTypePicker bind:value={mode} />

    <Form action={formAction} {onSubmit}>
        {#if isOidc && !lookupSuccess}
            <Input
                name="issuer"
                label="Issuer URL"
                placeholder="Issuer URL"
                bind:value={configLookup.issuer}
                width={inputWidth}
                required
                pattern={PATTERN_URI}
            />
        {:else if isAuto && !lookupSuccess}
            <Input
                typ="url"
                name="metadata"
                bind:value={configLookup.metadata_url}
                label="Metadata URL"
                placeholder=".../.well-known/openid-configuration"
                width={inputWidth}
                required
                pattern={PATTERN_URI}
            />
        {:else if isSpecial || isCustom || lookupSuccess}
            <ProviderConfigURLs
                bind:issuer={config.issuer}
                bind:authorizationEndpoint={config.authorization_endpoint}
                bind:tokenEndpoint={config.token_endpoint}
                bind:userinfoEndpoint={config.userinfo_endpoint}
                {inputWidth}
                disabled={lookupSuccess}
                hideUserinfo={isApple}
            />

            {#if !isApple}
                <div class="checkbox">
                    {#if lookupSuccess}
                        <LabeledValue label="PKCE">
                            <CheckIcon checked={config.use_pkce} />
                        </LabeledValue>
                    {:else}
                        <InputCheckbox ariaLabel="PKCE" bind:checked={config.use_pkce}>
                            PKCE
                        </InputCheckbox>
                    {/if}
                </div>
            {/if}

            <ProviderConfigClientInfo
                bind:scope={config.scope}
                bind:name={config.name}
                bind:clientId={config.client_id}
                bind:clientSecret={config.client_secret}
                bind:clientSecretBasic={config.client_secret_basic}
                bind:clientSecretPost={config.client_secret_post}
                bind:adminClaimPath={config.admin_claim_path}
                bind:adminClaimValue={config.admin_claim_value}
                bind:mfaClaimPath={config.mfa_claim_path}
                bind:mfaClaimValue={config.mfa_claim_value}
                bind:claimMappings={config.claim_mappings}
                usePKCE={config.use_pkce}
                {inputWidth}
                typ={config.typ}
                bind:appleTeamId
                bind:appleKeyId
                bind:applePem
                {returnUrl}
            />
        {/if}
        <div class="flex gap-05">
            <Button type="submit" {isLoading}>
                {formActionLookup ? ta.providers.config.lookup : t.common.save}
            </Button>

            {#if !formActionLookup}
                <Button level={3} onclick={resetValues} {isLoading}>
                    {ta.common.reset}
                </Button>
            {/if}

            {#if success}
                <IconCheck />
            {/if}

            {#if err}
                <div class="err">
                    {err}
                </div>
            {/if}
        </div>
    </Form>
</div>

<style>
    .checkbox {
        margin: 0.25rem 0;
    }

    .container {
        width: min(36rem, calc(100dvw - 96px));
        max-width: 100%;
    }

    .container :global(form > section) {
        margin-block: var(--ui-space);
    }
</style>
