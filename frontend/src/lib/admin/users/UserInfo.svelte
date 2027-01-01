<script lang="ts">
    import { federationNames } from '#utils/helpers.ts';
    import { formatDateFromTs } from '#utils/helpers.js';
    import Button from '#lib/button/Button.svelte';
    import { untrack } from 'svelte';
    import CheckIcon from '#lib/CheckIcon.svelte';
    import Input from '#lib/form/Input.svelte';
    import type { UserResponse } from '#api/types/user.ts';
    import type { RoleResponse } from '#api/types/roles.ts';
    import type { GroupResponse } from '#api/types/groups.ts';
    import type { SelectItem } from '#lib/select_list/props.ts';
    import { fmtDateInput, fmtTimeInput, unixTsFromLocalDateTime } from '#utils/form.ts';
    import { fetchGet, fetchPatch } from '#api/fetch.ts';
    import Form from '#lib/form/Form.svelte';
    import IconCheck from '#icons/IconCheck.svelte';
    import { useI18n } from '#state/i18n.svelte.ts';
    import { useI18nAdmin } from '#state/i18n_admin.svelte.ts';
    import LabeledValue from '#lib/LabeledValue.svelte';
    import InputCheckbox from '#lib/form/InputCheckbox.svelte';
    import {
        PATTERN_ALNUM,
        PATTERN_CITY,
        PATTERN_PHONE,
        PATTERN_STREET,
        PATTERN_USER_NAME,
    } from '#utils/patterns.ts';
    import Options from '#lib/Options.svelte';
    import SelectList from '#lib/select_list/SelectList.svelte';
    import InputDateTimeCombo from '#lib/form/InputDateTimeCombo.svelte';
    import type { Language } from '#api/types/i18n.ts';
    import { useI18nConfig } from '#state/i18n_config.svelte.ts';
    import type { PatchOp } from '#api/types/generic.ts';
    import type { AuthProviderTemplate } from '#api/templates/AuthProvider.ts';
    import { useSession } from '#state/session.svelte.ts';
    import Tooltip from '#lib/Tooltip.svelte';
    import TZSelect from '#lib/TZSelect.svelte';
    import PreferredUsername from '#lib/PreferredUsername.svelte';
    import type { UserValuesConfig } from '#api/templates/UserValuesConfig.ts';
    import Template from '#lib/Template.svelte';
    import { TPL_IS_OTP_EMAIL_ENABLED, TPL_IS_OTP_TIME_ENABLED } from '#utils/constants.ts';
    import type { OtpResponse } from '#api/types/otp.ts';
    import { hasUnsavedChanges, type UnsavedField } from '#utils/unsaved.ts';

    let {
        user = $bindable(),
        config,
        roles,
        groups,
        providers,
        isGroupAdmin = false,
        fields = $bindable([]),
        onSave,
    }: {
        user: UserResponse;
        config: UserValuesConfig;
        roles: RoleResponse[];
        groups: GroupResponse[];
        providers: AuthProviderTemplate[];
        // `true` when the logged-in principal is only a delegated group admin:
        // roles become read-only and groups outside the admin's prefix cannot be toggled.
        isGroupAdmin?: boolean;
        // the parent owns the `<UnsavedGuard>`, so it gets the watched values
        fields?: UnsavedField[];
        onSave: () => void;
    } = $props();

    let t = useI18n();
    let ta = useI18nAdmin();
    let session = useSession('admin');

    let err = $state('');
    let success = $state(false);

    let userOrig: undefined | UserResponse = $state(untrack(() => user));
    let isSelf = $derived(session.get()?.user_id === user.id);

    // A group admin may never change roles, and may only toggle groups it manages.
    // Everything else stays read-only here; the backend enforces the same rules.
    let rolesDisabled = $derived(isGroupAdmin ? roles.map(r => r.name) : []);
    let groupsDisabled = $derived(
        isGroupAdmin ? groups.filter(g => !session.managesGroup(g.name)).map(g => g.name) : [],
    );

    let email = $state('');
    let givenName = $state('');
    let familyName = $state('');
    let languages = $derived(
        useI18nConfig()
            .common()
            ?.map(l => l as string),
    );
    let language: Language = $state('en');

    let birthdate = $state('');
    let tz = $state('UTC');
    let phone = $state('');
    let street = $state('');
    let zip = $state('');
    let city = $state('');
    let country = $state('');

    let enabled = $state(false);
    let emailVerified = $state(false);
    let expires = $state(false);
    let expDate = $state(fmtDateInput());
    let expTime = $state(fmtTimeInput());

    let rolesItems: SelectItem[] = $state(
        untrack(() =>
            roles.map(r => {
                let i: SelectItem = {
                    name: r.name,
                    selected: false,
                };
                return i;
            }),
        ),
    );
    let groupsItems: SelectItem[] = $state(
        untrack(() =>
            groups.map(g => {
                let i: SelectItem = {
                    name: g.name,
                    selected: false,
                };
                return i;
            }),
        ),
    );

    let isFederated = $derived(user.account_type?.startsWith('federated'));
    let providerNames = $derived(federationNames(user, providers).join(', '));

    // Roles and groups are sets: a re-ordered selection is not an edit, so both sides are sorted.
    let watched = $derived.by(() => {
        if (!user || !userOrig) {
            return [];
        }
        return [
            { value: email, original: userOrig.email },
            { value: givenName, original: userOrig.given_name },
            { value: familyName, original: userOrig.family_name },
            { value: language, original: userOrig.language },
            { value: enabled, original: userOrig.enabled },
            { value: emailVerified, original: userOrig.email_verified },
            { value: expires, original: !!userOrig.user_expires },
            { value: birthdate, original: userOrig.user_values?.birthdate },
            { value: tz, original: userOrig.user_values?.tz },
            { value: phone, original: userOrig.user_values?.phone },
            { value: street, original: userOrig.user_values?.street },
            { value: zip, original: userOrig.user_values?.zip || '' },
            { value: city, original: userOrig.user_values?.city },
            { value: country, original: userOrig.user_values?.country },
            {
                value: rolesItems
                    .filter(i => i.selected)
                    .map(i => i.name)
                    .sort(),
                original: [...userOrig.roles].sort(),
            },
            {
                value: groupsItems
                    .filter(i => i.selected)
                    .map(i => i.name)
                    .sort(),
                original: [...(userOrig.groups || [])].sort(),
            },
        ];
    });

    let isUnsaved = $derived(hasUnsavedChanges(watched));

    // the parent owns navigation guards, so it needs to know about the form state
    $effect(() => {
        fields = watched;
        // watched values describe the form that is mounted right now: leaving the tab destroys
        // this form, and a guard that keeps the old snapshot would block the next tab switch
        return () => (fields = []);
    });

    let isOtpEmailEnabled = $state(false);
    let isOtpTimeEnabled = $state(false);
    let isOtpEnabled = $derived(isOtpEmailEnabled || isOtpTimeEnabled);
    let hasOtp = $state(false);

    $effect(() => {
        if (isOtpEnabled) {
            fetchOtps();
        }
    });

    async function fetchOtps() {
        let res = await fetchGet<OtpResponse[]>(`/auth/v1/users/${user.id}/otp`);
        if (res.body) {
            for (let otp of res.body) {
                if (otp.is_active) {
                    hasOtp = true;
                    return;
                }
            }
        }
    }

    $effect(() => {
        if (user) {
            userOrig = {
                id: user.id,
                email: user.email,
                given_name: user.given_name,
                family_name: user.family_name || '',
                language: user.language,
                roles: user.roles,
                groups: user.groups || [],
                enabled: user.enabled,
                account_type: user.account_type,
                federations: user.federations,
                email_verified: user.email_verified,
                created_at: user.created_at,
                user_expires: user.user_expires,
                user_values: {
                    birthdate: user.user_values?.birthdate || '',
                    phone: user.user_values?.phone || '',
                    street: user.user_values?.street || '',
                    zip: user.user_values?.zip,
                    city: user.user_values?.city || '',
                    country: user.user_values?.country || '',
                    tz: user.user_values?.tz || 'UTC',
                },
            };

            email = user.email;
            givenName = user.given_name || '';
            familyName = user.family_name || '';
            language = user.language;

            birthdate = user.user_values?.birthdate || '';
            phone = user.user_values?.phone || '';
            street = user.user_values?.street || '';
            zip = user.user_values?.zip?.toString() || '';
            city = user.user_values?.city || '';
            country = user.user_values?.country || '';
            tz = user.user_values?.tz || 'UTC';

            enabled = user.enabled;
            emailVerified = user.email_verified;
            if (user.user_expires) {
                let d = new Date(user.user_expires * 1000);
                expires = true;
                expDate = fmtDateInput(d);
                expTime = fmtTimeInput(d);
            } else {
                expires = false;
                expDate = fmtDateInput();
                expTime = fmtTimeInput();
            }

            rolesItems = roles.map(r => {
                let i: SelectItem = {
                    name: r.name,
                    selected: user?.roles.includes(r.name) || false,
                };
                return i;
            });
            groupsItems = groups.map(g => {
                let i: SelectItem = {
                    name: g.name,
                    selected: user?.groups?.includes(g.name) || false,
                };
                return i;
            });
        }
    });

    async function onSubmit(form: HTMLFormElement, params: URLSearchParams) {
        err = '';

        let payload: PatchOp = {
            put: [],
            del: [],
        };

        if (email !== userOrig?.email) {
            payload.put.push({ key: 'email', value: email });
        }
        if (givenName !== userOrig?.given_name) {
            if (givenName) {
                payload.put.push({ key: 'given_name', value: givenName });
            } else {
                payload.del.push('given_name');
            }
        }
        if (familyName !== userOrig?.family_name) {
            if (familyName) {
                payload.put.push({ key: 'family_name', value: familyName });
            } else {
                payload.del.push('family_name');
            }
        }
        if (language !== userOrig?.language) {
            if (language) {
                payload.put.push({ key: 'language', value: language });
            } else {
                payload.del.push('language');
            }
        }

        let roles = rolesItems.filter(i => i.selected).map(i => i.name);
        if (roles.join(',') !== userOrig?.roles?.join(',')) {
            if (roles.length > 0) {
                payload.put.push({ key: 'roles', value: roles });
            } else {
                payload.del.push('roles');
            }
        }
        // anti-lockout check for self: a full admin must not strip its own `rauthy_admin`
        // role. A delegated group admin never holds that exact role and cannot edit
        // roles anyway, so this only fires when the user currently is a full admin.
        if (
            isSelf &&
            userOrig?.roles?.includes('rauthy_admin') &&
            !roles.includes('rauthy_admin')
        ) {
            err = `${ta.users.antiLockout.rule}: ${ta.users.antiLockout.rauthyAdmin}`;
            return;
        }

        let groups = groupsItems.filter(i => i.selected).map(i => i.name);
        if (groups.join(',') !== userOrig?.groups?.join(',')) {
            if (groups.length > 0) {
                payload.put.push({ key: 'groups', value: groups });
            } else {
                payload.del.push('groups');
            }
        }

        if (enabled !== userOrig?.enabled) {
            payload.put.push({ key: 'enabled', value: enabled });
        }
        if (emailVerified !== userOrig?.email_verified) {
            payload.put.push({ key: 'email_verified', value: emailVerified });
        }
        if (expires !== (!!userOrig?.user_expires || false)) {
            if (expires) {
                let exp = unixTsFromLocalDateTime(expDate, expTime);
                payload.put.push({ key: 'user_expires', value: exp });
            } else {
                payload.del.push('user_expires');
            }
        }

        if (birthdate !== userOrig?.user_values?.birthdate) {
            if (birthdate) {
                payload.put.push({
                    key: 'user_values.birthdate',
                    value: birthdate,
                });
            } else {
                payload.del.push('user_values.birthdate');
            }
        }
        if (tz !== userOrig?.user_values?.tz) {
            if (tz && tz !== 'Etc/UTC' && tz !== 'UTC') {
                payload.put.push({ key: 'user_values.tz', value: tz });
            } else {
                payload.del.push('user_values.tz');
            }
        }
        if (phone !== userOrig?.user_values?.phone) {
            if (phone) {
                payload.put.push({ key: 'user_values.phone', value: phone });
            } else {
                payload.del.push('user_values.phone');
            }
        }
        if (street !== userOrig?.user_values?.street) {
            if (street) {
                payload.put.push({ key: 'user_values.street', value: street });
            } else {
                payload.del.push('user_values.street');
            }
        }
        if (zip !== (userOrig?.user_values?.zip || '')) {
            if (zip) {
                payload.put.push({ key: 'user_values.zip', value: zip });
            } else {
                payload.del.push('user_values.zip');
            }
        }
        if (city !== userOrig?.user_values?.city) {
            if (city) {
                payload.put.push({ key: 'user_values.city', value: city });
            } else {
                payload.del.push('user_values.city');
            }
        }
        if (country !== userOrig?.user_values?.country) {
            if (country) {
                payload.put.push({
                    key: 'user_values.country',
                    value: country,
                });
            } else {
                payload.del.push('user_values.country');
            }
        }

        if (Object.entries(payload.del).length === 0 && Object.entries(payload.put).length === 0) {
            return;
        }

        let res = await fetchPatch<UserResponse>(form.action, payload);
        if (res.body) {
            success = true;
            user = res.body;
            onSave();

            setTimeout(() => {
                success = false;
            }, 3000);
        } else {
            err = res.error?.message || 'Error';
        }
    }
</script>

<Template id={TPL_IS_OTP_EMAIL_ENABLED} bind:value={isOtpEmailEnabled} />
<Template id={TPL_IS_OTP_TIME_ENABLED} bind:value={isOtpTimeEnabled} />

<div class="admin-user-info" data-unsaved={isUnsaved}>
    {#if user}
        <Form action={`/auth/v1/users/${user.id}`} {onSubmit}>
            <div class="admin-metadata two-columns">
                <div>
                    <LabeledValue label="ID" mono>
                        {user.id}
                    </LabeledValue>
                </div>
                <div>
                    <LabeledValue label={t.account.accType}>
                        {user.account_type}
                        {#if providerNames}
                            : {providerNames}
                        {/if}
                    </LabeledValue>
                </div>
            </div>

            <div class="admin-status-settings two-columns">
                {#if isSelf}
                    <div>
                        <Tooltip
                            text={`${ta.users.antiLockout.rule}: ${ta.users.antiLockout.disable}`}
                        >
                            <InputCheckbox
                                ariaLabel={ta.common.enabled}
                                bind:checked={enabled}
                                disabled
                            >
                                {ta.common.enabled}
                            </InputCheckbox>
                        </Tooltip>
                    </div>
                    <div>
                        <Tooltip
                            text={`${ta.users.antiLockout.rule}: ${ta.users.antiLockout.disable}`}
                        >
                            <InputCheckbox
                                ariaLabel={t.account.emailVerified}
                                bind:checked={emailVerified}
                                disabled
                            >
                                {t.account.emailVerified}
                            </InputCheckbox>
                        </Tooltip>
                    </div>
                {:else}
                    <div>
                        <InputCheckbox ariaLabel={ta.common.enabled} bind:checked={enabled}>
                            {ta.common.enabled}
                        </InputCheckbox>
                    </div>
                    <div>
                        <InputCheckbox
                            ariaLabel={t.account.emailVerified}
                            bind:checked={emailVerified}
                        >
                            {t.account.emailVerified}
                        </InputCheckbox>
                    </div>
                {/if}
            </div>

            <div class="admin-profile-grid two-columns">
                <section class="admin-form-section edit-fields">
                    <h3>{ta.common.profile}</h3>
                    {#if isFederated}
                        <Tooltip text={t.account.emailManagedByProvider}>
                            <Input
                                typ="email"
                                bind:value={email}
                                autocomplete="off"
                                label={t.common.email}
                                placeholder={t.common.email}
                                required
                                disabled
                            />
                        </Tooltip>
                    {:else}
                        <Input
                            typ="email"
                            bind:value={email}
                            autocomplete="off"
                            label={t.common.email}
                            placeholder={t.common.email}
                            required
                        />
                    {/if}

                    <Input
                        bind:value={givenName}
                        autocomplete="off"
                        label={t.account.givenName}
                        placeholder={t.account.givenName}
                        required={config.given_name === 'required'}
                        pattern={PATTERN_USER_NAME}
                    />
                    <Input
                        bind:value={familyName}
                        autocomplete="off"
                        label={t.account.familyName}
                        placeholder={t.account.familyName}
                        required={config.family_name === 'required'}
                        pattern={PATTERN_USER_NAME}
                    />

                    <InputDateTimeCombo
                        label={t.account.birthdate}
                        bind:value={birthdate}
                        required={config.birthdate === 'required'}
                        withDelete
                    />
                    <TZSelect bind:value={tz} />
                    <PreferredUsername
                        userId={user.id}
                        bind:preferred_username={user.user_values.preferred_username}
                        config={config.preferred_username}
                        isAdmin={!isGroupAdmin}
                        {isGroupAdmin}
                    />

                    {#if languages}
                        <div class="admin-field-select">
                            <div class="admin-field-label">{ta.common.language}</div>
                            <Options
                                ariaLabel={t.common.selectI18n}
                                options={languages}
                                bind:value={language}
                                uppercase
                                hideScrollbar
                                anchored
                            />
                        </div>
                    {/if}
                </section>

                <section class="admin-form-section edit-fields">
                    <h3>{ta.common.contactDetails}</h3>
                    <Input
                        bind:value={street}
                        autocomplete="off"
                        label={t.account.street}
                        placeholder={t.account.street}
                        required={config.street === 'required'}
                        pattern={PATTERN_STREET}
                    />
                    <Input
                        bind:value={zip}
                        autocomplete="off"
                        label={t.account.zip}
                        placeholder={t.account.zip}
                        required={config.zip === 'required'}
                        maxLength={24}
                        pattern={PATTERN_ALNUM}
                    />
                    <Input
                        bind:value={city}
                        autocomplete="off"
                        label={t.account.city}
                        placeholder={t.account.city}
                        required={config.city === 'required'}
                        pattern={PATTERN_CITY}
                    />
                    <Input
                        bind:value={country}
                        autocomplete="off"
                        label={t.account.country}
                        placeholder={t.account.country}
                        required={config.country === 'required'}
                        pattern={PATTERN_CITY}
                    />

                    <Input
                        bind:value={phone}
                        autocomplete="off"
                        label={t.account.phone}
                        placeholder={t.account.phone}
                        required={config.phone === 'required'}
                        pattern={PATTERN_PHONE}
                    />
                </section>
            </div>

            <section class="admin-form-section admin-access-section">
                <h3>{ta.common.access}</h3>
                <div class="two-columns">
                    <SelectList
                        bind:items={rolesItems}
                        disabledItems={rolesDisabled}
                        maxWidth="100%"
                    >
                        {t.account.roles.replaceAll(',', ' ')}
                    </SelectList>
                    <SelectList
                        bind:items={groupsItems}
                        disabledItems={groupsDisabled}
                        maxWidth="100%"
                    >
                        {t.account.groups.replaceAll(',', ' ')}
                    </SelectList>
                </div>

                <div class="access-expiration">
                    {#if !expires && isSelf}
                        <Tooltip
                            text={`${ta.users.antiLockout.rule}: ${ta.users.antiLockout.disable}`}
                        >
                            <InputCheckbox
                                ariaLabel={t.account.accessExp}
                                bind:checked={expires}
                                disabled
                            >
                                {t.account.accessExp}
                            </InputCheckbox>
                        </Tooltip>
                    {:else}
                        <InputCheckbox ariaLabel={t.account.accessExp} bind:checked={expires}>
                            {t.account.accessExp}
                        </InputCheckbox>
                    {/if}

                    {#if expires}
                        <InputDateTimeCombo
                            label={ta.common.date}
                            labelTime={ta.common.time}
                            bind:value={expDate}
                            bind:timeValue={expTime}
                            withTime
                            min={fmtDateInput()}
                            required
                            openTop
                        />
                    {/if}
                </div>
            </section>
            <section class="admin-form-section admin-activity-section">
                <h3>{ta.common.activity}</h3>
                <div class="two-columns activity-values">
                    <div>
                        <LabeledValue label={t.account.userCreated}>
                            {formatDateFromTs(user.created_at)}
                        </LabeledValue>
                        <LabeledValue label={ta.users.lastLogin}>
                            {#if user.last_login}
                                {formatDateFromTs(user.last_login)}
                            {:else}
                                {t.common.never}
                            {/if}
                        </LabeledValue>
                    </div>

                    <div>
                        <LabeledValue label={t.account.passwordExpiry}>
                            {#if user.password_expires}
                                {formatDateFromTs(user.password_expires)}
                            {:else}
                                {t.common.never}
                            {/if}
                        </LabeledValue>
                        <LabeledValue label={t.account.mfaActivated}>
                            <CheckIcon checked={!!user.webauthn_user_id || hasOtp} />
                        </LabeledValue>
                    </div>
                </div>
            </section>
            <div class="admin-save-bar">
                <Button type="submit">
                    {t.common.save}
                </Button>

                {#if success}
                    <IconCheck />
                {/if}
            </div>

            {#if err}
                <div class="err">
                    {err}
                </div>
            {/if}
        </Form>
    {/if}
</div>

<style>
    .admin-user-info {
        container-type: inline-size;
        --section-gap: 1.25rem;
    }

    .two-columns {
        display: grid;
        grid-template-columns: repeat(2, minmax(0, 1fr));
        gap: var(--ui-space) var(--section-gap);
    }

    .admin-metadata {
        margin-block-end: var(--ui-space);
    }

    .admin-status-settings {
        padding: 0.5rem var(--ui-space);
        border-radius: var(--border-radius);
        background: var(--ui-container);
        margin-block-end: var(--section-gap);
    }

    .admin-form-section {
        padding: clamp(1rem, 3cqi, 1.5rem);
        border: 1px solid var(--ui-outline);
        border-radius: var(--border-radius);
        min-width: 0;
    }

    .admin-form-section h3 {
        margin: 0 0 var(--ui-space);
        color: var(--ui-text);
        font-size: 1rem;
        font-weight: 600;
        line-height: 1.5rem;
    }

    .edit-fields {
        display: grid;
        grid-auto-rows: max-content;
        gap: var(--ui-space);
    }

    .edit-fields h3 {
        margin: 0;
    }

    .edit-fields > :global(.admin-input-field),
    .admin-access-section :global(.admin-selection-field) {
        min-width: 0;
        margin: 0;
    }
    .edit-fields > :global(.admin-input-field) {
        --ui-field-margin: 0;
    }

    .admin-access-section,
    .admin-activity-section {
        margin-block: var(--section-gap);
    }

    .access-expiration {
        display: grid;
        gap: 0.5rem;
        max-width: 25rem;
        margin-top: var(--ui-space);
    }

    .activity-values > div {
        display: grid;
        align-content: start;
        gap: var(--ui-space);
    }

    .activity-values :global(.admin-labeled-value),
    .admin-metadata :global(.admin-labeled-value) {
        margin: 0;
    }

    @container (width < 35rem) {
        .two-columns:not(.admin-metadata, .admin-status-settings) {
            grid-template-columns: minmax(0, 1fr);
        }
    }

    .admin-save-bar {
        display: flex;
        align-items: center;
        gap: 12px;
        position: sticky;
        bottom: -32px;
        z-index: 2;
        margin: 24px -1px -32px;
        padding: 16px 1px;
        background: var(--ui-surface);
        border-top: 1px solid var(--ui-outline);
    }
    .admin-user-info[data-unsaved='true'] .admin-save-bar {
        border-top-color: var(--ui-primary);
    }
    @media (max-width: 800px) {
        .admin-save-bar {
            bottom: -24px;
            margin-bottom: -24px;
        }
    }
</style>
