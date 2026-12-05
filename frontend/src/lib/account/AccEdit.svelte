<script lang="ts">
    import Button from '#lib/button/Button.svelte';
    import Modal from '#lib/Modal.svelte';
    import IconTrash from '#icons/IconTrash.svelte';
    import { fade } from 'svelte/transition';
    import Input from '#lib/form/Input.svelte';
    import { useI18n } from '#state/i18n.svelte.js';
    import type { UpdateUserSelfRequest, UserResponse } from '#api/types/user.ts';
    import Form from '#lib/form/Form.svelte';
    import {
        PATTERN_ALNUM,
        PATTERN_CITY,
        PATTERN_PHONE,
        PATTERN_STREET,
        PATTERN_USER_NAME,
    } from '#utils/patterns.ts';
    import IconCheck from '#icons/IconCheck.svelte';
    import { fetchDelete, fetchGet, fetchPut } from '#api/fetch.ts';
    import InputDateTimeCombo from '#lib/form/InputDateTimeCombo.svelte';
    import type { UserValuesConfig } from '#api/templates/UserValuesConfig.ts';
    import { onMount } from 'svelte';
    import TZSelect from '#lib/TZSelect.svelte';
    import PreferredUsername from '#lib/PreferredUsername.svelte';
    import Tooltip from '#lib/Tooltip.svelte';

    let {
        config,
        user = $bindable(),
    }: {
        config: undefined | UserValuesConfig;
        user: UserResponse;
    } = $props();

    if (!user.user_values.birthdate) {
        user.user_values.birthdate = '';
    }
    if (!user.user_values.preferred_username) {
        user.user_values.preferred_username = '';
    }
    if (!user.user_values.tz) {
        user.user_values.tz = 'UTC';
    }

    let t = useI18n();

    // the email of a federated user is owned by the auth provider and synced from the upstream
    // claim on every login, so it is not editable here
    let isFederated = $derived(user.account_type?.startsWith('federated'));

    let err = $state('');
    let success = $state(false);
    let successEmailConfirm = $state(false);

    let canSelfDelete = $state(false);
    let showDeleteConfirm = $state(false);
    let closeDelete: (() => void) | undefined = $state();
    let deleteConfirmValue = $state('');

    onMount(() => {
        fetchSelfDeleteConfig();
    });

    $effect(() => {
        if (showDeleteConfirm) {
            deleteConfirmValue = '';
        }
    });

    async function fetchSelfDeleteConfig() {
        let res = await fetchGet(`/auth/v1/users/${user.id}/self/delete`);
        canSelfDelete = res.status === 202;
    }

    async function onSubmit(form: HTMLFormElement, params: URLSearchParams) {
        if (!config) {
            return;
        }

        const email = params.get('email');
        const familyName = params.get('family_name') || undefined;
        const givenName = params.get('given_name') || undefined;

        let userValues = {
            birthdate: params.get('birthdate') || undefined,
            phone: params.get('phone')?.replaceAll(' ', '') || undefined,
            street: params.get('street') || undefined,
            zip: params.get('zip') || undefined,
            city: params.get('city') || undefined,
            country: params.get('country') || undefined,
            tz: user.user_values.tz || undefined,
        };
        if (userValues.tz === 'Etc/UTC' || userValues.tz === 'UTC') {
            userValues.tz = undefined;
        }

        let payload: UpdateUserSelfRequest = {
            email,
            family_name: familyName,
            given_name: givenName,
            user_values: userValues,
        };

        let res = await fetchPut<UserResponse>(`/auth/v1/users/${user.id}/self`, payload);
        if (res.body) {
            success = true;
            if (!res.body.user_values?.birthdate) {
                res.body.user_values.birthdate = '';
            }
            if (!res.body.user_values?.tz) {
                res.body.user_values.tz = 'UTC';
            }
            user = res.body;

            if (!user.user_values.birthdate) {
                user.user_values.birthdate = '';
            }
            if (!user.user_values.preferred_username) {
                user.user_values.preferred_username = '';
            }
            if (!user.user_values.tz) {
                user.user_values.tz = 'UTC';
            }

            let timer = 3000;
            if (res.status === 202) {
                successEmailConfirm = true;
                timer = 30000;
            }

            setTimeout(() => {
                success = false;
            }, timer);
        } else if (res.error) {
            console.error(res.error);
            err = res.error.message;
        }
    }

    async function onSubmitDelete() {
        let res = await fetchDelete(`/auth/v1/users/${user.id}/self/delete`);
        if (res.status === 204) {
            window.location.href = '/auth/v1/';
        }
    }
</script>

<div class="container">
    {#if config}
        <Form action={`/auth/v1/users/${user.id}/self`} {onSubmit}>
            <div class="formInner">
                {#if isFederated}
                    <Tooltip text={t.account.emailManagedByProvider}>
                        <Input
                            typ="email"
                            name="email"
                            label={t.common.email}
                            placeholder={t.common.email}
                            disabled
                            value={user.email}
                            required
                        />
                    </Tooltip>
                {:else}
                    <Input
                        typ="email"
                        name="email"
                        label={t.common.email}
                        placeholder={t.common.email}
                        disabled={config.self_service_email_change_deny}
                        value={user.email}
                        required
                    />
                {/if}
                {#if config.given_name !== 'hidden'}
                    <Input
                        name="given_name"
                        autocomplete="given-name"
                        label={t.account.givenName}
                        placeholder={t.account.givenName}
                        value={user.given_name}
                        required={config.given_name === 'required'}
                        maxLength={32}
                        pattern={PATTERN_USER_NAME}
                    />
                {/if}
                {#if config.family_name !== 'hidden'}
                    <Input
                        name="family_name"
                        autocomplete="family-name"
                        label={t.account.familyName}
                        placeholder={t.account.familyName}
                        value={user.family_name}
                        required={config.family_name === 'required'}
                        maxLength={32}
                        pattern={PATTERN_USER_NAME}
                    />
                {/if}
                <PreferredUsername
                    userId={user.id}
                    bind:preferred_username={user.user_values.preferred_username}
                    config={config.preferred_username}
                />
                {#if config.birthdate !== 'hidden'}
                    <InputDateTimeCombo
                        name="birthdate"
                        label={t.account.birthdate}
                        bind:value={user.user_values.birthdate}
                        required={config.birthdate === 'required'}
                        withDelete
                        openTop
                    />
                {/if}
                {#if config.tz !== 'hidden'}
                    <div><TZSelect bind:value={user.user_values.tz} /></div>
                {/if}
                {#if config.street !== 'hidden'}
                    <Input
                        name="street"
                        autocomplete="street-address"
                        label={t.account.street}
                        placeholder={t.account.street}
                        value={user.user_values.street}
                        required={config.street === 'required'}
                        maxLength={48}
                        pattern={PATTERN_STREET}
                    />
                {/if}
                {#if config.zip !== 'hidden'}
                    <Input
                        name="zip"
                        autocomplete="postal-code"
                        label={t.account.zip}
                        placeholder={t.account.zip}
                        value={user.user_values.zip}
                        required={config.zip === 'required'}
                        maxLength={24}
                        pattern={PATTERN_ALNUM}
                    />
                {/if}
                {#if config.city !== 'hidden'}
                    <Input
                        name="city"
                        autocomplete="address-level2"
                        label={t.account.city}
                        placeholder={t.account.city}
                        value={user.user_values.city}
                        required={config.city === 'required'}
                        maxLength={48}
                        pattern={PATTERN_CITY}
                    />
                {/if}
                {#if config.country !== 'hidden'}
                    <Input
                        name="country"
                        autocomplete="country"
                        label={t.account.country}
                        placeholder={t.account.country}
                        value={user.user_values.country}
                        required={config.country === 'required'}
                        maxLength={48}
                        pattern={PATTERN_CITY}
                    />
                {/if}
                {#if config.phone !== 'hidden'}
                    <Input
                        name="phone"
                        autocomplete="tel"
                        label={t.account.phone}
                        placeholder={t.account.phone}
                        value={user.user_values.phone}
                        required={config.phone === 'required'}
                        maxLength={32}
                        pattern={PATTERN_PHONE}
                    />
                {/if}
            </div>

            <div class="bottom">
                <div>
                    <Button type="submit">
                        {t.common.save}
                    </Button>
                </div>
                {#if canSelfDelete}
                    <div>
                        <Button level={-3} onclick={() => (showDeleteConfirm = !showDeleteConfirm)}>
                            <IconTrash width="1rem" />
                            {t.account.deleteAccount.deleteAccount}
                        </Button>
                    </div>
                {/if}

                {#if success}
                    <div class="success" transition:fade>
                        <IconCheck />
                    </div>
                {/if}
            </div>
            {#if successEmailConfirm}
                <p>{t.account.emailUpdateConfirm}</p>
            {:else if err}
                <div class="err" transition:fade>
                    {err}
                </div>
            {/if}
        </Form>
    {/if}

    <Modal
        bind:showModal={showDeleteConfirm}
        bind:closeModal={closeDelete}
        ariaLabel={t.account.deleteAccount.deleteAccount}
        strict
    >
        <div class="selfDelete">
            <h5>{t.account.deleteAccount.deleteAccount}</h5>
            <p>
                {t.account.deleteAccount.deleteAccountDesc}
                <b>{t.common.delete.toUpperCase()}</b>
            </p>

            <Input
                label={t.common.delete.toUpperCase()}
                placeholder={t.common.delete.toUpperCase()}
                bind:value={deleteConfirmValue}
                width="100%"
            />
            <div class="bottom">
                <Button level={2} onclick={() => closeDelete?.()}>{t.common.cancel}</Button>
                <Button
                    level={deleteConfirmValue !== t.common.delete.toUpperCase() ? -3 : -1}
                    onclick={onSubmitDelete}
                    isDisabled={deleteConfirmValue !== t.common.delete.toUpperCase()}
                >
                    {t.common.delete}
                </Button>
            </div>
        </div>
    </Modal>
</div>

<style>
    .bottom {
        margin-top: 0.35rem;
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: 0.5rem 1rem;
    }

    .container {
        display: flex;
        flex-direction: column;
        min-width: 0;
    }

    .err {
        margin-top: 0.5rem;
        color: hsl(var(--error));
    }

    .formInner {
        --ui-field-margin: 0;
        display: grid;
        grid-template-columns: repeat(auto-fit, minmax(min(100%, 15rem), 1fr));
        align-items: start;
        gap: 0.75rem var(--ui-space);
        max-width: 60rem;
    }

    .formInner > :global(*) {
        min-width: 0;
    }

    .formInner + .bottom {
        margin-top: var(--ui-space);
    }

    .selfDelete {
        width: min(28rem, calc(100dvw - 4rem));
        overflow-wrap: anywhere;
    }

    .selfDelete h5 {
        margin: 0;
        font-size: 1rem;
    }

    .success {
        margin-bottom: -0.25rem;
    }

    @media (width < 520px) {
        .formInner {
            grid-template-columns: minmax(0, 1fr);
        }
    }
</style>
