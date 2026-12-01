import { applyProviderCatalog } from "../state/provider-cache";
import { t } from "../state/i18n";

import type { LocalServerInput } from "./native/client";
import type { ActionContext } from "./actions-context";
import type { ProviderAuthResult } from "./actions";
import type { components } from "./native/types";

const switchMessages: Record<components["schemas"]["SwitchReason"], string> = {
    limit: "drift.provider.accounts.switched",
    reset: "drift.provider.accounts.returned",
    model: "drift.provider.accounts.switchedForModel",
    refusal: "drift.provider.accounts.switchedForRefusal",
};

/** The notice key for why a turn moved to another account. */
export function switchMessage(reason: components["schemas"]["SwitchReason"]) {
    return switchMessages[reason];
}

type Event = components["schemas"]["Event"];

/** Provider catalog refresh and locally stored API keys. */
export function createProviderActions({ requireClient, state, set, notice }: ActionContext) {
    async function refreshProviders() {
        const providers = await requireClient()
            .providers()
            .catch(() => undefined);
        if (!providers) return false;

        applyProviderCatalog(set, {
            all: providers,
            connected: providers.filter((p) => p.connected).map((p) => p.id),
            default: {},
        });
        set("providerAccounts", Object.fromEntries(providers.map((p) => [p.id, p.accounts])));

        return true;
    }

    /** Runs one account change and reloads the list; false when the engine refused it. */
    async function changeAccounts(change: Promise<void>) {
        const done = await change.then(() => true).catch(() => false);
        await refreshProviders();

        return done;
    }

    const reorderProviderAccounts = (id: string, order: string[]) =>
        changeAccounts(requireClient().reorderProviderAccounts(id, order));

    const renameProviderAccount = (id: string, account: string, label: string) =>
        changeAccounts(requireClient().changeProviderAccount(id, account, { label }));

    const setProviderAccountCyberVerified = (id: string, account: string, cyberVerified: boolean) =>
        changeAccounts(requireClient().changeProviderAccount(id, account, { cyberVerified }));

    const removeProviderAccount = (id: string, account: string) =>
        changeAccounts(requireClient().removeProviderAccount(id, account));

    const setProviderAccountFastOnly = (id: string, account: string, fastOnly: boolean) =>
        changeAccounts(requireClient().changeProviderAccount(id, account, { fastOnly }));

    const providerName = (id: string) => state.providers.find((entry) => entry.id === id)?.name ?? id;

    /** Keeps the usage an account reports, and tells the user when a turn moved to another account or speed. */
    function applyProviderEvent(event: Event) {
        if (event.type === "provider.limits" && state.providerAccounts[event.provider])
            set("providerAccounts", event.provider, (account) => account.id === event.account, "limits", event.limits);
        if (event.type === "provider.slowed")
            notice({
                title: providerName(event.provider),
                message: t(event.ultra ? "drift.provider.slowedUltra" : "drift.provider.slowed"),
                variant: "info",
                duration: event.ultra ? 20000 : 8000,
            });
        if (event.type !== "provider.switched") return;

        const provider = providerName(event.provider);
        const account = event.label ?? t("drift.provider.accounts.unnamed", { number: event.position });
        notice({
            title: provider,
            message: t(switchMessage(event.reason), { account, provider }),
            variant: "info",
            duration: 8000,
        });
    }

    async function setProviderKey(id: string, key: string): Promise<ProviderAuthResult> {
        await requireClient().setProviderKey(id, key);
        await refreshProviders();
        return { ok: true, connected: state.connected.includes(id) };
    }

    const localServer = (id: string) => requireClient().localServer(id);

    /** Saves where a local server listens and its window limit; the engine asks it again before answering. */
    async function setLocalServer(id: string, input: LocalServerInput) {
        const saved = await requireClient().setLocalServer(id, input);
        await refreshProviders();

        return saved;
    }

    async function disconnectProvider(id: string): Promise<ProviderAuthResult> {
        await requireClient().removeProviderCredentials(id);
        await refreshProviders();
        return { ok: true, connected: state.connected.includes(id) };
    }

    return {
        refreshProviders,
        reloadProviders: refreshProviders,
        setProviderKey,
        localServer,
        setLocalServer,
        disconnectProvider,
        reorderProviderAccounts,
        renameProviderAccount,
        setProviderAccountCyberVerified,
        removeProviderAccount,
        setProviderAccountFastOnly,
        applyProviderEvent,
    };
}
