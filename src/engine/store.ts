import { createStore, produce, type SetStoreFunction } from "solid-js/store";
import { createEffect, untrack } from "solid-js";
import { hiddenParent } from "./sessions";
import { messageModel } from "./messages";
import { promptPartText } from "./parts";

import type { ModelInfo, ProviderAccount, ProviderInfo } from "./catalog";
import type { Session, WorkspaceIndex } from "./sessions";
import type { QuestionRequest } from "./questions";
import type { components } from "./native/types";
import type { ProcessRecord } from "./processes";
import type { BrowserRecord } from "./browsers";
import type { Message } from "./messages";
import type { Part } from "./parts";
import type {
    Grammar,
    McpServerConfig,
    McpServerConfigView,
    McpServerStatus,
    PermissionRule,
    TaskRecord,
} from "./native/client";
export type { Grammar, McpServerConfig, McpServerConfigView, McpServerStatus, TaskRecord };
export type { QuestionInfo, QuestionRequest } from "./questions";
export type Permission = components["schemas"]["PermissionRequest"] & { directory?: string };
type Todo = components["schemas"]["Todo"];
export type QueuedPrompt = components["schemas"]["QueuedPrompt"];
export type Connection = "idle" | "connecting" | "online" | "offline";

export type { ModelInfo, ProviderAccount, ProviderFamily, ProviderInfo } from "./catalog";
export type ModelRef = { providerID: string; modelID: string };
type AgentSource = components["schemas"]["AgentSource"];
/** An agent a `disable: true` file turned off; Settings turns it on again only when the file is the user's. */
export type DisabledAgent = components["schemas"]["DisabledAgent"];
/** An agent as the engine resolved it for the workspace, Settings overrides applied. */
export type AgentInfo = {
    name: string;
    description: string;
    mode: "primary" | "subagent" | "all";
    /** Engine actions (titles, compaction) and agents marked `hidden`: never picked in the composer. */
    hidden: boolean;
    /** Does one of Drift's own jobs (titles, compaction), so it cannot be turned off. */
    action: boolean;
    /** Where its definition came from: only `user` agents have a file Settings can delete. */
    source: AgentSource;
    prompt?: string;
    model?: ModelRef;
    /** Tool names it may use; empty means every tool. */
    tools: string[];
    permissions?: PermissionRule[];
    variant?: string;
    /** Why the engine refuses to run it (a broken file or override); other agents are unaffected. */
    problem?: string;
};
export type SessionStatus =
    { type: "idle" | "busy" } | { type: "retry"; attempt: number; message: string; next: number };

export type CommandInfo = Pick<components["schemas"]["Command"], "name" | "description" | "template"> & {
    usage?: string;
    subcommands?: { name: string; description: string; usage?: string }[];
};
export type MessageEntry = { info: Message; parts: Part[] };

/**
 * Closes tool calls left running by a turn that is gone. A client that joined mid-turn never saw its calls
 * start, so while the session is `running` the calls of its latest reply are taken as live.
 */
export function interruptStaleTools(
    entries: MessageEntry[],
    liveTools: Readonly<Record<string, string>>,
    error = "Interrupted",
    running = false,
) {
    const current = running
        ? [...entries].reverse().find((entry) => entry.info.role === "assistant")?.info.id
        : undefined;

    return entries.map((entry) => {
        if (entry.info.id === current) return entry;

        let changed = false;
        const parts = entry.parts.map((part) => {
            if (part.type !== "tool_call" || (part.status !== "pending" && part.status !== "running")) return part;
            if (liveTools[part.id] === part.sessionId) return part;

            changed = true;

            const completed = entry.info.finishedAt;
            const start = part.startedAt ?? undefined;

            return {
                ...part,
                status: "error" as const,
                output: error,
                finishedAt: start === undefined ? undefined : Math.max(start, completed ?? start),
            };
        });
        return changed ? { ...entry, parts } : entry;
    });
}

export function messageText(entry: MessageEntry) {
    return entry.parts
        .flatMap((part) => {
            const text = promptPartText(part);
            return text === undefined ? [] : [text];
        })
        .join("\n");
}

// Engine IDs are not chronologically sortable (the embedded timestamp wraps), so order by time first.
export function compareMessages(a: MessageEntry, b: MessageEntry) {
    return (a.info.createdAt ?? 0) - (b.info.createdAt ?? 0) || a.info.id.localeCompare(b.info.id);
}

function messageBoundary(entries: MessageEntry[], id: string | undefined, entry: MessageEntry) {
    const boundary = id ? entries.find((candidate) => candidate.info.id === id) : undefined;
    if (!boundary) return id ? entry.info.id.localeCompare(id) : undefined;
    return compareMessages(entry, boundary);
}

export function previousUserMessage(entries: MessageEntry[], before?: string) {
    return entries
        .filter((entry) => entry.info.role === "user" && (messageBoundary(entries, before, entry) ?? -1) < 0)
        .sort(compareMessages)
        .at(-1);
}

export function nextUserMessage(entries: MessageEntry[], after: string) {
    return entries
        .filter((entry) => entry.info.role === "user" && (messageBoundary(entries, after, entry) ?? 1) > 0)
        .sort(compareMessages)[0];
}

type SessionActivity = { tools: number; lastPartId: string; current?: string };

export type Notice = {
    id: string;
    title?: string;
    message: string;
    variant: "info" | "success" | "warning" | "error";
    created: number;
    duration: number;
};

export type EngineState = {
    connection: Connection;
    directory: string;
    bootstrappedDirectory: string;
    sessionSnapshotDirectory: string;
    sessionSnapshotAll: boolean;
    sessionSnapshotEpoch: number;
    providerSnapshotEpoch: number;
    sessions: Record<string, Session>;
    /** Hidden workers' ids by parent; storeSession and forgetSession keep both indexes, so no view scans every session. */
    childIds: Record<string, string[]>;
    /** Thread ids (sessions that are not hidden workers) by normalized directory. */
    threadIds: Record<string, string[]>;
    status: Record<string, SessionStatus>;
    /** Sessions busy or retrying now, kept by setStatus so watching runs end never scans every session. */
    running: Record<string, "busy" | "retry">;
    transcripts: Record<string, MessageEntry[]>;
    loaded: Record<string, boolean>;
    permissions: Record<string, Permission[]>;
    questions: Record<string, QuestionRequest[]>;
    todos: Record<string, Todo[]>;
    /** Prompts each session queued for after its running turn, first to start first. */
    queued: Record<string, QueuedPrompt[]>;
    /** Workers each session launched, keyed by the launching session, oldest first. */
    tasks: Record<string, TaskRecord[]>;
    /** Background processes each session started, oldest first. */
    processes: Record<string, ProcessRecord[]>;
    /** Each session's running browser; a session without one has no entry. */
    browsers: Record<string, BrowserRecord>;
    providers: ProviderInfo[];
    /** The engine's MCP servers by name: the only place their definition and state live. */
    mcpServers: Record<string, McpServerStatus>;
    /** Grammars plugins add, which highlighting loads beside the bundled languages. */
    grammars: Grammar[];
    connected: string[];
    /** Each provider's stored accounts, first used first. */
    providerAccounts: Record<string, ProviderAccount[]>;
    defaultModels: Record<string, string>;
    agents: AgentInfo[];
    disabledAgents: DisabledAgent[];
    commands: CommandInfo[];
    errors: Record<string, string>;
    sessionModels: Record<string, ModelRef & { messageId?: string }>;
    notices: Notice[];
    links: Record<string, string>;
    activity: Record<string, SessionActivity>;
    liveTools: Record<string, string>;
    /** The live calls that only wait on background work, by part id: a `process` wait or a waiting `task_output`. */
    waitCalls: Record<string, string>;
    cursors: Record<string, string | null>;
    revisions: Record<string, number>;
    version: string;
    nativeVersion: string;
    nativeOnline: boolean;
    startupError: string;
    engineError: string;
    engineRestarting: boolean;
    /** Every session answers its own asks (Settings), as the engine has it. */
    autoAcceptAll: boolean;
};

let storedLinks: Record<string, string> | undefined;

function loadLinks(): Record<string, string> {
    if (storedLinks) return storedLinks;
    try {
        storedLinks = JSON.parse(localStorage.getItem("drift.links") ?? "{}") as Record<string, string>;
    } catch {
        storedLinks = {};
    }
    return storedLinks;
}

export function recordLink(link: { child: string; parent: string }) {
    const links = loadLinks();
    if (links[link.child] === link.parent) return;

    links[link.child] = link.parent;
    saveLinks(links);
}

/** Drops every link to or from a purged session, from the store's copy and the saved one. */
export function forgetLinks(live: Record<string, string>, id: string) {
    const saved = loadLinks();
    for (const links of [live, saved]) {
        for (const [child, parent] of Object.entries(links)) {
            if (child === id || parent === id) delete links[child];
        }
    }
    saveLinks(saved);
}

function saveLinks(links: Record<string, string>) {
    try {
        localStorage.setItem("drift.links", JSON.stringify(links));
    } catch {
        // Storage failure must not terminate the global engine event pump.
    }
}

export function createEngineState() {
    return createStore<EngineState>({
        connection: "idle",
        directory: "",
        bootstrappedDirectory: "",
        sessionSnapshotDirectory: "",
        sessionSnapshotAll: false,
        sessionSnapshotEpoch: 0,
        providerSnapshotEpoch: 0,
        sessions: {},
        childIds: {},
        threadIds: {},
        status: {},
        running: {},
        transcripts: {},
        loaded: {},
        permissions: {},
        questions: {},
        todos: {},
        queued: {},
        tasks: {},
        processes: {},
        browsers: {},
        providers: [],
        mcpServers: {},
        grammars: [],
        connected: [],
        providerAccounts: {},
        defaultModels: {},
        agents: [],
        disabledAgents: [],
        commands: [],
        errors: {},
        sessionModels: {},
        notices: [],
        links: { ...loadLinks() },
        activity: {},
        liveTools: {},
        waitCalls: {},
        startupError: "",
        engineError: "",
        engineRestarting: false,
        autoAcceptAll: false,
        cursors: {},
        revisions: {},
        version: "",
        nativeVersion: "",
        nativeOnline: false,
    });
}

/** The engine knows which thread spawned which; that beats links inferred from tool parts. */
function linkSpawned(links: Record<string, string>, info: Session) {
    const parent = info.visibility === "sibling" ? info.parentId : undefined;
    if (!parent) return;

    links[info.id] = parent;
    recordLink({ child: info.id, parent });
}

// Store sets merge, so a revert marker the engine dropped must clear explicitly.
export function putSession(set: SetStoreFunction<EngineState>, info: Session) {
    set(
        produce((draft) => {
            storeSession(draft, info);
            linkSpawned(draft.links, info);

            const model = info.model;
            if (model) draft.sessionModels[info.id] = { providerID: model.provider, modelID: model.model };
            bumpRevision(draft, sessionRevisionKey(info.id));
        }),
    );
}

/** Every write to `sessions` goes through here or forgetSession, which keep `childIds` and `threadIds` in step. */
export function storeSession(draft: EngineState, info: Session) {
    reindex(draft, info.id, draft.sessions[info.id], info);
    draft.sessions[info.id] = { revert: undefined, ...info };
}

export function forgetSession(draft: EngineState, id: string) {
    reindex(draft, id, draft.sessions[id], undefined);
    delete draft.sessions[id];
}

/** Points loaded sessions at their workspace's current directory, so a moved workspace keeps its threads. */
export function rehomeSessions(draft: EngineState, workspaces: WorkspaceIndex) {
    for (const session of Object.values(draft.sessions)) {
        const directory = workspaces.path(session.workspaceId);
        if (directory && directory !== session.directory) storeSession(draft, { ...session, directory });
    }
}

function reindex(draft: EngineState, id: string, before: Session | undefined, after: Session | undefined) {
    move(draft.childIds, id, hiddenParent(before), hiddenParent(after));
    move(draft.threadIds, id, threadDirectory(before), threadDirectory(after));
}

function threadDirectory(session: Session | undefined) {
    return session && !hiddenParent(session) ? normalizeDir(session.directory) : undefined;
}

function move(index: Record<string, string[]>, id: string, from: string | undefined, to: string | undefined) {
    if (from === to) return;
    if (from) {
        const rest = (index[from] ?? []).filter((member) => member !== id);
        if (rest.length) index[from] = rest;
        else delete index[from];
    }
    // In place: copying the list per member made loading a thread's hundreds of subagents quadratic.
    if (to) (index[to] ??= []).push(id);
}

// Live reductions bump revision counters; snapshots captured before a request never overwrite newer state.
export function sessionRevisionKey(sessionID: string) {
    return `session\0${sessionID}`;
}

export function statusRevisionKey(sessionID: string) {
    return `status\0${sessionID}`;
}

export function messageRevisionKey(sessionID: string, messageID: string) {
    return `message\0${sessionID}\0${messageID}`;
}

/** Every pending permission and question together; a poll begun before a change to them is not applied. */
export const asksRevisionKey = "asks";

export function bumpRevision(draft: EngineState, key: string) {
    draft.revisions[key] = (draft.revisions[key] ?? 0) + 1;
}

export function captureRevisions(state: EngineState): Record<string, number> {
    return { ...state.revisions };
}

export function revisionAdvanced(current: Record<string, number>, captured: Record<string, number>, key: string) {
    return (current[key] ?? 0) !== (captured[key] ?? 0);
}

// The session revision survives so an in-flight snapshot cannot resurrect a purged session.
export function pruneSessionRevisions(draft: EngineState, sessionID: string) {
    delete draft.revisions[statusRevisionKey(sessionID)];
    const prefix = `message\0${sessionID}\0`;
    for (const key of Object.keys(draft.revisions)) if (key.startsWith(prefix)) delete draft.revisions[key];
}

/** Merges a transcript snapshot: it wins for untouched messages, live state for ones touched in flight. */
export function mergeTranscriptSnapshot(
    live: MessageEntry[] | undefined,
    snapshot: MessageEntry[],
    sessionID: string,
    captured: Record<string, number>,
    revisions: Record<string, number>,
) {
    const advanced = (messageID: string) =>
        revisionAdvanced(revisions, captured, messageRevisionKey(sessionID, messageID));
    const liveById = new Map((live ?? []).map((entry) => [entry.info.id, entry]));
    const snapshotIds = new Set(snapshot.map((entry) => entry.info.id));
    const merged = snapshot.flatMap((snapshotEntry) => {
        const entry = snapshotEntry;
        const current = liveById.get(entry.info.id);
        if (!advanced(entry.info.id)) {
            // Reusing an unchanged live object keeps keyed rows mounted; a fresh copy flashed every hydration.
            return [current && sameJson(current, entry) ? current : entry];
        }

        return current ? [withSnapshotParts(current, entry)] : [];
    });
    const raced = (live ?? []).filter((entry) => advanced(entry.info.id) && !snapshotIds.has(entry.info.id));
    merged.push(...raced);

    return merged.sort(compareMessages);
}

/** Equal as JSON would serialize them (an undefined field is no field), without serializing: it stops at the first difference. */
export function sameJson(a: unknown, b: unknown): boolean {
    if (a === b) return true;
    if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
    if (Array.isArray(a) || Array.isArray(b)) {
        if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;

        return a.every((value, index) => sameJson(value, b[index]));
    }

    const left = a as Record<string, unknown>;
    const right = b as Record<string, unknown>;
    const keys = Object.keys(left).filter((key) => left[key] !== undefined);
    const count = Object.keys(right).filter((key) => right[key] !== undefined).length;

    return keys.length === count && keys.every((key) => sameJson(left[key], right[key]));
}

// Repair missing parts and shorter prefixes without replacing newer live metadata.
function withSnapshotParts(current: MessageEntry, snapshot: MessageEntry): MessageEntry {
    const byId = new Map(snapshot.parts.map((part) => [part.id, part]));
    let changed = false;
    const parts = current.parts.map((part) => {
        if (part.type !== "text" && part.type !== "reasoning") return part;

        const incoming = byId.get(part.id);
        if (
            incoming?.type !== part.type ||
            incoming.text.length <= part.text.length ||
            !incoming.text.startsWith(part.text)
        )
            return part;

        changed = true;

        return { ...part, text: incoming.text };
    });
    const present = new Set(parts.map((part) => part.id));
    for (const part of snapshot.parts) {
        if (present.has(part.id)) continue;
        present.add(part.id);
        parts.push(part);
        changed = true;
    }

    return changed ? { ...current, parts: parts.sort((a, b) => a.id.localeCompare(b.id)) } : current;
}

export function modelInfo(state: EngineState, ref: ModelRef | null): ModelInfo | undefined {
    if (!ref) return undefined;
    return state.providers.find((p) => p.id === ref.providerID)?.models[ref.modelID];
}

function tokenCount(usage: components["schemas"]["Usage"]) {
    return usage.input + usage.output + usage.cacheRead + usage.cacheWrite;
}

// Reply reserve and compaction headroom; maxOutputTokens mirrors MAX_REPLY_TOKENS in llm/catalog.rs.
const maxOutputTokens = 32000;
const compactionReserveTokens = 20000;
const percentScale = 100;

/**
 * Mirrors the engine's `Model::reply_room`: the output limit, else a quarter of a known window; never over half a known
 * window or the cap.
 */
export function replyRoom(output: number, context: number) {
    const room = output || (context ? Math.floor(context / 4) : maxOutputTokens);
    return Math.min(room, context ? Math.floor(context / 2) : room, maxOutputTokens);
}

/** Below this window the system prompt and tool schemas leave little room for work; mirrors `SMALL_CONTEXT`. */
export const smallContextTokens = 16_384;

/** The engine's `overflowing` check, from the next prompt's model limits and the last reply's tokens. */
export function contextStats(state: EngineState, sessionId: string, modelRef?: ModelRef | null) {
    const entries = state.transcripts[sessionId] ?? [];
    // Usage from before the latest compaction no longer describes what the model sees.
    const newestFirst = [...entries].reverse();
    const summaryAt = newestFirst.findIndex((entry) => !!entry.info.summary);
    const sinceSummary = summaryAt < 0 ? newestFirst : newestFirst.slice(0, summaryAt);
    const last = sinceSummary.find((entry) => {
        return entry.info.role === "assistant" && tokenCount(entry.info.usage) > 0;
    });
    if (!last) return null;

    const tokens = last.info.usage;
    const count = tokenCount(tokens);
    const model = modelInfo(state, modelRef ?? null) ?? modelInfo(state, messageModel(last.info));
    const limits = (model?.limit ?? {}) as { context?: number; output?: number; input?: number; compact?: number };
    const context = limits.context ?? 0;
    if (!context || !count) return null;

    const maxOutput = replyRoom(limits.output ?? 0, context);
    const reserved = Math.min(compactionReserveTokens, maxOutput);
    // Mirrors `Model::compaction_point`: an input cap counts only when it is below the window.
    const usable = usableContext(limits, context, reserved, maxOutput);

    return {
        count,
        context,
        percent: Math.min(percentScale, Math.round((count / context) * percentScale)),
        untilCompaction: Math.max(0, usable - count),
        // The engine keeps cost per message (replies and compaction summaries), not per session.
        cost: entries.reduce((sum, entry) => sum + ((entry.info as { cost?: number }).cost ?? 0), 0),
        cacheMiss: sinceSummary.find((entry) => entry.info.role === "assistant" && entry.info.cacheMiss)?.info
            .cacheMiss,
    };
}

function usableContext(
    limits: { input?: number; compact?: number },
    context: number,
    reserved: number,
    maxOutput: number,
) {
    const own =
        limits.input && limits.input < context
            ? Math.max(0, limits.input - reserved)
            : Math.max(0, context - maxOutput);
    if (!limits.compact) return own;

    return Math.min(own, limits.compact);
}

/** Mirrors `Model::own_compaction_point`: where a model compacts with no setting of the user's. */
export function ownCompactionPoint(limit: { context: number; output: number; input?: number }) {
    const maxOutput = replyRoom(limit.output, limit.context);

    return usableContext(
        { input: limit.input },
        limit.context,
        Math.min(compactionReserveTokens, maxOutput),
        maxOutput,
    );
}

export function spawnLink(part: Part): { child: string; parent: string } | undefined {
    if (part.type !== "tool_call" || (part.name !== "task" && part.name !== "spawn_thread")) return;

    const meta = part.metadata;
    if (!meta?.sessionId) return;

    return { child: meta.sessionId, parent: part.sessionId };
}

export function taskActive(task: Pick<TaskRecord, "state">) {
    return task.state === "queued" || task.state === "running" || task.state === "waiting";
}

// A task only moves forward (queued, running or waiting, ended, held, delivered), so the further one is the newer.
function taskProgress(task: TaskRecord) {
    const stage = taskStage(task.state);
    return stage + (task.held ? 1 : 0) + (task.delivered ? 2 : 0);
}

function taskStage(state: TaskRecord["state"]) {
    if (state === "queued") return 0;
    if (state === "running" || state === "waiting") return 1;

    return 2;
}

/** Folds task records in; an older copy (a snapshot that raced an event) never replaces a newer one. */
export function mergeTasks(current: readonly TaskRecord[] | undefined, incoming: readonly TaskRecord[]) {
    const byId = new Map((current ?? []).map((task) => [task.id, task]));
    for (const task of incoming) {
        const known = byId.get(task.id);
        if (!known || taskProgress(task) >= taskProgress(known)) byId.set(task.id, task);
    }
    return [...byId.values()].sort((a, b) => a.createdAt - b.createdAt || a.id.localeCompare(b.id));
}

export function putTasks(
    set: SetStoreFunction<EngineState>,
    state: EngineState,
    parentId: string,
    tasks: readonly TaskRecord[],
) {
    set("tasks", parentId, mergeTasks(state.tasks[parentId], tasks));
}

// A list is replaced whole on every change, so its index is built once per list and read by every row.
const taskIndexes = new WeakMap<readonly TaskRecord[], ReturnType<typeof indexTasks>>();

function indexTasks(tasks: readonly TaskRecord[]) {
    const byId = new Map<string, TaskRecord>();
    const byCall = new Map<string, TaskRecord>();
    const newestBySession = new Map<string, TaskRecord>();
    for (const task of tasks) {
        byId.set(task.id, task);
        if (!byCall.has(task.callId)) byCall.set(task.callId, task);
        newestBySession.set(task.sessionId, task);
    }

    return { byId, byCall, newestBySession };
}

function tasksIndexed(state: EngineState, parentId: string) {
    const tasks = state.tasks[parentId];
    if (!tasks) return undefined;

    let index = taskIndexes.get(tasks);
    if (!index) taskIndexes.set(tasks, (index = indexTasks(tasks)));

    return index;
}

/** The task a `task` tool call launched, when the engine has reported it. */
export function taskForCall(state: EngineState, sessionId: string, callId: string | undefined, taskId: unknown) {
    const index = tasksIndexed(state, sessionId);
    const named = typeof taskId === "string" ? index?.byId.get(taskId) : undefined;

    return named ?? (callId === undefined ? undefined : index?.byCall.get(callId));
}

/** The newest task that ran in a worker's session; tasks are kept oldest first. */
export function taskForWorker(state: EngineState, sessionId: string) {
    const parentId = hiddenParent(state.sessions[sessionId]);

    return parentId ? tasksIndexed(state, parentId)?.newestBySession.get(sessionId) : undefined;
}

/** A task's own run as tool timing: from launch until it ended, not the launching call's instant. */
export function taskTiming(task: Pick<TaskRecord, "state" | "createdAt" | "finishedAt">) {
    // A queued worker has not started, so it has no running time to show yet.
    if (task.state === "queued") return { status: "queued", time: {} };

    return {
        status: taskActive(task) ? "running" : "completed",
        time: { start: task.createdAt, end: task.finishedAt ?? undefined },
    };
}

/** The worker session's newest task is waiting for a free background slot. */
export function workerQueued(state: EngineState, sessionId: string) {
    return taskForWorker(state, sessionId)?.state === "queued";
}

/** The model, agent and reasoning level the engine saved on a session: what its newest prompt chose. */
export function savedChoice(
    state: EngineState,
    id: string | null | undefined,
): { agent?: string; variant?: string | null; model?: ModelRef } {
    const session = id ? state.sessions[id] : undefined;
    if (!session) return {};

    const model = session.model ? { model: { providerID: session.model.provider, modelID: session.model.model } } : {};

    return { agent: session.agent, variant: session.variant ?? null, ...model };
}

export function setStatus(draft: EngineState, id: string, status: SessionStatus) {
    draft.status[id] = status;
    if (status.type === "idle") delete draft.running[id];
    else draft.running[id] = status.type;
}

/** Calls `finished` once per run that ends idle. */
export function createRunWatcher(
    engineState: () => EngineState,
    finished: (id: string, was: "busy" | "retry") => void,
) {
    const running = new Map<string, "busy" | "retry">();
    createEffect(() => {
        for (const [id, was] of endedRuns(engineState(), running)) untrack(() => finished(id, was));
    });
}

/** Runs in `running` that have since ended, which it then drops; a run cut off by its session's removal is not one. */
export function endedRuns(state: EngineState, running: Map<string, "busy" | "retry">) {
    const ended: [string, "busy" | "retry"][] = [];
    for (const [id, was] of running) {
        if (state.running[id]) continue;
        running.delete(id);
        if (state.status[id]) ended.push([id, was]);
    }
    for (const [id, type] of Object.entries(state.running)) running.set(id, type);
    return ended;
}

export type BackgroundWork = { workers: number; commands: number };

/** What runs on after the turn: background workers and background commands, either of which wakes the conversation. */
export function backgroundWork(state: EngineState, id: string): BackgroundWork {
    const workers = (state.tasks[id] ?? []).filter((task) => task.mode === "background" && taskActive(task)).length;
    const commands = (state.processes[id] ?? []).filter((process) => process.state === "running").length;
    return { workers, commands };
}

/** A call that only waits on background work: a `process` wait, or a `task_output` that waits. */
export function waitsOnBackground(part: { name: string; input: unknown }) {
    const input = (part.input ?? {}) as { action?: unknown; wait_seconds?: unknown };
    if (part.name === "process") return input.action === "wait";
    return part.name === "task_output" && Number(input.wait_seconds) > 0;
}

/** Whether the turn's running calls, as live events or the loaded transcript show them, all only wait. */
function turnOnlyWaits(state: EngineState, id: string) {
    const live = new Map<string, boolean>();
    for (const [part, owner] of Object.entries(state.liveTools))
        if (owner === id) live.set(part, state.waitCalls[part] === id);
    const running = [...(state.transcripts[id] ?? [])]
        .reverse()
        .find((entry) => entry.info.role === "assistant" && !entry.info.finishedAt);
    for (const part of running?.parts ?? [])
        if (part.type === "tool_call" && (part.status === "pending" || part.status === "running"))
            live.set(part.id, waitsOnBackground(part));

    return live.size > 0 && [...live.values()].every(Boolean);
}

/**
 * The background work a conversation waits on when that is all it does: idle until a command or worker wakes it, or
 * in a turn whose only running calls wait on them. Null while it thinks, retries, or has nothing to wake it.
 */
export function sessionWaiting(state: EngineState, id: string): BackgroundWork | null {
    const status = state.status[id]?.type;
    if (status === "retry") return null;
    const work = backgroundWork(state, id);
    if (status === "busy") return turnOnlyWaits(state, id) ? work : null;

    return work.workers + work.commands > 0 ? work : null;
}

export function sessionBusy(state: EngineState, id: string) {
    const status = state.status[id]?.type;
    return status === "busy" || status === "retry";
}

export function normalizeDir(path: string) {
    return path.replaceAll("\\", "/").replace(/\/+$/, "").toLowerCase();
}

export function sessionsFor(state: EngineState, directory: string) {
    return (state.threadIds[normalizeDir(directory)] ?? [])
        .flatMap((id) => state.sessions[id] ?? [])
        .sort((a, b) => b.updatedAt - a.updatedAt);
}

export function childrenOf(state: EngineState, parentId: string) {
    return (state.childIds[parentId] ?? [])
        .flatMap((id) => state.sessions[id] ?? [])
        .sort((a, b) => a.createdAt - b.createdAt);
}

const providerPriority = ["anthropic", "openai", "opencode", "github-copilot", "google", "zai", "xai"];

/** Online with the catalog loaded but no connected provider to send to: a new user's step before the first prompt. */
export function needsProvider(state: EngineState) {
    return state.connection === "online" && state.providers.length > 0 && !resolveModel(state, null);
}

export function resolveModel(state: EngineState, pref: ModelRef | null): ModelRef | null {
    if (
        pref &&
        (state.connection !== "online" || state.connected.includes(pref.providerID)) &&
        state.providers.some((p) => p.id === pref.providerID && pref.modelID in p.models)
    )
        return pref;

    const connected = state.providers.filter((p) => state.connected.includes(p.id));
    const pool = availableProviders(state, connected);

    const rank = (id: string) => {
        const index = providerPriority.indexOf(id);
        return index < 0 ? providerPriority.length : index;
    };

    for (const provider of [...pool].sort((a, b) => rank(a.id) - rank(b.id))) {
        const usable = Object.values(provider.models);
        if (!usable.length) continue;
        const preferred = provider.models[state.defaultModels[provider.id] ?? ""];
        const model = preferred ?? usable[0];
        return { providerID: provider.id, modelID: model.id };
    }

    return null;
}

function availableProviders(state: EngineState, connected: ProviderInfo[]) {
    if (state.connection === "online" || connected.length) return connected;

    return state.providers;
}
