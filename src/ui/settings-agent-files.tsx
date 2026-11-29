import { SettingsGroup, SettingsRow } from "./settings-controls";
import { EditorHeader } from "./settings-prompt-list";
import { createSignal, Show } from "solid-js";
import { IconPlus, IconTrash } from "./icons";
import { Picker } from "./picker";
import { t } from "../state/i18n";

import type { AgentInfo, DisabledAgent } from "../engine/store";
import type { NewAgent } from "../engine/native/client";

type Kind = "primary" | "subagent" | "all";

const fieldClass =
    "h-8 w-full rounded-md border border-edge bg-raised/45 px-2.5 text-xs text-ink outline-none transition-colors placeholder:text-ink-faint focus:border-accent";
const promptClass =
    "h-64 w-full resize-y rounded-lg border border-edge bg-bg/50 p-3 font-mono text-xs leading-relaxed text-ink outline-none transition-colors focus:border-accent";
const secondaryButton =
    "rounded-md border border-edge px-3 py-1.5 text-xs text-ink-muted transition-colors hover:border-edge-strong hover:text-ink disabled:opacity-40";
const primaryButton = "rounded-md bg-accent px-3 py-1.5 text-xs font-medium text-accent-ink disabled:opacity-40";
const namePattern = /^[a-z0-9][a-z0-9_-]{0,63}$/;

/** The nav entry that opens the new agent form. */
export function NewAgentItem(props: { active: boolean; onSelect: () => void }) {
    return (
        <button
            type="button"
            class="mt-4 flex w-full items-center gap-2 rounded-md border-t border-edge px-2 pt-4 pb-1.5 text-left text-[length:calc(0.82rem*var(--settings-scale,1))] outline-none transition-colors"
            classList={{ "text-ink": props.active, "text-ink-muted hover:text-ink": !props.active }}
            aria-current={props.active ? "true" : undefined}
            onClick={() => props.onSelect()}
        >
            <IconPlus class="size-3.5" />
            {t("drift.settings.agents.new")}
        </button>
    );
}

/** Writes a new agent to `~/.config/drift/agents`; its model, tools and limits are edited once it exists. */
export function NewAgentForm(props: {
    taken: (name: string) => boolean;
    onCreate: (agent: NewAgent) => Promise<void>;
}) {
    const [name, setName] = createSignal("");
    const [description, setDescription] = createSignal("");
    const [kind, setKind] = createSignal<Kind>("all");
    const [prompt, setPrompt] = createSignal("");
    const [error, setError] = createSignal("");
    const [saving, setSaving] = createSignal(false);
    const problem = () => {
        if (!name()) return "";
        if (!namePattern.test(name())) return t("drift.settings.agents.nameInvalid");

        return props.taken(name()) ? t("drift.settings.agents.nameTaken", { name: name() }) : "";
    };

    async function create() {
        setSaving(true);
        setError("");
        try {
            await props.onCreate({ name: name(), description: description(), kind: kind(), prompt: prompt() });
        } catch (cause) {
            setError(cause instanceof Error ? cause.message : String(cause));
        } finally {
            setSaving(false);
        }
    }

    return (
        <div class="space-y-6">
            <EditorHeader
                title={t("drift.settings.agents.new")}
                description={t("drift.settings.agents.newDescription")}
                actions={
                    <button
                        class={primaryButton}
                        disabled={saving() || !name() || !!problem()}
                        onClick={() => void create()}
                    >
                        {t("drift.settings.agents.create")}
                    </button>
                }
            />
            <SettingsGroup title={t("drift.settings.agents.identity")}>
                <SettingsRow title={t("drift.settings.agents.name")} description={t("drift.settings.agents.nameHint")}>
                    <input
                        aria-label={t("drift.settings.agents.name")}
                        class={`${fieldClass} font-mono sm:w-52`}
                        spellcheck={false}
                        placeholder="reviewer"
                        value={name()}
                        onInput={(event) => setName(event.currentTarget.value.trim())}
                    />
                </SettingsRow>
                <SettingsRow
                    title={t("drift.settings.agents.description")}
                    description={t("drift.settings.agents.descriptionHint")}
                >
                    <input
                        aria-label={t("drift.settings.agents.description")}
                        class={`${fieldClass} sm:w-52`}
                        value={description()}
                        onInput={(event) => setDescription(event.currentTarget.value)}
                    />
                </SettingsRow>
                <SettingsRow title={t("drift.settings.agents.kind")} description={t("drift.settings.agents.kindHint")}>
                    <Picker
                        label={t("drift.settings.agents.kind")}
                        items={(["all", "primary", "subagent"] as const).map((id) => ({
                            id,
                            label: t(`drift.settings.agents.kind.${id}`),
                        }))}
                        selected={kind()}
                        floating
                        bordered
                        chevronAtEnd
                        placement="below"
                        width="13rem"
                        onPick={(id) => setKind(id as Kind)}
                    />
                </SettingsRow>
            </SettingsGroup>
            <SettingsGroup title={t("drift.settings.prompts.agentPrompt")}>
                <div class="py-3">
                    <textarea
                        aria-label={t("drift.settings.prompts.agentPrompt")}
                        class={promptClass}
                        spellcheck={false}
                        placeholder={t("drift.settings.agents.promptPlaceholder")}
                        value={prompt()}
                        onInput={(event) => setPrompt(event.currentTarget.value)}
                    />
                </div>
            </SettingsGroup>
            <Show when={problem() || error()}>
                <div role="alert" class="text-xs text-danger">
                    {problem() || error()}
                </div>
            </Show>
        </div>
    );
}

/**
 * Deletes the user's own agent file, or turns one of Drift's or a bundle's agents off; a workspace's agent and
 * Drift's own jobs have neither.
 */
export function AgentFileAction(props: {
    agent: AgentInfo;
    busy: boolean;
    onDelete: () => void;
    onDisable: () => void;
}) {
    const [confirming, setConfirming] = createSignal(false);
    const deletable = () => props.agent.source === "user";
    const disableable = () =>
        !props.agent.action && (props.agent.source === "builtin" || props.agent.source === "bundle");
    const press = (action: () => void) => {
        if (!confirming()) return setConfirming(true);
        setConfirming(false);
        action();
    };

    return (
        <>
            <Show when={deletable()}>
                <button
                    class="flex items-center gap-1 rounded-md border border-danger/40 px-2 py-1.5 text-xs text-danger hover:bg-danger/10 disabled:opacity-40"
                    disabled={props.busy}
                    title={t("drift.settings.agents.delete")}
                    aria-label={t("drift.settings.agents.delete")}
                    onBlur={() => setConfirming(false)}
                    onClick={() => press(props.onDelete)}
                >
                    {confirming() ? t("drift.settings.agents.confirmDelete") : <IconTrash class="size-3.5" />}
                </button>
            </Show>
            <Show when={disableable()}>
                <button
                    class={secondaryButton}
                    disabled={props.busy}
                    onBlur={() => setConfirming(false)}
                    onClick={() => press(props.onDisable)}
                >
                    {t(confirming() ? "drift.settings.agents.confirmDisable" : "drift.settings.agents.disable")}
                </button>
            </Show>
        </>
    );
}

/** Where an agent's definition lives; empty for Drift's own. */
export function agentSourceNote(agent: AgentInfo) {
    if (agent.source === "builtin") return "";

    return t(`drift.settings.agents.source.${agent.source}`, { name: agent.name });
}

/** An agent a file turned off: the user's own file is deleted to turn it on, a workspace's or bundle's is not touched. */
export function DisabledAgentPanel(props: {
    agent: DisabledAgent;
    busy: boolean;
    error: string;
    onEnable: () => void;
}) {
    return (
        <div>
            <EditorHeader
                title={props.agent.name}
                description={t(`drift.settings.agents.disabledBy.${props.agent.source}`, { name: props.agent.name })}
                actions={
                    <Show when={props.agent.source === "user"}>
                        <button class={primaryButton} disabled={props.busy} onClick={() => props.onEnable()}>
                            {t("drift.settings.agents.enable")}
                        </button>
                    </Show>
                }
            />
            <Show when={props.error}>
                <div role="alert" class="text-xs text-danger">
                    {props.error}
                </div>
            </Show>
        </div>
    );
}
