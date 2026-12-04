import { composerScope, draftFromMessage, setComposerDraft } from "../state/composer";
import { accountPresets, choosesAccount, setSessionAccount } from "./slash-account";
import { previousUserMessage, resolveModel, savedChoice } from "../engine/store";
import { activeWorkspace, archiveSession } from "../state/workspaces";
import { selectedSession, selectSession } from "../state/selection";
import { composerChoice, restoreReverted } from "./revert";
import { setTheme, theme, themes } from "../state/theme";
import { settleAside, startAside } from "../state/aside";
import { prefsFor, seedPrefs } from "../state/prefs";
import { emitThreadArchived } from "../plugins";
import { archiveFailed } from "./workspaces";
import { openMcpServers } from "./mcp";
import { t } from "../state/i18n";

import type { Engine } from "../engine";

export type SlashPreset = {
    value: string;
    label: string;
    description: string;
    usage?: string;
    execute?: boolean;
    literal?: boolean;
};
export type SlashItem = {
    name: string;
    description: string;
    needsSession?: boolean;
    /** Only in a conversation the engine still runs: not a subagent's transcript, not an archived chat. */
    needsLiveConversation?: boolean;
    engine?: boolean;
    requiredArgs?: boolean;
    usage?: string;
    presets?: SlashPreset[];
};

/** The engine's `MAX_BACKGROUND_LIMIT`: no chat can keep more subagents working than may run at once. */
const MAX_KEEP_BUSY = 64;

const builtins: SlashItem[] = [
    { name: "new", description: "command.session.new" },
    {
        name: "fork",
        description: "drift.slash.fork",
        needsSession: true,
        usage: "[active|all]",
        presets: [
            {
                value: "active",
                label: "drift.slash.fork.active",
                description: "drift.slash.fork.active.description",
                execute: true,
            },
            {
                value: "all",
                label: "drift.slash.fork.all",
                description: "drift.slash.fork.all.description",
                execute: true,
            },
        ],
    },
    {
        name: "spawn",
        description: "drift.slash.spawn",
        needsSession: true,
        requiredArgs: true,
        usage: "<instruction>",
    },
    {
        name: "subagent",
        description: "drift.slash.subagent",
        needsSession: true,
        needsLiveConversation: true,
        requiredArgs: true,
        usage: "[seq|async] [model] <prompt>",
    },
    {
        name: "btw",
        description: "drift.slash.btw",
        needsSession: true,
        requiredArgs: true,
        usage: "<question>",
    },
    {
        name: "busy",
        description: "drift.slash.busy",
        needsSession: true,
        needsLiveConversation: true,
        requiredArgs: true,
        usage: "<count|off>",
        presets: [
            {
                value: "off",
                label: "drift.slash.busy.off",
                description: "drift.slash.busy.off.description",
                execute: true,
            },
        ],
    },
    { name: "archive", description: "command.session.archive", needsSession: true },
    { name: "undo", description: "command.session.undo.description", needsSession: true },
    { name: "redo", description: "command.session.redo.description", needsSession: true },
    { name: "compact", description: "command.session.compact.description", needsSession: true },
    { name: "account", description: "drift.slash.account", usage: "[auto|<account>]" },
    { name: "theme", description: "command.theme.cycle" },
    { name: "mcp", description: "drift.slash.mcp" },
];

export function parseSlash(draft: string) {
    if (!draft.startsWith("/") || draft.startsWith("//")) return null;

    const body = draft.slice(1);
    const space = body.search(/\s/);
    if (space < 0) return { query: body, args: "", separated: false };

    return { query: body.slice(0, space), args: body.slice(space + 1).trim(), separated: true };
}

export function slashItems(engine: Engine, query: string): SlashItem[] {
    const needle = query.toLowerCase();
    const engineItems: SlashItem[] = engine.state.commands.map((command) => ({
        name: command.name,
        description: command.description ?? t("drift.slash.workspaceCommand"),
        engine: true,
        usage: command.usage,
        presets: command.subcommands?.map((subcommand) => ({
            value: `${subcommand.name} `,
            label: subcommand.name,
            description: subcommand.description,
            usage: subcommand.usage,
            literal: true,
        })),
    }));
    const session = selectedSession();
    return [...builtins.map((item) => ({ ...item, description: t(item.description) })), ...engineItems]
        .filter((item) => !item.needsSession || session)
        .filter((item) => !item.needsLiveConversation || liveConversation(engine, session))
        .filter((item) => item.name.toLowerCase().startsWith(needle))
        .flatMap((item) => (item.name === "account" && !item.engine ? withAccounts(engine, item, session) : [item]));
}

function liveConversation(engine: Engine, session: string | null) {
    const info = session ? engine.state.sessions[session] : undefined;
    return !info || (info.visibility !== "hidden" && !info.archivedAt);
}

/** `/account` lists the chat's provider's accounts as they stand now, and only when there is more than one. */
function withAccounts(engine: Engine, item: SlashItem, session: string | null): SlashItem[] {
    return choosesAccount(engine, session) ? [{ ...item, presets: accountPresets(engine, session) }] : [];
}

export function slashItem(engine: Engine, name: string) {
    return slashItems(engine, name).find((item) => item.name.toLowerCase() === name.toLowerCase());
}

export function slashPresets(item: SlashItem, query: string) {
    const value = query.toLowerCase();
    return (item.presets ?? [])
        .map((preset) =>
            preset.literal ? preset : { ...preset, label: t(preset.label), description: t(preset.description) },
        )
        .filter((preset) => !value || preset.value.trim().toLowerCase().startsWith(value));
}

export async function runSlash(engine: Engine, item: SlashItem, args: string) {
    const current = selectedSession();
    if (item.engine) {
        const model = resolveModel(engine.state, prefsFor(current, savedChoice(engine.state, current)).model);
        const id = current ?? (await engine.actions.newSession())?.id;
        if (!id) return;
        if (!current) seedPrefs(id);
        selectSession(id);
        // A command's turn runs on the session's model, which a chat that has sent nothing yet does not have.
        await engine.actions.useModel(id, model);
        return engine.actions.runCommand(id, item.name, args);
    }

    if (item.name === "new") return selectSession(null);

    if (item.name === "theme") setTheme(themes[(themes.indexOf(theme()) + 1) % themes.length]);
    if (item.name === "mcp") openMcpServers();
    if (item.name === "account") return setSessionAccount(engine, current, args);

    if (current) return runSessionSlash(engine, current, item.name, args);
}

function runSessionSlash(engine: Engine, current: string, name: string, args: string) {
    switch (name) {
        case "fork":
            return forkSession(engine, current, args);
        case "spawn":
            return spawnSession(engine, current, args);
        case "subagent":
            return startSubagent(engine, current, args);
        case "btw":
            return askAside(engine, current, args);
        case "busy":
            return keepBusy(engine, current, args);
        case "archive":
            return archiveCurrentSession(engine, current);
        case "compact":
            return engine.actions.summarize(current, composerChoice(engine.state, current));
        case "undo":
            return undoCurrentSession(engine, current);
        case "redo": {
            const marker = engine.state.sessions[current]?.revert?.messageId;
            if (marker) return restoreReverted(engine, current, marker);
        }
    }
}

async function forkSession(engine: Engine, current: string, args: string) {
    const mode = args.toLowerCase() || "active";
    if (mode !== "active" && mode !== "all") {
        engine.actions.notice({ message: t("drift.slash.fork.invalid"), variant: "warning" });
        return;
    }

    const session = await engine.actions.fork(current);
    if (session && selectedSession() === current) selectSession(session.id);
}

async function spawnSession(engine: Engine, current: string, args: string) {
    if (!args.trim()) {
        engine.actions.notice({ message: t("drift.slash.spawn.required"), variant: "warning" });
        return;
    }

    const session = await engine.actions.spawn(current, args.trim());
    if (session && selectedSession() === current) selectSession(session.id);
}

async function startSubagent(engine: Engine, current: string, args: string) {
    // The job runs on the session's model, which a chat that has sent nothing yet does not have.
    if (!engine.state.sessions[current]?.model)
        await engine.actions.useModel(
            current,
            resolveModel(engine.state, prefsFor(current, savedChoice(engine.state, current)).model),
        );
    await engine.actions.startSubagent(current, args);
}

/** `/btw <question>`: answered above the composer from the conversation's context; the conversation never sees it. */
async function askAside(engine: Engine, current: string, args: string) {
    const question = args.trim();
    if (!question) {
        engine.actions.notice({ message: t("drift.slash.btw.required"), variant: "warning" });
        return;
    }

    const id = startAside(current, question);
    try {
        const { answer } = await engine.actions.askAside(current, question);
        settleAside(id, { answer });
    } catch (cause) {
        settleAside(id, { error: cause instanceof Error ? cause.message : String(cause) });
    }
}

/** `/busy 12` keeps twelve of the chat's background subagents working; `/busy off` stops counting. */
async function keepBusy(engine: Engine, current: string, args: string) {
    const word = args.trim().toLowerCase();
    const count = word === "off" ? 0 : Number(word);
    if (!Number.isInteger(count) || count < 0 || count > MAX_KEEP_BUSY) {
        engine.actions.notice({ message: t("drift.slash.busy.invalid", { max: MAX_KEEP_BUSY }), variant: "warning" });
        return;
    }

    await engine.actions.setKeepBusy(current, count);
    engine.actions.notice({
        message: count ? t("drift.slash.busy.set", { count }) : t("drift.slash.busy.cleared"),
        variant: "info",
    });
}

function archiveCurrentSession(engine: Engine, current: string) {
    const workspace = activeWorkspace();
    if (!workspace) return;

    selectSession(null);
    return archiveSession(current, workspace.id, engine.actions.setArchived)
        .then(() => emitThreadArchived(current))
        .catch((cause: unknown) => archiveFailed(engine, cause));
}

async function undoCurrentSession(engine: Engine, current: string) {
    const marker = engine.state.sessions[current]?.revert?.messageId;
    const target = previousUserMessage(engine.state.transcripts[current] ?? [], marker ?? undefined);
    if (!target) return;

    const restored = draftFromMessage(target);
    if (await engine.actions.revert(current, target.info.id)) setComposerDraft(composerScope(current), restored);
}
