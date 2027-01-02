<script lang="ts">
    import { onMount } from 'svelte';
    import Button from '#lib/button/Button.svelte';
    import Modal from '#lib/Modal.svelte';
    import IconKey from '#icons/IconKey.svelte';
    import IconClock from '#icons/IconClock.svelte';
    import IconEnvelope from '#icons/IconEnvelope.svelte';
    import { useI18n } from '#state/i18n.svelte.ts';
    import type { ActiveOtp } from '#api/types/authorize.ts';
    import { otpDisplayName } from '#mfa/otp/mod.ts';

    let {
        hasPasskey,
        activeOtps,
        isDisabled = false,
        onSelect,
        onError,
    }: {
        hasPasskey: boolean;
        activeOtps: ActiveOtp[];
        isDisabled?: boolean;
        /** Without an `otp`, the user has selected the passkey. */
        onSelect: (otp?: ActiveOtp) => void;
        onError: (error: string) => void;
    } = $props();

    let t = useI18n();

    let showModal = $state(false);
    // a selection unmounts this component, which must not count as a cancel
    let selected = false;

    onMount(() => {
        showModal = true;
    });

    function select(otp?: ActiveOtp) {
        selected = true;
        onSelect(otp);
    }

    function onModalClose() {
        if (!selected) {
            onError(t.mfa.requestCanceled);
        }
    }
</script>

<Modal bind:showModal onClose={onModalClose} ariaLabel={t.authorize.mfaSelectionDesc}>
    <div class="mfaSelection flex-col gap-05">
        <p>{t.authorize.mfaSelectionDesc}</p>

        {#if hasPasskey}
            <div class="btn flex-col">
                <Button ariaLabel={t.authorize.usePasskey} onclick={() => select()} {isDisabled}>
                    <div class="flex gap-05">
                        <IconKey width="1.2rem" />
                        {t.authorize.usePasskey}
                    </div>
                </Button>
            </div>
        {/if}

        {#each activeOtps as otp (otp.otp_id)}
            {@const label =
                otp.otp_kind === 'email' ? t.authorize.useEmailCode : otpDisplayName(t, otp)}
            <div class="btn flex-col">
                <Button level={2} ariaLabel={label} onclick={() => select(otp)} {isDisabled}>
                    <div class="flex gap-05">
                        {#if otp.otp_kind === 'email'}
                            <IconEnvelope width="1.2rem" />
                        {:else}
                            <IconClock width="1.2rem" />
                        {/if}
                        {label}
                    </div>
                </Button>
            </div>
        {/each}
    </div>
</Modal>

<style>
    .mfaSelection {
        max-width: 22rem;
    }

    .btn {
        margin: 0.8rem 0 0.5rem 0;
        display: flex;
    }

    .btn :global(button) {
        width: 100%;
    }
</style>
