import { produce, reconcile } from "solid-js/store";
import { handOverAutoAccept } from "../state/prefs";
import { sessionInWorkspace } from "./sessions";
import { EngineError } from "./native/client";
import { putSession } from "./store";
import { t } from "../state/i18n";

import type { AgentInfo, CommandInfo, McpServerConfig, McpServerStatus } from "./store";
import type { ActionContext } from "./actions-context";
import type {
    BrowserCredentialInput,
    BrowserSettings,
    BundlePartKind,
    CompactAt,
    InstallBundle,
    NewAgent,
    PermissionGrant,
    PermissionRule,
    Client,
    VoiceSpeech,
    VoiceTranscription,
} from "./native/client";

/**
 * Engine and workspace configuration: settings, agents and commands, MCP servers, grants, plugins, skills and prompts.
 */
export function createConfigActions({ requireClient, state, set, workspaces, notice }: ActionContext) {
    async function engineSettings() {
        return requireClient().settings();
    }

    async function setAutoCompact(autoCompact: boolean) {
        return requireClient().putSettings({ autoCompact });
    }

    /** Where conversations compact; the engine sends every model's new point with the catalog. */
    async function setCompactAt(compactAt: CompactAt) {
        return requireClient().putSettings({ compactAt });
    }

    /** How many background subagents run at once; the engine starts or holds queued ones to match. */
    async function setBackgroundTaskLimit(backgroundTaskLimit: number) {
        return requireClient().putSettings({ backgroundTaskLimit });
    }

    /** How many levels of subagents a conversation may have; above 1 its subagents delegate too, in the foreground. */
    async function setDelegationDepth(delegationDepth: number) {
        return requireClient().putSettings({ delegationDepth });
    }

    /** How many subagents with each tag run at once, by tag; the whole map is replaced. */
    async function setTaskTagLimits(taskTagLimits: Record<string, number>) {
        return requireClient().putSettings({ taskTagLimits });
    }

    /** Ultra: on every substantive task the chat orchestrates subagents, cost no object. */
    async function setUltra(id: string, ultra: boolean) {
        const updated = await requireClient().updateSession(id, { ultra });
        putSession(set, sessionInWorkspace(updated, workspaces()));
    }

    /** How many of its background subagents the chat keeps working; Drift tells it to start more when fewer are. 0 is off. */
    async function setKeepBusy(id: string, keepBusy: number) {
        const updated = await requireClient().updateSession(id, { keepBusy });
        putSession(set, sessionInWorkspace(updated, workspaces()));
    }

    /** Whether agents may run commands in the background and see them with `process`. */
    async function setBackgroundProcesses(backgroundProcesses: boolean) {
        return requireClient().putSettings({ backgroundProcesses });
    }

    /** Whether agents get the `browser` tool, and which browser, profile and window it starts with. */
    async function setBrowserSettings(browser: BrowserSettings) {
        return requireClient().putSettings({ browser });
    }

    /** The current workspace's id as the engine knows it, or nothing without a workspace. */
    function currentWorkspace() {
        return workspaces().id(state.directory);
    }

    /** The current workspace's drift.json browser section and stored sign-ins, or nothing without a workspace. */
    async function workspaceBrowser() {
        const workspace = currentWorkspace();
        return workspace ? requireClient().workspaceBrowser(workspace) : undefined;
    }

    /** Stores a sign-in for the current workspace's browser; a password left out keeps the stored one. */
    async function saveBrowserCredential(name: string, body: BrowserCredentialInput) {
        const workspace = currentWorkspace();
        if (!workspace) throw new Error(t("drift.settings.browser.noWorkspace"));
        return requireClient().saveBrowserCredential(workspace, name, body);
    }

    async function removeBrowserCredential(name: string) {
        const workspace = currentWorkspace();
        if (!workspace) throw new Error(t("drift.settings.browser.noWorkspace"));
        return requireClient().removeBrowserCredential(workspace, name);
    }

    /** Whether a command still running at its time limit moves to the background rather than being stopped. */
    async function setShellHandoff(shellHandoff: boolean) {
        return requireClient().putSettings({ shellHandoff });
    }

    /** Whether a subagent may wait on its background command with `wake`, giving up its slot until the command ends. */
    async function setSubagentWake(subagentWake: boolean) {
        return requireClient().putSettings({ subagentWake });
    }

    /**
     * The engine answers this session's asks, and its subagents', except secrets and anything outside the workspace.
     */
    async function setAutoAccept(id: string, autoAccept: boolean) {
        const updated = await requireClient().updateSession(id, { autoAccept });
        putSession(set, sessionInWorkspace(updated, workspaces()));
    }

    /** The provider account the chat uses while it has usage left; null leaves it to the account order. */
    async function setSessionAccount(id: string, account: string | null) {
        const updated = await requireClient().updateSession(id, { account });
        putSession(set, sessionInWorkspace(updated, workspaces()));
    }

    async function setAutoAcceptAll(autoAcceptAll: boolean) {
        const settings = await requireClient().putSettings({ autoAcceptAll });
        set("autoAcceptAll", !!settings.autoAcceptAll);
    }

    /** Settings the UI shows from the engine; auto-accept the webview once kept is handed over the first time. */
    async function refreshEngineSettings() {
        const settings = await requireClient().settings();
        set("autoAcceptAll", !!settings.autoAcceptAll);
        await handOverAutoAccept(async (kept) => {
            if (kept.all && !settings.autoAcceptAll) await setAutoAcceptAll(true);

            const left: string[] = [];
            for (const id of kept.sessions) {
                // A session the engine no longer has is let go; any other failure is offered again next time.
                const settled = await setAutoAccept(id, true).then(
                    () => true,
                    (cause) => cause instanceof EngineError && cause.status === 404,
                );
                if (!settled) left.push(id);
            }

            return { all: false, sessions: left };
        });
    }

    /** Agents and commands come from the workspace's drift.json and .drift/ directory. */
    async function refreshAgents() {
        const workspace = workspaces().id(state.directory);
        if (!workspace) return;

        const config = await requireClient().workspaceConfig(workspace);
        const agents: AgentInfo[] = config.agents.map((agent) => ({
            name: agent.name,
            description: agent.description,
            mode: agent.kind === "subagent" || agent.kind === "all" ? agent.kind : "primary",
            hidden: agent.kind === "action" || !!agent.hidden,
            action: agent.kind === "action",
            source: agent.source ?? "builtin",
            tools: agent.tools ?? [],
            permissions: agent.permissions ?? [],
            ...(agent.variant ? { variant: agent.variant } : {}),
            ...(agent.problem ? { problem: agent.problem } : {}),
            ...(agent.prompt ? { prompt: agent.prompt } : {}),
            ...(agent.model ? { model: { providerID: agent.model.provider, modelID: agent.model.model } } : {}),
        }));
        // Skill usage and choices fill the slash menu; an MCP prompt's arguments become its usage, word by word.
        const commands: CommandInfo[] = config.commands.map((command) => {
            const usage =
                command.usage ??
                (command.arguments?.length
                    ? command.arguments.map((argument) => `<${argument}>`).join(" ")
                    : undefined);
            return {
                name: command.name,
                description: command.description,
                template: command.template,
                ...(usage ? { usage } : {}),
                ...(command.subcommands?.length
                    ? {
                          subcommands: command.subcommands.map((choice) => ({
                              name: choice.name,
                              description: choice.description,
                              ...(choice.usage ? { usage: choice.usage } : {}),
                          })),
                      }
                    : {}),
            };
        });

        // A config file that cannot be read stops every turn here until it is fixed; say so before the first send.
        for (const problem of config.problems ?? [])
            notice({
                id: `config-${workspace}`,
                title: t("drift.config.unreadable"),
                message: problem,
                variant: "error",
                duration: 15_000,
            });
        for (const warning of config.warnings ?? [])
            notice({
                id: `config-warning-${workspace}-${warning}`,
                title: t("drift.config.ignored"),
                message: warning,
                variant: "warning",
                duration: 10_000,
            });
        // A broken agent refuses only its own turns; name it so the first refusal is no surprise.
        for (const agent of agents.filter((agent) => agent.problem))
            notice({
                id: `agent-${workspace}-${agent.name}`,
                title: t("drift.config.agentBroken", { agent: agent.name }),
                message: agent.problem!,
                variant: "warning",
                duration: 15_000,
            });
        set("agents", agents);
        set("disabledAgents", config.disabledAgents ?? []);
        set("commands", commands);
    }

    /** Plugins' grammars; highlighting goes on with the bundled languages when they cannot be read. */
    async function refreshGrammars() {
        const grammars = await requireClient()
            .grammars()
            .catch(() => undefined);
        if (grammars) set("grammars", grammars);
    }

    async function refreshMcp() {
        const servers = await requireClient().mcpServers();
        set("mcpServers", reconcile(Object.fromEntries(servers.map((server) => [server.name, server]))));
    }

    /** Runs one MCP change on the engine and records the state it reports back. */
    async function mcpChange(change: () => Promise<McpServerStatus>) {
        const server = await change();
        set("mcpServers", server.name, reconcile(server));
        return server;
    }

    /** A workspace folder's "always" grants; a folder the engine has no workspace for has none. */
    async function workspaceGrants(directory: string): Promise<PermissionGrant[]> {
        const id = workspaces().id(directory);
        return id ? requireClient().permissionGrants(id) : [];
    }

    /** Takes back one grant, or every grant of the folder's workspace when `grant` is left out. */
    async function revokeGrant(directory: string, grant?: PermissionGrant) {
        const id = workspaces().id(directory);
        if (!id) return;
        await (grant ? requireClient().revokePermissionGrant(id, grant) : requireClient().revokePermissionGrants(id));
    }

    /**
     * `create`: adding a server, which the engine refuses rather than replace one of the same name; left out,
     * `readOnlyTrusted` is the engine's default.
     */
    function mcpSave(
        name: string,
        config: McpServerConfig,
        options: { create?: boolean; readOnlyTrusted?: boolean; directory?: string } = {},
    ) {
        const { directory, ...rest } = options;
        return mcpChange(() =>
            requireClient().saveMcpServer(name, config, { ...rest, workspace: workspaceOf(directory) }),
        );
    }

    /** The engine's id for the folder a stdio server should connect in, if it knows the folder. */
    function workspaceOf(directory?: string) {
        return directory ? workspaces().id(directory) : undefined;
    }

    /** The engine renames in one step and refuses a name already taken, so no other server is ever replaced. */
    async function mcpRename(from: string, to: string, directory?: string) {
        const renamed = await requireClient().renameMcpServer(from, to, workspaceOf(directory));

        set(
            "mcpServers",
            produce((servers) => void delete servers[from]),
        );
        set("mcpServers", renamed.name, reconcile(renamed));

        return renamed;
    }

    async function mcpRemove(name: string) {
        await requireClient().removeMcpServer(name);
        set(
            "mcpServers",
            produce((servers) => void delete servers[name]),
        );
    }

    return {
        engineSettings,
        setBackgroundTaskLimit,
        setDelegationDepth,
        setTaskTagLimits,
        setUltra,
        setKeepBusy,
        setBackgroundProcesses,
        setShellHandoff,
        setSubagentWake,
        setBrowserSettings,
        browserEngines: () => requireClient().browserEngines(),
        downloadBrowserEngine: (engine: string) => requireClient().downloadBrowserEngine(engine),
        setBrowserEnginePath: (engine: string, path: string | null) =>
            requireClient().setBrowserEnginePath(engine, path),
        workspaceBrowser,
        saveBrowserCredential,
        removeBrowserCredential,
        putEngineSettings: (body: Parameters<Client["putSettings"]>[0]) => requireClient().putSettings(body),
        fetchRegistry: (source: string) => requireClient().fetchRegistry(source),
        webSearch: () => requireClient().webSearch(),
        putWebSearch: (body: Parameters<Client["putWebSearch"]>[0]) => requireClient().putWebSearch(body),
        addWebSearchKey: (provider: string, key: string) => requireClient().addWebSearchKey(provider, key),
        webSearchKey: async (provider: string, index: number) =>
            (await requireClient().webSearchKey(provider, index)).key,
        removeWebSearchKey: (provider: string, index: number) => requireClient().removeWebSearchKey(provider, index),
        checkWebSearchKeys: () => requireClient().checkWebSearchKeys(),
        imageGeneration: () => requireClient().imageGeneration(),
        putImageGeneration: (body: Parameters<Client["putImageGeneration"]>[0]) =>
            requireClient().putImageGeneration(body),
        /** Saves a key a provider's images are paid with; an empty key removes it. */
        setImageKey: (provider: string, key: string) => requireClient().setImageKey(provider, key),
        /** An image a tool call returned, by the hash its metadata names. */
        toolImage: (hash: string) => requireClient().blob(hash),
        /** A public site's icon, which the engine fetches and remembers; it fails when the site has none. */
        favicon: (host: string) => requireClient().favicon(host),
        voice: () => requireClient().voice(),
        setVoiceKey: (provider: string, key: string) => requireClient().setVoiceKey(provider, key),
        removeVoiceKey: (provider: string) => requireClient().removeVoiceKey(provider),
        /** One dictated phrase to the cloud provider named; its failure is reported, never retried elsewhere. */
        transcribeSpeech: async (body: VoiceTranscription) => (await requireClient().transcribeSpeech(body)).text,
        speakText: (body: VoiceSpeech) => requireClient().speakText(body),
        /** The voices a speech provider offers the account behind its saved key. */
        speechVoices: (provider: string) => requireClient().speechVoices(provider),
        setAutoCompact,
        setCompactAt,
        setAutoAccept,
        setSessionAccount,
        setAutoAcceptAll,
        refreshEngineSettings,
        refreshAgents,
        /** Writes `~/.config/drift/agents/<name>.md`; the agent shows up once agents are refreshed. */
        createAgent: (body: NewAgent) => requireClient().createAgent(body),
        /** Turns a built-in or bundle agent off for every workspace. */
        disableAgent: (name: string) => requireClient().disableAgent(name),
        /** Removes the user's file for an agent: their own agent, or the file turning one off. */
        deleteAgentFile: (name: string) => requireClient().deleteAgentFile(name),
        basePrompts: () => requireClient().basePrompts(),
        /** Tool names an agent can be limited to: the built-ins and the folder's workspace MCP tools. */
        toolNames: (directory?: string) => requireClient().tools(directory ? workspaces().id(directory) : undefined),
        plugins: () => requireClient().plugins(),
        reloadPlugins: () => requireClient().reloadPlugins(),
        setPluginEnabled: (path: string, enabled: boolean) => requireClient().setPluginEnabled(path, enabled),
        installPlugin: (body: { id: string; url: string; sha256: string; config: unknown; registry?: string }) =>
            requireClient().installPlugin(body),
        removePlugin: (path: string) => requireClient().removePlugin(path),
        configurePlugin: (path: string, config: unknown) => requireClient().configurePlugin(path, config),
        /** Every language server and how it stands; with a folder, its drift.json and node_modules count too. */
        languageServers: (directory?: string) =>
            requireClient().languageServers(directory ? workspaces().id(directory) : undefined),
        checkLanguageServer: (name: string, directory?: string) =>
            requireClient().checkLanguageServer(name, directory ? workspaces().id(directory) : undefined),
        installLanguageServer: (name: string, directory?: string) =>
            requireClient().installLanguageServer(name, directory ? workspaces().id(directory) : undefined),
        setLanguageServerEnabled: (name: string, enabled: boolean, directory?: string) =>
            requireClient().setLanguageServerEnabled(name, enabled, directory ? workspaces().id(directory) : undefined),
        skills: (directory?: string) => requireClient().skills(directory ? workspaces().id(directory) : undefined),
        setSkillEnabled: (path: string, enabled: boolean, directory?: string) =>
            requireClient().setSkillEnabled(path, enabled, directory ? workspaces().id(directory) : undefined),
        skillPacks: () => requireClient().skillPacks(),
        installSkillPack: (body: {
            id: string;
            name: string;
            archive: string;
            subdirs: string[];
            source?: string;
            image?: string;
            skills: string[];
            registry?: string;
        }) => requireClient().installSkillPack(body),
        removeSkillPack: (id: string) => requireClient().removeSkillPack(id),
        bundles: () => requireClient().bundles(),
        installBundle: (body: InstallBundle) => requireClient().installBundle(body),
        removeBundle: (id: string) => requireClient().removeBundle(id),
        setBundleEnabled: (id: string, enabled: boolean) => requireClient().setBundleEnabled(id, enabled),
        setBundlePart: (id: string, kind: BundlePartKind, name: string, enabled: boolean) =>
            requireClient().setBundlePart(id, kind, name, enabled),
        saveBasePrompt: (id: string, text: string) => requireClient().saveBasePrompt(id, text),
        resetBasePrompt: (id: string) => requireClient().resetBasePrompt(id),
        permissionRules: () => requireClient().permissionRules(),
        savePermissionRules: (rules: PermissionRule[]) => requireClient().savePermissionRules(rules),
        workspaceGrants,
        revokeGrant,
        refreshMcp,
        refreshGrammars,
        mcpSave,
        mcpRename,
        mcpRemove,
        mcpSetEnabled: (name: string, enabled: boolean, directory?: string) =>
            mcpChange(() => requireClient().setMcpServerEnabled(name, enabled, workspaceOf(directory))),
        mcpConnect: (name: string, directory?: string) =>
            mcpChange(() => requireClient().connectMcpServer(name, workspaceOf(directory))),
        mcpDisconnect: (name: string, directory?: string) =>
            mcpChange(() => requireClient().disconnectMcpServer(name, workspaceOf(directory))),
        /** The page to open in the browser; the server connects by itself once the user comes back. */
        mcpSignIn: async (name: string) => (await requireClient().signInMcpServer(name)).url,
        mcpSignOut: (name: string) => mcpChange(() => requireClient().signOutMcpServer(name)),
        /** A saved env or header value, shown only on the computer Drift runs on. */
        mcpSavedValue: async (name: string, key: string) => (await requireClient().mcpSavedValue(name, key)).value,
    };
}
