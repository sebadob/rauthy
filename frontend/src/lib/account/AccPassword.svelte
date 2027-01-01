<script lang="ts">
    import Button from '#lib/button/Button.svelte';
    import Section from '#lib/Section.svelte';
    import { fade } from 'svelte/transition';
    import AccModPwd from '#lib/account/AccModPwd.svelte';
    import WebauthnRequest from '#lib/WebauthnRequest.svelte';
    import CheckIcon from '#lib/CheckIcon.svelte';
    import { useI18n } from '#state/i18n.svelte.js';
    import type { UpdateUserSelfRequest, UserResponse } from '#api/types/user.ts';
    import type { AuthProvidersTemplate } from '#api/templates/AuthProvider.ts';
    import { federationNames } from '#utils/helpers.ts';
    import IconCheck from '#icons/IconCheck.svelte';
    import type { PropsPassword } from './props.ts';
    import { fetchGet, fetchPost, fetchPut } from '#api/fetch.ts';
    import type { WebauthnAdditionalData } from '#mfa/webauthn/types.js';
    import type { PasskeyResponse } from '#api/types/webauthn.ts';
    import { onMount } from 'svelte';
    import type { RequestResetRequest } from '#api/types/authorize.ts';
    import { fetchSolvePow } from '#utils/pow.ts';
    import type { MfaPurpose } from '#api/types/mfa.js';

    let {
        user = $bindable(),
        providers,
    }: {
        user: UserResponse;
        providers: AuthProvidersTemplate;
    } = $props();

    let t = useI18n();

    const inputWidth = 'min(100%, 22rem)';

    let accType = $state(user.account_type);
    let passkeys: PasskeyResponse[] = $state([]);
    let isPwdValid: undefined | (() => boolean) = $state();
    let convertAccount = $state(false);
    let isLoading = $state(false);
    let err = $state('');
    let success = $state(false);
    let mfaPurpose: undefined | MfaPurpose = $state();

    let passwords: PropsPassword = $state({
        current: '',
        new: '',
        newConfirm: '',
    });

    let canConvertToPasskey = $derived(passkeys.filter(pk => pk.user_verified).length > 0);

    onMount(() => {
        fetchPasskeys();
    });

    async function fetchPasskeys() {
        let res = await fetchGet<PasskeyResponse[]>(`/auth/v1/users/${user.id}/webauthn`);
        if (res.body) {
            passkeys = res.body;
        } else {
            console.error('error fetching passkeys: ' + res.error);
        }
    }

    async function convertToPasskeyOnly() {
        let res = await fetchPost<UserResponse>(`/auth/v1/users/${user.id}/self/convert_passkey`);
        if (!res.error) {
            window.location.reload();
        } else {
            console.error('error fetching passkeys: ' + res.error);
        }
    }

    async function onSubmit() {
        err = '';
        if (passkeys.length > 0) {
            await onSubmitMfa();
        } else {
            await onSubmitFinish();
        }
    }

    async function onSubmitMfa() {
        if (!isPwdValid?.()) {
            err = t.common.invalidInput;
            return;
        }
        mfaPurpose = 'PasswordNew';
    }

    async function onSubmitFinish(mfaCode?: string) {
        if (!isPwdValid?.()) {
            err = t.common.invalidInput;
            return;
        }

        isLoading = true;

        // The self-update endpoint replaces the whole profile with what it receives, so send the
        // current profile values along with the password, normalized the same way as in
        // `AccEdit.svelte`. Otherwise a password change would clear them.
        let values = user.user_values;
        let tz = values?.tz || undefined;
        if (tz === 'Etc/UTC' || tz === 'UTC') {
            tz = undefined;
        }

        let payload: UpdateUserSelfRequest = {
            given_name: user.given_name || undefined,
            family_name: user.family_name || undefined,
            password_new: passwords.new,
            user_values: {
                birthdate: values?.birthdate || undefined,
                phone: values?.phone || undefined,
                street: values?.street || undefined,
                zip: values?.zip || undefined,
                city: values?.city || undefined,
                country: values?.country || undefined,
                tz,
            },
        };
        if (mfaCode) {
            payload.mfa_code = mfaCode;
        } else {
            payload.password_current = passwords.current;
        }

        let res = await fetchPut<UserResponse>(`/auth/v1/users/${user.id}/self`, payload);
        if (res.body) {
            success = true;
            passwords = {
                current: '',
                new: '',
                newConfirm: '',
            };
            user = res.body;
            accType = res.body.account_type;

            setTimeout(() => {
                success = false;
                convertAccount = false;
            }, 3000);
        } else {
            err = res.error?.message || 'Error';
        }

        isLoading = false;
    }

    function onWebauthnError(error: string) {
        mfaPurpose = undefined;
        err = error;
        setTimeout(() => {
            err = '';
        }, 5000);
    }

    function onWebauthnSuccess(data?: WebauthnAdditionalData) {
        mfaPurpose = undefined;
        if (data && 'code' in data) {
            onSubmitFinish(data.code);
        }
    }

    async function requestPasswordReset() {
        let solved = await fetchSolvePow();
        let payload: RequestResetRequest = {
            pow: solved.pow || '',
            pow_solve_dur_ms: solved.durMs,
            email: user.email,
        };
        let res = await fetchPost('/auth/v1/users/request_reset', payload);
        if (res.error) {
            err = res.error.message;
        } else {
            success = true;
        }
    }
</script>

<div class="ui-section-stack">
    {#if mfaPurpose}
        <WebauthnRequest
            purpose={mfaPurpose}
            onSuccess={onWebauthnSuccess}
            onError={onWebauthnError}
        />
    {/if}

    {#if accType === 'federated'}
        <Section title={t.account.passwordReset}>
            <p>{t.account.federatedConvertPassword1}</p>
            <p><b>{federationNames(user, providers).join(', ')}</b></p>
            <p>{t.account.federatedConvertPassword2}</p>
            {#if success}
                <CheckIcon checked />
            {:else}
                <Button level={2} onclick={requestPasswordReset}>
                    {t.account.passwordReset}
                </Button>
            {/if}
        </Section>
    {/if}

    {#if (accType === 'passkey' || accType === 'federated_passkey') && !convertAccount}
        <Section title={t.account.convertAccount}>
            <p class="ui-muted-copy">{t.account.accTypePasskeyText1}</p>
            <p class="ui-muted-copy">{t.account.accTypePasskeyText2}</p>
            <div>
                <Button level={2} onclick={() => (convertAccount = true)}
                    >{t.account.convertAccount}</Button
                >
            </div>
        </Section>
    {/if}

    {#if accType === 'password' || accType === 'federated_password' || convertAccount}
        <Section title={convertAccount ? t.account.convertAccount : t.account.changePassword}>
            <AccModPwd
                bind:passwords
                bind:isValid={isPwdValid}
                {inputWidth}
                hideCurrentPassword={!(accType === 'password' && passkeys.length < 1)}
            />

            <div class="save">
                <Button onclick={onSubmit} level={1} {isLoading}>
                    {t.common.save}
                </Button>
                {#if success}
                    <div class="success" transition:fade>
                        <IconCheck />
                    </div>
                {:else if err}
                    <div class="err" transition:fade>
                        {err}
                    </div>
                {:else if convertAccount && !isLoading}
                    <div class="cancel">
                        <Button level={3} onclick={() => (convertAccount = false)}>
                            {t.common.cancel}
                        </Button>
                    </div>
                {/if}
            </div>
        </Section>

        {#if !convertAccount && canConvertToPasskey}
            <Section title={t.account.convertAccount}>
                <p class="ui-muted-copy">{t.account.convertAccountP1}</p>
                <div>
                    <Button level={2} onclick={convertToPasskeyOnly}>
                        {t.account.convertAccount}
                    </Button>
                </div>
            </Section>
        {/if}
    {/if}
</div>

<style>
    .save {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 0.5rem;
    }

    .success {
        color: var(--ui-primary);
    }
</style>
