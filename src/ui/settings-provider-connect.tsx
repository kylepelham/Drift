import { ProviderAccounts } from "./settings-provider-accounts";
import { createSignal, Show } from "solid-js";
import { useEngine } from "../engine";
import { t } from "../state/i18n";

import type { ProviderNotice } from "./settings-providers";
import type { JSX } from "solid-js";

export function ProviderConnect(props: {
    providerId: string;
    providerName: string;
    connected: boolean;
    /** The family's other routes, shown before the API key field. */
    tabs?: JSX.Element;
    onNotice: (notice: ProviderNotice) => void;
}) {
    const engine = useEngine();
    const [key, setKey] = createSignal("");
    const [pending, setPending] = createSignal<"connect" | "disconnect" | null>(null);
    const [error, setError] = createSignal("");
    const accounts = () => engine.state.providerAccounts[props.providerId] ?? [];

    function fail(message: string) {
        setError(message);
        setPending(null);
        props.onNotice({ tone: "error", text: message });
    }

    async function finish(request: Promise<{ ok: boolean; connected: boolean }>) {
        const result = await request.catch(() => ({ ok: false, connected: props.connected }));
        if (!result.ok) {
            fail(t("drift.provider.connectFailed", { provider: props.providerName }));
            return;
        }
        if (!result.connected) {
            fail(t("drift.provider.savedUnavailable", { provider: props.providerName }));
            return;
        }

        setKey("");
        setPending(null);
        props.onNotice({ tone: "success", text: t("drift.provider.connected", { provider: props.providerName }) });
    }

    async function connectApi() {
        if (!key().trim()) return;

        setPending("connect");
        setError("");
        await finish(engine.actions.setProviderKey(props.providerId, key().trim()));
    }

    async function disconnect() {
        setPending("disconnect");
        setError("");

        const result = await engine.actions.disconnectProvider(props.providerId);
        setPending(null);
        if (!result.ok) {
            fail(t("drift.provider.disconnectFailed", { provider: props.providerName }));
            return;
        }
        if (result.connected) {
            props.onNotice({
                tone: "warning",
                text: t("drift.provider.credentialRemovedStillConnected", { provider: props.providerName }),
            });
            return;
        }

        props.onNotice({ tone: "success", text: t("drift.provider.disconnected", { provider: props.providerName }) });
    }

    return (
        <div class="mx-3 mb-3 space-y-3 rounded-lg border border-edge bg-surface/55 p-3 shadow-sm shadow-black/5">
            <Show when={props.tabs || props.connected}>
                <div class="flex items-center gap-2">
                    <div class="flex min-w-0 flex-1 flex-wrap gap-1.5">{props.tabs}</div>
                    <Show when={props.connected}>
                        <button
                            class="h-8 shrink-0 rounded-md border border-danger/40 px-3 text-xs font-medium text-danger transition-colors hover:border-danger/60 hover:bg-danger/10 disabled:opacity-40"
                            disabled={pending() !== null}
                            onClick={() => void disconnect()}
                        >
                            {pending() === "disconnect" ? t("drift.provider.disconnecting") : t("common.disconnect")}
                        </button>
                    </Show>
                </div>
            </Show>
            <div class="flex gap-2">
                <input
                    type="password"
                    class="h-9 min-w-0 flex-1 rounded-md border border-edge bg-overlay/50 px-2.5 text-sm outline-none transition-colors focus:border-edge-strong"
                    placeholder={t("provider.connect.apiKey.placeholder")}
                    value={key()}
                    onInput={(event) => setKey(event.currentTarget.value)}
                    onKeyDown={(event) => event.key === "Enter" && void connectApi()}
                />
                <button
                    class="h-9 rounded-md bg-accent px-3.5 text-xs font-medium text-accent-ink transition-colors hover:brightness-105 disabled:opacity-40"
                    disabled={pending() !== null || !key().trim()}
                    onClick={() => void connectApi()}
                >
                    {t(providerConnectLabel(pending() === "connect", props.connected, accounts().length > 0))}
                </button>
            </div>
            <Show when={accounts().length > 0}>
                <ProviderAccounts
                    providerId={props.providerId}
                    providerName={props.providerName}
                    accounts={accounts()}
                    onNotice={props.onNotice}
                />
            </Show>
            <Show when={error()}>
                <div class="rounded-md border border-danger/30 bg-danger/5 px-2.5 py-2 text-xs text-danger">
                    {error()}
                </div>
            </Show>
        </div>
    );
}

export function ProviderTab(props: { active: boolean; title?: string; onClick: () => void; children: JSX.Element }) {
    return (
        <button
            type="button"
            class="flex items-center gap-1.5 rounded-full border px-3 py-1 text-xs transition-colors"
            classList={{
                "border-accent/50 bg-accent/10 text-ink": props.active,
                "border-edge text-ink-faint hover:border-edge-strong hover:text-ink-muted": !props.active,
            }}
            title={props.title}
            aria-pressed={props.active}
            onClick={() => props.onClick()}
        >
            {props.children}
        </button>
    );
}

/** A second key joins the stored credentials rather than replacing the one already saved. */
function providerConnectLabel(connecting: boolean, connected: boolean, beside: boolean) {
    if (connecting) return "provider.connect.status.inProgress";
    if (beside) return "drift.provider.accounts.addKey";

    return connected ? "common.save" : "common.connect";
}
