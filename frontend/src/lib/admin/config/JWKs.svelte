<script lang="ts">
    import { onMount } from 'svelte';
    import Button from '#lib/button/Button.svelte';
    import Section from '#lib/Section.svelte';
    import { fetchGet, fetchPost } from '#api/fetch.ts';
    import type { JWKSCerts, JWKSPublicKeyCerts } from '#api/types/oidc.ts';
    import Expandable from '#lib/Expandable.svelte';
    import LabeledValue from '#lib/LabeledValue.svelte';
    import { useI18nAdmin } from '#state/i18n_admin.svelte.ts';
    import IconCheck from '#icons/IconCheck.svelte';

    let ta = useI18nAdmin();

    let certs: JWKSPublicKeyCerts[] = $state([]);
    let isLoading = $state(false);
    let err = $state('');
    let success = $state(false);

    onMount(() => {
        fetchCerts();
    });

    async function fetchCerts() {
        let res = await fetchGet<JWKSCerts>('/auth/v1/oidc/certs');
        if (res.body) {
            certs = res.body.keys;
        } else {
            err = res.error?.message || 'Error';
        }
    }

    async function onSubmit() {
        err = '';
        isLoading = true;

        let res = await fetchPost(`/auth/v1/oidc/rotate_jwk`);
        if (res.error) {
            err = res.error.message;
        } else {
            success = true;
            setTimeout(() => {
                success = false;
            }, 3000);
            await fetchCerts();
        }

        isLoading = false;
    }
</script>

<h2 class="ui-page-title">Json Web Keys</h2>

<div class="ui-section-stack">
    <Section>
        {#snippet actions()}
            <div class="flex gap-05">
                <Button onclick={onSubmit} {isLoading}>{ta.jwks.rotateKeys}</Button>
                {#if success}<IconCheck />{/if}
            </div>
        {/snippet}
        <p class="ui-muted-copy">{ta.jwks.p1}</p>
        <p class="ui-muted-copy">{ta.jwks.p2}</p>
        <p class="ui-muted-copy">{ta.jwks.p3}</p>
        {#if err}<p class="err" role="alert">{err}</p>{/if}
    </Section>
    <div class="ui-section-stack">
        {#each certs as jwk (jwk.kid)}
            <Expandable>
                {#snippet summary()}
                    <div class="font-mono">
                        {jwk.alg}
                        /
                        {jwk.kid}
                    </div>
                {/snippet}
                {#snippet details()}
                    <LabeledValue label="Key ID" mono>
                        {jwk.kid}
                    </LabeledValue>
                    <LabeledValue label={ta.jwks.type} mono>
                        {jwk.kty}
                    </LabeledValue>
                    <LabeledValue label={ta.jwks.alg} mono>
                        {jwk.alg}
                    </LabeledValue>

                    {#if jwk.crv}
                        <LabeledValue label="Curve" mono>
                            {jwk.crv}
                        </LabeledValue>
                    {/if}
                    {#if jwk.n}
                        <LabeledValue label="n" mono>
                            <div class="key-material">
                                {jwk.n}
                            </div>
                        </LabeledValue>
                    {/if}
                    {#if jwk.e}
                        <LabeledValue label="e" mono>
                            {jwk.e}
                        </LabeledValue>
                    {/if}
                    {#if jwk.x}
                        <LabeledValue label="x" mono>
                            {jwk.x}
                        </LabeledValue>
                    {/if}
                    {#if jwk.pub}
                        <LabeledValue label="pub" mono>
                            <div class="key-material">
                                {jwk.pub}
                            </div>
                        </LabeledValue>
                    {/if}
                {/snippet}
            </Expandable>
        {/each}
    </div>
</div>

<style>
    .key-material {
        max-width: 35rem;
        word-break: break-all;
    }
</style>
