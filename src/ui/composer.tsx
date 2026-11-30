import { backgroundWork, modelInfo, needsProvider, resolveModel, savedChoice, sessionBusy } from "../engine/store";
import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show, untrack } from "solid-js";
import { activeWorkspace, pickWorkspace, workspaces, workspacesReady } from "../state/workspaces";
import { createComposerSubmissionGuard, createComposerSubmit } from "./composer-submit";
import { prepareAttachmentsForSend, unsupportedModelAttachment } from "../attachments";
import { dictationActive, stopDictation, toggleDictation } from "../voice/dictation";
import { dictationEnabled, dictationModel, dictationProvider } from "../state/voice";
import { removeReviewComment, reviewCommentsFile } from "../state/review-comments";
import { appKeyFree, onKeybind, takesKeys, withShortcut } from "../state/keybinds";
import { createMentionAutocomplete, mentionFiles } from "./composer-mentions";
import { clearMessageCursor, messageCursor } from "../state/message-cursor";
import { compactModelName, connectedModelItems } from "./composer-models";
import { AttachmentChip, CommentChip } from "./composer-attachment-chip";
import { emitThreadCreated, transformComposerSubmit } from "../plugins";
import { defaultVisibleModelIds, ModelManager } from "./model-manager";
import { modelInstalled, refreshVoiceModels } from "../voice/models";
import { selectedSession, selectSession } from "../state/selection";
import { agentLabel, reasoningLevelLabel, t } from "../state/i18n";
import { interruptResponseAnimations } from "./response-animation";
import { createAttachmentStager } from "./composer-attachments";
import { ComposerMentionMenu } from "./composer-mention-menu";
import { ComposerSlashMenu } from "./composer-slash-menu";
import { ComposerAttention } from "./composer-attention";
import { createWindowFileDrop } from "./composer-drop";
import { appendDictation } from "../voice/transcript";
import { stopReadAloud } from "../voice/read-aloud";
import { createSlashMenu } from "./composer-slash";
import { Picker, type PickerItem } from "./picker";
import { DictationStatus } from "./composer-voice";
import { ComposerQueue } from "./composer-queue";
import { variantNames } from "../engine/catalog";
import { openSettings } from "../state/settings";
import { ComposerSend } from "./composer-send";
import { ComposerStop } from "./composer-stop";
import { ProviderIcon } from "./provider-icon";
import { touchInput } from "../state/screen";
import { actionFailed } from "./workspaces";
import { shellInvoke } from "../shell";
import { useEngine } from "../engine";
import {
    canNavigateComposerHistory,
    clearComposerDraft,
    composerDraft,
    composerHistory,
    composerScope,
    migrateComposerDraft,
    navigateComposerHistory,
    patchComposerDraft,
    recordComposerHistory,
    setComposerDraft,
    type ComposerDraft,
    type StagedFile,
} from "../state/composer";
import {
    clearEdits,
    draftAccount,
    modelVisible,
    prefsFor,
    seedPrefs,
    sendableVariant,
    takeDraftAccount,
    updatePrefs,
} from "../state/prefs";
import {
    IconBranch,
    IconCheck,
    IconLayers,
    IconMic,
    IconPaperclip,
    IconPlug,
    IconShieldCheck,
    IconSparkles,
} from "./icons";

import type { CapabilitySuggestion } from "./composer-mentions";

// Autosize ceiling; matches the textarea's `max-h-50` (12.5rem).
const maxComposerHeightPx = 200;
// The OS clipboard is written after the browser finishes its own copy, so ours lands last and wins.
const clipboardRepublishDelayMs = 100;

export function composerSelection(value: string, start: number, end: number) {
    return value.slice(Math.min(start, end), Math.max(start, end));
}

export function composerSendKey(event: KeyboardEvent, touch: boolean) {
    return event.key === "Enter" && !event.shiftKey && (!touch || event.ctrlKey || event.metaKey);
}

export function Composer() {
    const engine = useEngine();
    const [manageModels, setManageModels] = createSignal(false);
    const [capabilitySkills, setCapabilitySkills] = createSignal<Awaited<ReturnType<typeof engine.actions.skills>>>([]);
    const [capabilityPlugins, setCapabilityPlugins] = createSignal<Awaited<ReturnType<typeof engine.actions.plugins>>>(
        [],
    );
    const [capabilityTools, setCapabilityTools] = createSignal<string[]>([]);
    const [capabilitiesLoading, setCapabilitiesLoading] = createSignal(false);
    const [capabilityRefresh, setCapabilityRefresh] = createSignal(0);
    // A new thread may start in its own worktree; the engine makes it before the first reply.
    const [inWorktree, setInWorktree] = createSignal(false);
    // Ultra for a thread not started yet; it is set on the thread before its first prompt goes.
    const [ultraNext, setUltraNext] = createSignal(false);
    const ultraOn = () => {
        const id = selectedSession();
        return id ? !!engine.state.sessions[id]?.ultra : ultraNext();
    };
    const toggleUltra = () => {
        const id = selectedSession();
        if (id) void engine.actions.setUltra(id, !ultraOn());
        else setUltraNext(!ultraNext());
    };
    const [fileError, setFileError] = createSignal("");
    const [submissionVersion, setSubmissionVersion] = createSignal(0);
    const [historyNavigation, setHistoryNavigation] = createSignal<{
        scope: string;
        index: number;
        saved: ComposerDraft | null;
        displayed: ComposerDraft;
    } | null>(null);
    let area!: HTMLTextAreaElement;
    let areaFrame!: HTMLDivElement;
    let filePicker!: HTMLInputElement;

    const submissionGuard = createComposerSubmissionGuard(() => setSubmissionVersion((value) => value + 1));

    const scope = () => composerScope(selectedSession(), activeWorkspace()?.id);
    const draft = () => composerDraft(scope()).text;
    const staged = () => composerDraft(scope()).staged;
    const mentions = () => composerDraft(scope()).mentions;
    const comments = () => composerDraft(scope()).comments;
    const setDraft = (text: string) => {
        setHistoryNavigation(null);
        patchComposerDraft(scope(), { text });
    };
    const setStaged = (value: StagedFile[] | ((current: StagedFile[]) => StagedFile[])) => {
        setHistoryNavigation(null);

        const key = scope();
        const current = composerDraft(key).staged;
        patchComposerDraft(key, { staged: typeof value === "function" ? value(current) : value });
    };
    const setMentions = (mentions: string[]) => patchComposerDraft(scope(), { mentions });

    // Only finalized speech reaches the draft, so live text can never rewrite what was typed.
    function appendVoice(segment: string, key: string) {
        setHistoryNavigation(null);
        patchComposerDraft(key, { text: appendDictation(composerDraft(key).text, segment) });
    }

    // A cloud provider needs no download; a missing key is reported by the first phrase.
    function toggleVoice() {
        if (dictationProvider() === "local" && !modelInstalled(dictationModel())) return openSettings("Voice");
        const key = scope();
        void toggleDictation((segment) => appendVoice(segment, key), engine.actions.transcribeSpeech);
    }

    const addFiles = createAttachmentStager({
        scope,
        selectedModel: () => modelInfo(engine.state, resolveModel(engine.state, prefs().model)),
        setFileError,
        staging: () => setHistoryNavigation(null),
    });

    const dropActive = createWindowFileDrop({ ready: () => ready(), addFiles, setFileError });

    let previousScope = scope();
    createEffect(() => {
        const nextScope = scope();
        if (nextScope !== previousScope) {
            stopReadAloud();
            stopDictation();
            const navigation = untrack(historyNavigation);
            if (navigation?.saved && composerDraft(navigation.scope) === navigation.displayed) {
                setComposerDraft(navigation.scope, navigation.saved);
            }
            setHistoryNavigation(null);
            previousScope = nextScope;
        }
        slash.setDismissed(false);
        mention.setQuery(null);
        setFileError("");
    });

    // Tracks draft, not just scope: programmatic restores (revert, /undo) must re-measure.
    createEffect(() => {
        draft();
        queueMicrotask(() => {
            if (!area) return;
            resize();
        });
    });

    const slash = createSlashMenu({
        engine,
        area: () => area,
        draft,
        setDraft,
        resize: () => resize(),
    });

    const mention = createMentionAutocomplete({
        area: () => area,
        draft,
        setDraft,
        mentions,
        setMentions,
        ready: () => ready(),
        findFiles: (query) => engine.actions.findFiles(query),
        capabilities: () => capabilityItems(),
        activateCapability: (item) => void toggleCapability(item),
        resize: () => resize(),
    });

    const reloadCapabilities = () => setCapabilityRefresh((value) => value + 1);

    let capabilityRequest = 0;
    createEffect(() => {
        capabilityRefresh();
        const workspace = activeWorkspace()?.path;
        const request = ++capabilityRequest;
        if (!ready()) {
            setCapabilitiesLoading(false);
            return;
        }
        setCapabilitiesLoading(true);
        void Promise.all([engine.actions.skills(workspace), engine.actions.plugins(), engine.actions.toolNames(workspace)])
            .then(([skills, plugins, tools]) => {
                if (request !== capabilityRequest) return;
                setCapabilitySkills(skills);
                setCapabilityPlugins(plugins);
                setCapabilityTools(tools.map((tool) => tool.name));
            })
            .catch((cause: unknown) => {
                if (request === capabilityRequest) actionFailed(engine, t("drift.composer.capabilities"), cause);
            })
            .finally(() => {
                if (request === capabilityRequest) setCapabilitiesLoading(false);
            });
    });

    const capabilityItems = createMemo<CapabilitySuggestion[]>(() => [
        ...engine.state.agents
            .filter((agent) => !agent.hidden && agent.mode !== "subagent")
            .map((agent) => ({
                kind: "agent" as const,
                id: agent.name,
                label: agent.name,
                detail: agent.description,
                enabled: agent.name === prefs().agent,
            })),
        ...capabilitySkills().map((skill) => ({
            kind: "skill" as const,
            id: skill.path,
            label: skill.name,
            detail: skill.description,
            enabled: skill.enabled,
        })),
        ...capabilityPlugins().map((plugin) => ({
            kind: "plugin" as const,
            id: plugin.path,
            label: plugin.name,
            detail: plugin.error ?? plugin.capabilities?.join(", "),
            enabled: plugin.enabled,
        })),
        ...capabilityTools().map((tool) => ({
            kind: "tool" as const,
            id: tool,
            label: tool,
            detail: t("drift.composer.capability.available"),
            enabled: true,
        })),
    ]);

    async function toggleCapability(item: CapabilitySuggestion) {
        try {
            if (item.kind === "agent") {
                updatePrefs(selectedSession(), { agent: item.id });
                return;
            }
            if (item.kind === "tool") {
                setDraft(`${draft()} Use the ${item.label} tool.`.trimStart());
                return;
            }
            if (item.kind === "skill") {
                const found = capabilitySkills().find((skill) => skill.path === item.id);
                if (!found) return;
                setCapabilitySkills(
                    await engine.actions.setSkillEnabled(
                        found.path,
                        !found.enabled,
                        found.workspace ? activeWorkspace()?.path : undefined,
                    ),
                );
            } else {
                await engine.actions.setPluginEnabled(item.id, !item.enabled);
                setCapabilityPlugins(await engine.actions.reloadPlugins());
            }
        } catch (cause) {
            actionFailed(engine, item.label, cause);
        }
    }

    const busy = () => {
        const id = selectedSession();
        return !!id && sessionBusy(engine.state, id);
    };
    const work = () => {
        const id = selectedSession();
        return id ? backgroundWork(engine.state, id) : { workers: 0, commands: 0 };
    };
    const stop = (only?: "turn") => {
        interruptResponseAnimations();
        stopReadAloud();
        void engine.actions.abort(selectedSession()!, only);
    };
    const online = () => engine.state.connection === "online";
    const ready = () => online() && !!activeWorkspace();
    // A first run has no folder to chat in, then no model to talk to: the composer says so and opens the step when clicked.
    const firstWorkspace = () => workspacesReady() && workspaces().length === 0;
    const noModel = () => ready() && needsProvider(engine.state);
    const placeholder = () => {
        if (firstWorkspace()) return t("drift.composer.addWorkspace");
        if (!activeWorkspace()) return t("drift.composer.selectWorkspace");
        if (!online()) return t("drift.composer.connecting");
        if (noModel()) return t("drift.composer.connectProvider");
        return busy() ? `${t("drift.prompt.steer")}...` : t("prompt.placeholder.simple");
    };
    const takeFirstStep = () => {
        if (!firstWorkspace()) return openSettings("Providers");
        void pickWorkspace().catch((cause: unknown) => actionFailed(engine, t("drift.sidebar.addWorkspace"), cause));
    };

    const availableModelItems = createMemo<PickerItem[]>(() => connectedModelItems(engine.state));
    const defaultModelIds = createMemo(() => defaultVisibleModelIds(availableModelItems()));
    const modelItems = createMemo(() =>
        availableModelItems().filter((item) => modelVisible(item.id, defaultModelIds().has(item.id))),
    );

    const agentItems = createMemo<PickerItem[]>(() =>
        engine.state.agents
            .filter(
                (agent) => agent.mode !== "subagent" && !agent.hidden,
            )
            .map((agent) => ({
                id: agent.name,
                label: agentLabel(agent.name),
                hint: agent.description,
            })),
    );

    const prefs = () => {
        return prefsFor(selectedSession(), savedChoice(engine.state, selectedSession()));
    };
    const model = () => resolveModel(engine.state, prefs().model);
    const modelName = () => modelInfo(engine.state, model())?.name;
    const modelId = () => {
        const ref = model();
        return ref ? `${ref.providerID}/${ref.modelID}` : undefined;
    };

    const variants = createMemo(() => {
        const info = modelInfo(engine.state, model());
        return variantNames(info);
    });
    const variantItems = createMemo<PickerItem[]>(() => [
        { id: "default", label: t("common.default") },
        ...variants().map((name) => ({ id: name, label: reasoningLevelLabel(name) })),
    ]);
    const variant = () => {
        const pref = prefs().variant;
        return pref && variants().includes(pref) ? pref : undefined;
    };

    // Set for the length of one submission sent as a queued prompt rather than a steer.
    let queueing = false;
    const submit = createComposerSubmit(
        {
            scope,
            session: selectedSession,
            workspace: activeWorkspace,
            online,
            draft: composerDraft,
            prepare(existing) {
                const selectedPrefs = prefsFor(existing, savedChoice(engine.state, existing));
                const selectedModel = resolveModel(engine.state, selectedPrefs.model);
                const selectedVariants = variantNames(modelInfo(engine.state, selectedModel));

                return {
                    selectedPrefs,
                    selectedModel,
                    selectedVariant: sendableVariant(selectedPrefs.variant, selectedVariants),
                    worktree: !existing && inWorktree(),
                    ultra: !existing && ultraNext(),
                    account: existing ? undefined : draftAccount(),
                };
            },
            transform: transformComposerSubmit,
            newSession: engine.actions.newSession,
            sessionScope: (id) => composerScope(id),
            migrateDraft: migrateComposerDraft,
            selectSession,
            sessionCreated(id) {
                seedPrefs(id);
                emitThreadCreated(id);
            },
            async send(id, text, snapshot, workspace, prepared) {
                const unsupported = unsupportedModelAttachment(
                    snapshot.staged,
                    modelInfo(engine.state, prepared.selectedModel),
                );
                if (unsupported) {
                    const message = t("drift.composer.modelUnsupported", {
                        filename: unsupported.attachment.filename,
                        kind: t(`drift.attachment.kind.${unsupported.kind}`),
                        model: modelInfo(engine.state, prepared.selectedModel)?.name ?? t("command.category.model"),
                    });
                    setFileError(message);
                    return { ok: false as const, error: message };
                }

                if (prepared.ultra) {
                    await engine.actions.setUltra(id, true);
                    setUltraNext(false);
                }
                if (prepared.account) {
                    const account = takeDraftAccount(prepared.selectedModel?.providerID);
                    if (account) await engine.actions.setSessionAccount(id, account);
                }
                const attachments = await prepareAttachmentsForSend(snapshot.staged);
                const files = [
                    ...mentionFiles(text, snapshot.mentions, workspace.path),
                    ...attachments.files,
                    ...(snapshot.comments.length ? [reviewCommentsFile(snapshot.comments)] : []),
                ];
                const prompt = [text, attachments.text].filter(Boolean).join("\n\n");
                const result = await engine.actions.send(id, prompt, {
                    model: prepared.selectedModel,
                    agent: prepared.selectedPrefs.agent,
                    variant: prepared.selectedVariant,
                    files,
                    queue: queueing,
                    worktree: prepared.worktree,
                });
                if (result.ok) clearEdits(id);
                if (result.ok && prepared.worktree) setInWorktree(false);

                return result;
            },
            admitted(key, snapshot, historyDraft) {
                stopDictation();
                stopReadAloud();
                recordComposerHistory(historyDraft);
                setHistoryNavigation(null);
                clearComposerDraft(key, snapshot);
                setFileError("");
                resize();
                if (!touchInput()) queueMicrotask(() => area.focus());
            },
            failed(error) {
                engine.actions.notice({
                    message: error instanceof Error ? error.message : String(error),
                    variant: "error",
                });
            },
        },
        submissionGuard,
    );

    /** Sends the draft, queued behind the running turn when `queue` is set: Alt+Enter, Alt-click or a long press. */
    async function submitAs(queue: boolean) {
        if (noModel()) return openSettings("Providers");
        queueing = queue;
        try {
            return await submit();
        } finally {
            queueing = false;
        }
    }

    const submitting = () => {
        submissionVersion();
        return submissionGuard.has(scope());
    };

    function onKey(event: KeyboardEvent) {
        if (event.isComposing) return;

        const send = composerSendKey(event, touchInput());
        if (send && submitting()) {
            event.preventDefault();
            return;
        }

        if (mention.open() && mention.handleKey(event)) return;
        if (slash.active() && slash.handleKey(event)) return;
        if (event.key === "Escape" && escapeTurn()) {
            event.preventDefault();
            return;
        }
        if (["ArrowUp", "ArrowDown"].includes(event.key) && browseHistory(event)) return;

        if (event.key === "Tab") {
            event.preventDefault();
            cycleAgent(event.shiftKey ? -1 : 1);
            return;
        }

        if (!send) return;

        event.preventDefault();
        void submitAs(event.altKey);
    }

    /** Escape first lets go of a highlighted message, then stops the running turn. */
    function escapeTurn() {
        if (messageCursor()) {
            clearMessageCursor();
            return true;
        }
        if (!busy()) return false;
        stop("turn");
        return true;
    }

    function browseHistory(event: KeyboardEvent) {
        if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return false;
        if (area.selectionStart !== area.selectionEnd) return false;

        const direction = event.key === "ArrowUp" ? "up" : "down";
        const active = historyNavigation();
        if (!canNavigateComposerHistory(direction, draft(), area.selectionStart, !!active)) return false;

        const result = navigateComposerHistory(
            composerHistory(),
            { index: active?.index ?? -1, saved: active?.saved ?? null },
            composerDraft(scope()),
            direction,
        );
        if (!result) return false;

        const key = scope();
        setComposerDraft(key, result.draft);
        setHistoryNavigation(
            result.navigation.index < 0
                ? null
                : {
                      scope: key,
                      index: result.navigation.index,
                      saved: result.navigation.saved,
                      displayed: result.draft,
                  },
        );
        slash.setDismissed(true);
        mention.setQuery(null);
        event.preventDefault();
        queueMicrotask(() => {
            resize();
            area.focus();

            const position = result.cursor === "start" ? 0 : result.draft.text.length;
            area.setSelectionRange(position, position);
        });

        return true;
    }

    function focusArea() {
        if (area.disabled) return;
        area.focus();
        area.setSelectionRange(area.value.length, area.value.length);
    }

    /** A character typed while nothing editable has focus starts a message instead of going nowhere. */
    function typeIntoComposer(event: KeyboardEvent) {
        if (event.key.length !== 1 || event.ctrlKey || event.altKey || event.metaKey) return;
        if (!appKeyFree(event) || area.disabled || touchInput()) return;
        const target = event.target instanceof HTMLElement ? event.target : null;
        if (target && target !== document.body && (event.key === " " || takesKeys(target))) return;
        area.focus();
    }

    function cycleAgent(step: number) {
        const items = agentItems();
        if (items.length < 2) return;

        const index = items.findIndex((item) => item.id === prefs().agent);
        updatePrefs(selectedSession(), { agent: items[(index + step + items.length) % items.length].id });
    }

    function resize() {
        // Hold the frame's height while measuring at `auto`, or each key would jolt the transcript's scroll.
        const current = area.offsetHeight;
        areaFrame.style.height = `${current}px`;
        area.style.height = "auto";

        const scrollHeight = area.scrollHeight;
        const ceiling = Number.parseFloat(getComputedStyle(area).maxHeight) || maxComposerHeightPx;
        const next = Math.min(scrollHeight, ceiling);
        area.style.height = `${next}px`;
        area.style.overflowY = scrollHeight > ceiling ? "auto" : "hidden";
        if (next !== current) areaFrame.style.height = `${next}px`;
    }

    function republishComposerSelection(event: ClipboardEvent & { currentTarget: HTMLTextAreaElement }) {
        const target = event.currentTarget;
        const text = composerSelection(target.value, target.selectionStart, target.selectionEnd);
        const invoke = shellInvoke();
        if (!text || !invoke) return;

        setTimeout(
            () => void invoke("clipboard_write_text", { text }).catch(() => undefined),
            clipboardRepublishDelayMs,
        );
    }

    // The engine answers auto-accepted asks itself, with no window open; this only shows and switches it.
    const sessionAutoAccept = () => !!engine.state.sessions[selectedSession() ?? ""]?.autoAccept;
    const autoAcceptOn = () => engine.state.autoAcceptAll || sessionAutoAccept();
    const autoAcceptHint = () =>
        t(engine.state.autoAcceptAll ? "drift.permissions.autoGlobal" : "drift.permissions.autoThread");
    const toggleAutoAccept = () => {
        const id = selectedSession();
        if (id && !engine.state.autoAcceptAll) void engine.actions.setAutoAccept(id, !sessionAutoAccept());
    };

    onMount(() => {
        if (dictationEnabled() && dictationProvider() === "local") void refreshVoiceModels();
        window.addEventListener("resize", resize);
        onCleanup(() => window.removeEventListener("resize", resize));
        onCleanup(onKeybind("autoAccept", toggleAutoAccept));
        onCleanup(onKeybind("focusComposer", focusArea));
        onCleanup(onKeybind("attachFiles", () => ready() && filePicker.click()));
        onCleanup(onKeybind("stopTurn", () => busy() && stop("turn")));
        onCleanup(onKeybind("toggleUltra", () => ready() && toggleUltra()));
        window.addEventListener("keydown", typeIntoComposer);
        onCleanup(() => window.removeEventListener("keydown", typeIntoComposer));
    });

    const sendDisabled = () =>
        (!draft().trim() && staged().length === 0 && comments().length === 0) ||
        staged().some((file) => file.status === "processing") ||
        !ready() ||
        noModel() ||
        submitting();

    return (
        <div class="composer-shell relative z-10">
            <Show when={selectedSession()}>{(id) => <ComposerQueue sessionId={id()} />}</Show>
            <ComposerAttention />
            <div class="composer-box relative mx-auto max-w-3xl rounded-2xl border border-edge bg-surface transition-colors focus-within:border-edge-strong">
                <Show when={dropActive() && ready()}>
                    <div class="pointer-events-none absolute inset-0 z-30 flex items-center justify-center rounded-xl border-2 border-dashed border-accent bg-surface/85">
                        <span class="text-sm font-medium text-accent">{t("drift.composer.dropFiles")}</span>
                    </div>
                </Show>
                <Show when={mention.open()}>
                    <ComposerMentionMenu mention={mention} />
                </Show>
                <Show when={slash.open()}>
                    <ComposerSlashMenu menu={slash} />
                </Show>
                <Show when={staged().length > 0 || comments().length > 0 || fileError()}>
                    <div class="flex flex-wrap items-center gap-2 px-3 pt-2.5">
                        <For each={comments()}>
                            {(comment) => (
                                <CommentChip
                                    comment={comment}
                                    remove={() => removeReviewComment(comment.id, scope())}
                                />
                            )}
                        </For>
                        <For each={staged()}>
                            {(file) => {
                                const remove = () => setStaged(staged().filter((item) => item.id !== file.id));
                                return <AttachmentChip file={file} remove={remove} />;
                            }}
                        </For>
                        <Show when={fileError()}>
                            <span class="text-xs text-danger">{fileError()}</span>
                        </Show>
                    </div>
                </Show>
                <DictationStatus />
                <div ref={areaFrame} class="relative w-full">
                    <textarea
                        ref={area}
                        role={slash.active() ? "combobox" : undefined}
                        aria-expanded={slash.open()}
                        aria-autocomplete="list"
                        aria-controls={slash.open() ? slash.id : undefined}
                        aria-activedescendant={slash.activeOptionId()}
                        rows={1}
                        aria-label={t("prompt.placeholder.simple")}
                        class="max-h-50 w-full resize-none overflow-y-hidden bg-transparent px-4 pt-3 pb-1 text-[length:calc(0.925rem*var(--composer-scale,1))] outline-none placeholder:text-ink-faint"
                        placeholder={placeholder()}
                        disabled={!ready()}
                        value={draft()}
                        onInput={(event) => {
                            setDraft(event.currentTarget.value);
                            slash.setDismissed(false);
                            slash.setCursor(0);
                            mention.refresh();
                        }}
                        onClick={() => mention.refresh()}
                        onCopy={republishComposerSelection}
                        onCut={republishComposerSelection}
                        onPaste={(event) => {
                            if (!event.clipboardData?.files.length) return;
                            event.preventDefault();
                            void addFiles(event.clipboardData.files);
                        }}
                        onKeyDown={onKey}
                    />
                    <Show when={firstWorkspace() || noModel()}>
                        <button
                            type="button"
                            class="absolute inset-0 cursor-pointer"
                            aria-label={placeholder()}
                            onClick={takeFirstStep}
                        />
                    </Show>
                </div>
                <div class="composer-actions flex min-w-0 items-center gap-1 px-2.5 pb-2">
                    <div class="composer-options relative flex min-w-0 flex-1 items-center gap-1">
                        <Picker
                            label={t("command.category.agent")}
                            items={agentItems()}
                            selected={prefs().agent}
                            fallbackLabel={agentLabel(prefs().agent)}
                            keybind="agentPicker"
                            onPick={(id) => updatePrefs(selectedSession(), { agent: id })}
                        />
                        <Show
                            when={!noModel()}
                            fallback={
                                <button
                                    type="button"
                                    class="flex items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium text-accent transition-colors hover:bg-raised"
                                    onClick={() => openSettings("Providers")}
                                >
                                    <IconPlug class="size-3.5 shrink-0" />
                                    {t("drift.chat.empty.connectModel")}
                                </button>
                            }
                        >
                            <Picker
                                label={t("command.category.model")}
                                items={modelItems()}
                                selected={modelId()}
                                icon={<ProviderIcon id={model()?.providerID} class="size-3.5 shrink-0" />}
                                fallbackLabel={modelName()}
                                compactLabel={compactModelName(modelName())}
                                onManage={() => setManageModels(true)}
                                keybind="modelPicker"
                                onPick={(id) => {
                                    const [providerID, ...rest] = id.split("/");
                                    updatePrefs(selectedSession(), { model: { providerID, modelID: rest.join("/") } });
                                }}
                            />
                        </Show>
                        <Picker
                            label={t("drift.composer.thinkingLevel")}
                            items={variantItems()}
                            selected={variant() ?? "default"}
                            disabled={!variants().length}
                            title={!variants().length ? t("drift.model.details.reasoning") : undefined}
                            keybind="thinkingPicker"
                            icon={
                                <Show when={ultraOn()}>
                                    <IconLayers class="size-3.5 shrink-0 text-accent" />
                                </Show>
                            }
                            footer={
                                <button
                                    class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-sm transition-colors hover:bg-raised disabled:opacity-60"
                                    classList={{ "text-accent": ultraOn(), "text-ink-muted": !ultraOn() }}
                                    title={t(ultraOn() ? "drift.ultra.on" : "drift.ultra.off")}
                                    aria-pressed={ultraOn()}
                                    disabled={!ready()}
                                    onClick={toggleUltra}
                                >
                                    <IconLayers class="size-3.5 shrink-0" />
                                    <span class="min-w-0 flex-1 truncate">{t("drift.ultra.label")}</span>
                                    <Show when={ultraOn()}>
                                        <IconCheck class="size-3.5 shrink-0" />
                                    </Show>
                                </button>
                            }
                            onPick={(id) => updatePrefs(selectedSession(), { variant: id === "default" ? null : id })}
                        />
                        <Picker
                            items={capabilityItems().map((item) => ({
                                id: item.id,
                                label: item.label,
                                detail: item.detail,
                                group:
                                    item.kind === "agent"
                                        ? t("drift.settings.agents")
                                        : item.kind === "skill"
                                          ? t("drift.settings.skills")
                                          : item.kind === "tool"
                                            ? t("drift.composer.capability.tool")
                                            : t("drift.settings.plugins"),
                                hint: item.enabled
                                    ? t("drift.composer.capability.disable")
                                    : t("drift.composer.capability.enable"),
                            }))}
                            checked={capabilityItems()
                                .filter((item) => item.enabled)
                                .map((item) => item.id)}
                            label={t("drift.composer.capabilities")}
                            icon={<IconSparkles class="size-3.5 shrink-0" />}
                            fallbackLabel={
                                capabilitiesLoading() ? t("common.loading") : t("drift.composer.capabilities")
                            }
                            onManage={() => openSettings("Skills")}
                            footer={
                                <div class="space-y-0.5">
                                    <button
                                        type="button"
                                        class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-sm text-ink-muted hover:bg-raised hover:text-ink"
                                        onClick={reloadCapabilities}
                                    >
                                        <IconBranch class="size-3.5 shrink-0" />
                                        {t("drift.plugins.reload")}
                                    </button>
                                    <button
                                        type="button"
                                        class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-sm text-ink-muted hover:bg-raised hover:text-ink"
                                        onClick={() => openSettings("Plugins")}
                                    >
                                        <IconPlug class="size-3.5 shrink-0" />
                                        {t("drift.settings.plugins")}
                                    </button>
                                </div>
                            }
                            onPick={(id) => {
                                const item = capabilityItems().find((candidate) => candidate.id === id);
                                if (item) void toggleCapability(item);
                            }}
                        />
                    </div>
                    <div class="composer-action-buttons ml-auto flex shrink-0 items-center gap-1">
                        <Show when={!selectedSession()}>
                            <button
                                class="flex size-7 items-center justify-center rounded-md transition-colors hover:bg-raised hover:text-ink disabled:cursor-default disabled:opacity-60"
                                classList={{ "text-accent": inWorktree(), "text-ink-faint": !inWorktree() }}
                                title={t(inWorktree() ? "drift.worktree.startOn" : "drift.worktree.startOff")}
                                aria-label={t("drift.worktree.start")}
                                aria-pressed={inWorktree()}
                                disabled={!ready()}
                                onClick={() => setInWorktree(!inWorktree())}
                            >
                                <IconBranch class="size-3.5" />
                            </button>
                        </Show>
                        <Show when={autoAcceptOn()}>
                            <button
                                class="flex size-7 items-center justify-center rounded-md text-ink-faint transition-colors hover:bg-raised hover:text-ink disabled:cursor-default disabled:opacity-60"
                                title={autoAcceptHint()}
                                aria-label={t("command.permissions.autoaccept.disable")}
                                disabled={engine.state.autoAcceptAll}
                                onClick={toggleAutoAccept}
                            >
                                <IconShieldCheck class="size-3.5" />
                            </button>
                        </Show>
                        <input
                            ref={filePicker}
                            type="file"
                            multiple
                            class="hidden"
                            onChange={(event) => {
                                if (event.currentTarget.files) void addFiles(event.currentTarget.files);
                                event.currentTarget.value = "";
                            }}
                        />
                        <Show when={dictationEnabled()}>
                            <button
                                title={dictationActive() ? t("drift.voice.stop") : t("drift.voice.start")}
                                aria-label={dictationActive() ? t("drift.voice.stop") : t("drift.voice.start")}
                                aria-pressed={dictationActive()}
                                class="flex size-7 items-center justify-center rounded-md transition-colors hover:bg-raised disabled:cursor-default disabled:opacity-60"
                                classList={{
                                    "text-ink-faint hover:text-ink": !dictationActive(),
                                    "text-danger": dictationActive(),
                                }}
                                disabled={!ready()}
                                onClick={toggleVoice}
                            >
                                <IconMic class="size-4" />
                            </button>
                        </Show>
                        <button
                            title={withShortcut(t("prompt.action.attachFile"), "attachFiles")}
                            aria-label={t("prompt.action.attachFile")}
                            class="flex size-7 items-center justify-center rounded-md text-ink-faint transition-colors hover:bg-raised hover:text-ink"
                            disabled={!ready()}
                            onClick={() => filePicker.click()}
                        >
                            <IconPaperclip class="size-4" />
                        </button>
                        <ComposerStop
                            busy={busy()}
                            workers={work().workers}
                            commands={work().commands}
                            onStopTurn={() => stop("turn")}
                            onStopAll={() => stop()}
                        />
                        <ComposerSend
                            busy={busy()}
                            disabled={sendDisabled()}
                            onSend={() => void submit()}
                            onQueue={() => void submitAs(true)}
                        />
                    </div>
                </div>
            </div>
            <Show when={manageModels()}>
                <ModelManager items={availableModelItems()} onClose={() => setManageModels(false)} />
            </Show>
        </div>
    );
}
