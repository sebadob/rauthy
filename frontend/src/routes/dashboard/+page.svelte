<script lang="ts">
    import { onMount } from 'svelte';
    import { fetchGet } from '#api/fetch.ts';
    import type { DashboardClientResponse } from '#api/types/clients.ts';
    import ClientDashboard from '#lib/ClientDashboard.svelte';
    import PublicPage from '#lib/PublicPage.svelte';

    let dashboardClients: DashboardClientResponse[] = $state([]);

    onMount(() => {
        fetchDashboard();
    });

    async function fetchDashboard() {
        let res = await fetchGet<DashboardClientResponse[]>(
            '/auth/v1/dashboard_data',
            'json',
            'noRedirect',
        );
        dashboardClients = res.status === 200 ? (res.body ?? []) : [];
    }
</script>

<svelte:head>
    <title>Rauthy Clients</title>
</svelte:head>

<PublicPage>
    <section class="public-card dashboard-page" aria-label="Client dashboard">
        <ClientDashboard clients={dashboardClients} standalone />
    </section>
</PublicPage>

<style>
    .dashboard-page {
        display: grid;
        width: max-content;
        max-width: 100%;
    }
</style>
