<script lang="ts">
    import AdminListHeading from '#lib/admin/AdminListHeading.svelte';
    import IconOffice from '#icons/IconOffice.svelte';
    import { onMount } from 'svelte';
    import { useI18nAdmin } from '#state/i18n_admin.svelte.ts';
    import ButtonAddModal from '#lib/button/ButtonAddModal.svelte';
    import ContentAdmin from '#lib/ContentAdmin.svelte';
    import NavButtonTile from '#lib/nav/NavButtonTile.svelte';
    import NavSub from '#lib/nav/NavSub.svelte';
    import OrderSearchBar from '#lib/search_bar/OrderSearchBar.svelte';
    import { fetchGet } from '#api/fetch.ts';
    import { useParam } from '#state/param.svelte.ts';
    import type { ScopeResponse } from '#api/types/scopes.ts';
    import type { ClientResponse } from '#api/types/clients.ts';
    import ClientAddNew from '#lib/admin/clients/ClientAddNew.svelte';
    import ClientDetails from '#lib/admin/clients/ClientDetails.svelte';

    let ta = useI18nAdmin();

    let closeModal: undefined | (() => void) = $state();

    let err = $state('');
    let clients: ClientResponse[] = $state([]);
    let clientsFiltered: ClientResponse[] = $state([]);
    let client: undefined | ClientResponse = $state();
    let cid = useParam('cid');
    let scopesAll: string[] = $state([]);
    // set by the guard inside ClientDetails; a `cid` change is applied to the reactive state
    // before `goto` resolves, so switching clients must be asked for here, not in beforeNavigate
    let guard: (run: () => void) => void = $state(run => run());

    const searchOptions = ['ID', ta.common.name];
    let searchOption = $state(searchOptions[0]);
    let searchValue = $state('');
    const orderOptions = ['ID', ta.common.name];

    onMount(() => {
        fetchClients();
        fetchScopes();
    });

    $effect(() => {
        client = clients.find(c => c.id === cid.get());
    });

    $effect(() => {
        let search = searchValue.toLowerCase();
        if (!search) {
            clientsFiltered = clients;
        } else if (searchOption === searchOptions[0]) {
            clientsFiltered = clients.filter(c => c.id.toLowerCase().includes(search));
        } else if (searchOption === searchOptions[1]) {
            clientsFiltered = clients.filter(c => c.name?.toLowerCase().includes(search));
        }
    });

    async function fetchClients() {
        let res = await fetchGet<ClientResponse[]>('/auth/v1/clients');
        if (res.body) {
            clients = res.body;
        } else {
            err = res.error?.message || 'Error';
        }
    }

    async function fetchScopes() {
        let res = await fetchGet<ScopeResponse[]>('/auth/v1/scopes');
        if (res.body) {
            scopesAll = res.body.map(s => s.name);
        } else {
            err = res.error?.message || 'Error';
        }
    }

    function onChangeOrder(option: string, direction: 'up' | 'down') {
        let up = direction === 'up';
        if (option === orderOptions[0]) {
            clients.sort((a, b) => (up ? a.id.localeCompare(b.id) : b.id.localeCompare(a.id)));
        } else if (option === orderOptions[1]) {
            clients.sort((a, b) =>
                up
                    ? (a.name || a.id).localeCompare(b.name || b.id)
                    : (b.name || b.id).localeCompare(a.name || a.id),
            );
        }
    }

    function onSave() {
        fetchClients();
    }

    async function onAddNew(id: string) {
        closeModal?.();
        await fetchClients();
        guard(() => cid.set(id));
    }
</script>

<NavSub
    detail={!!client}
    onBack={() => guard(() => cid.set(undefined))}
    error={err}
    buttonTilesAriaControls="groups"
>
    <AdminListHeading title={ta.nav.clients} count={clientsFiltered.length} />
    <ButtonAddModal level={clients.length === 0 ? 1 : 2} bind:closeModal alignRight>
        <ClientAddNew onSave={onAddNew} {clients} />
    </ButtonAddModal>
    <OrderSearchBar
        {searchOptions}
        bind:searchOption
        bind:value={searchValue}
        {orderOptions}
        {onChangeOrder}
        searchWidth="min(19.5rem, 100dvw - .5rem)"
    />

    {#snippet buttonTiles()}
        <div class="clientsList">
            {#each clientsFiltered as client (client.id)}
                <NavButtonTile
                    onclick={() => guard(() => cid.set(client.id))}
                    selected={cid.get() === client.id}
                >
                    <div class="navBtn">
                        <div class="admin-row-symbol"><IconOffice width="1.125rem" /></div>
                        <div class="tile">
                            <div class="admin-row-title">{client.name || client.id}</div>
                            <div class="muted">{client.id}</div>
                        </div>
                    </div>
                </NavButtonTile>
            {/each}
        </div>
    {/snippet}
</NavSub>

<ContentAdmin>
    {#if err}
        <div class="err">
            {err}
        </div>
    {/if}

    <div id="groups">
        {#if client}
            <ClientDetails {client} {clients} {scopesAll} bind:guard {onSave} />
        {/if}
    </div>
</ContentAdmin>

<style>
    .clientsList {
        max-height: calc(100dvh - 10rem);
        margin-top: 0.5rem;
        overflow-y: auto;
    }

    .muted {
        height: 1rem;
        opacity: 0.5;
        font-size: 0.8rem;
    }

    .tile {
        line-height: 1rem;
        text-align: left;
        transform: translateY(0.2rem);
    }

    .navBtn {
        display: flex;
        align-items: center;
        gap: 12px;
    }
    .admin-row-symbol {
        display: grid;
        place-items: center;
        width: 36px;
        height: 36px;
        flex-shrink: 0;
        background: var(--ui-container) !important;
        border-radius: var(--border-radius);
        border: 0;
        color: var(--ui-primary);
    }
</style>
