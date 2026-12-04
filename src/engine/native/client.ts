// Typed access to the native engine. Request and response shapes come from the generated types.
import type { components, operations } from "./types";

type ErrorBody = components["schemas"]["ErrorBody"];

export type Target = { url: string; token: string };

/**
 * The engine's `MAX_REQUEST_BYTES`: a larger request is cut off mid-upload, which a browser reports only as a failed
 * fetch.
 */
export const maxRequestBytes = 64 * 1024 * 1024;
export type PluginInfo = components["schemas"]["PluginInfo"];
export type LspStatus = components["schemas"]["LspStatus"];
export type Grammar = components["schemas"]["Grammar"];
export type SkillPack = components["schemas"]["Pack"];
export type Bundle = components["schemas"]["Bundle"];
export type InstallBundle = components["schemas"]["InstallBundle"];
export type BundlePartKind = components["schemas"]["BundlePartKind"];
export type UserSkill = components["schemas"]["UserSkill"];
export type NewAgent = components["schemas"]["NewAgent"];
export type NewWorkspace = components["schemas"]["NewWorkspace"];
export type Frame = components["schemas"]["Frame"];
export type Envelope = components["schemas"]["Envelope"];
export type Incoming = components["schemas"]["Incoming"];
export type MessageWithParts = components["schemas"]["MessageWithParts"];
export type Prompt = components["schemas"]["Prompt"];
export type PermissionRule = components["schemas"]["Rule"];
export type PermissionGrant = components["schemas"]["Grant"];
export type TaskRecord = components["schemas"]["TaskRecord"];
export type ReplyBody = components["schemas"]["ReplyBody"];
export type McpServerStatus = components["schemas"]["ServerStatus"];
/** What the UI sends: a `null` env or header value keeps the saved one. */
export type McpServerConfig = components["schemas"]["ServerConfigInput"];
/** What the UI sees: env and header names, never their values. */
export type McpServerConfigView = components["schemas"]["ServerConfigView"];
/** Where a local server listens and the largest window its models run with. */
export type LocalServer = components["schemas"]["LocalServer"];
export type LocalServerInput = components["schemas"]["LocalServerInput"];
export type Review = components["schemas"]["Review"];
export type ReviewFile = components["schemas"]["ReviewFile"];
export type ReviewRefs = components["schemas"]["ReviewRefs"];
export type ReviewFinding = components["schemas"]["ReviewFinding"];
export type FindingOutcome = components["schemas"]["FindingOutcome"];
export type GitSource = operations["reviewWorkspace"]["parameters"]["query"]["source"];
export type VoiceTranscription = components["schemas"]["Transcription"];
export type VoiceSpeech = components["schemas"]["Speech"];
export type BrowserSettings = components["schemas"]["BrowserSettings"];
export type CompactAt = components["schemas"]["CompactAt"];
/** The model and level the composer shows, for a compaction the user asks for. */
export type ModelChoice = components["schemas"]["ModelChoice"];
export type ViewInput = components["schemas"]["ViewInput"];
export type BrowserKind = components["schemas"]["BrowserKind"];
export type EngineStatus = components["schemas"]["EngineStatus"];
export type WorkspaceBrowser = components["schemas"]["WorkspaceBrowser"];
export type BrowserCredential = components["schemas"]["Credential"];
export type BrowserCredentialInput = components["schemas"]["CredentialInput"];

type Json<Op extends keyof operations, Status extends number> =
    operations[Op]["responses"] extends Record<Status, { content: { "application/json": infer Body } }> ? Body : never;

export class EngineError extends Error {
    constructor(
        readonly status: number,
        readonly path: string,
        readonly code?: string,
        detail?: string,
    ) {
        super(detail ?? `engine ${status} on ${path}`);
    }
}

/** The active workspace a stdio MCP server connects in, as a query string. */
const inWorkspace = (workspace?: string) => (workspace ? `?${new URLSearchParams({ workspace })}` : "");

export function createClient(target: Target) {
    const request = async <T>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> => {
        const response = await fetch(`${target.url}${path}`, {
            method,
            headers: {
                authorization: `Bearer ${target.token}`,
                ...(body === undefined ? {} : { "content-type": "application/json" }),
            },
            body: body === undefined ? undefined : JSON.stringify(body),
            signal,
        });
        if (!response.ok) {
            const error = (await response.json().catch(() => null)) as ErrorBody | null;
            throw new EngineError(response.status, path, error?.code, error?.message);
        }

        const text = await response.text();

        return (text ? JSON.parse(text) : undefined) as T;
    };
    const query = (params: Record<string, string | number | boolean | null | undefined>) => {
        const search = new URLSearchParams();
        for (const [key, value] of Object.entries(params))
            if (value !== undefined && value !== null) search.set(key, String(value));

        const text = search.toString();

        return text ? `?${text}` : "";
    };
    return {
        health: () => request<Json<"health", 200>>("GET", "/health"),
        workspaces: () => request<Json<"listWorkspaces", 200>>("GET", "/workspaces"),
        workspaceConfig: (id: string) => request<Json<"workspaceConfig", 200>>("GET", `/workspaces/${id}/config`),
        runCommand: (id: string, name: string, args: string) =>
            request<Json<"runCommand", 202>>("POST", `/sessions/${id}/command`, { name, arguments: args }),
        startSubagent: (id: string, args: string) =>
            request<Json<"startSubagent", 202>>("POST", `/sessions/${id}/subagent`, { arguments: args }),
        createWorkspace: (body: NewWorkspace) => request<Json<"createWorkspace", 201>>("POST", "/workspaces", body),
        sessions: (params: operations["listSessions"]["parameters"]["query"] = {}) =>
            request<Json<"listSessions", 200>>("GET", `/sessions${query({ ...params })}`),
        createSession: (body: components["schemas"]["NewSessionBody"]) =>
            request<Json<"createSession", 201>>("POST", "/sessions", body),
        spawnThread: (id: string, instruction: string) =>
            request<Json<"spawnThread", 201>>("POST", `/sessions/${id}/spawn`, { instruction }),
        forkSession: (id: string, atMessage?: string) =>
            request<Json<"forkSession", 201>>("POST", `/sessions/${id}/fork`, { atMessage }),
        exportSessions: (ids: string[]) => request<Json<"exportSessions", 200>>("POST", "/sessions/export", { ids }),
        importSessions: (workspaceId: string, backup: components["schemas"]["Backup"]) =>
            request<Json<"importSessions", 200>>("POST", "/sessions/import", { workspaceId, backup }),
        moveSession: (id: string, workspaceId: string) =>
            request<Json<"moveSession", 200>>("POST", `/sessions/${id}/move`, { workspaceId }),
        compactSession: (id: string, choice?: ModelChoice) => request<void>("POST", `/sessions/${id}/compact`, choice),
        queue: (id: string) => request<Json<"listQueue", 200>>("GET", `/sessions/${id}/queue`),
        queuePrompt: (id: string, prompt: components["schemas"]["Prompt"]) =>
            request<Json<"queuePrompt", 201>>("POST", `/sessions/${id}/queue`, prompt),
        editQueued: (id: string, prompt: components["schemas"]["Prompt"]) =>
            request<void>("PUT", `/queue/${id}`, prompt),
        discardQueued: (id: string) => request<void>("DELETE", `/queue/${id}`),
        sendQueuedNow: (id: string) => request<Json<"sendQueuedNow", 202>>("POST", `/queue/${id}/send`),
        switchRetryModel: (id: string, model: components["schemas"]["ModelRef"], variant: string | null) =>
            request<void>("POST", `/sessions/${id}/retry`, { model, variant }),
        revertSession: (id: string, messageId: string, keepFiles = false) =>
            request<Json<"revertSession", 200>>("POST", `/sessions/${id}/revert`, { messageId, keepFiles }),
        unrevertSession: (id: string) => request<Json<"unrevertSession", 200>>("POST", `/sessions/${id}/unrevert`),
        settings: () => request<Json<"getSettings", 200>>("GET", "/settings"),
        putSettings: (body: components["schemas"]["EngineSettingsInput"]) =>
            request<Json<"putSettings", 200>>("PUT", "/settings", body),
        webSearch: () => request<Json<"getWebSearch", 200>>("GET", "/websearch"),
        putWebSearch: (body: components["schemas"]["WebSearch"]) =>
            request<Json<"putWebSearch", 200>>("PUT", "/websearch", body),
        addWebSearchKey: (provider: string, key: string) =>
            request<Json<"addWebSearchKey", 200>>("POST", "/websearch/keys", { provider, key }),
        webSearchKey: (provider: string, index: number) =>
            request<Json<"getWebSearchKey", 200>>(
                "GET",
                `/websearch/keys?${new URLSearchParams({ provider, index: String(index) })}`,
            ),
        removeWebSearchKey: (provider: string, index: number) =>
            request<Json<"removeWebSearchKey", 200>>(
                "DELETE",
                `/websearch/keys?${new URLSearchParams({ provider, index: String(index) })}`,
            ),
        checkWebSearchKeys: () => request<Json<"checkWebSearchKeys", 200>>("POST", "/websearch/check"),
        imageGeneration: () => request<Json<"getImageGeneration", 200>>("GET", "/image-generation"),
        putImageGeneration: (body: components["schemas"]["ImageGeneration"]) =>
            request<Json<"putImageGeneration", 200>>("PUT", "/image-generation", body),
        setImageKey: (provider: string, key: string) =>
            request<Json<"setImageKey", 200>>("PUT", "/image-generation/keys", { provider, key }),
        blob: (hash: string) => request<Json<"getBlob", 200>>("GET", `/blobs/${encodeURIComponent(hash)}`),
        favicon: (host: string) => request<Json<"getFavicon", 200>>("GET", `/favicons/${encodeURIComponent(host)}`),
        voice: () => request<Json<"getVoice", 200>>("GET", "/voice"),
        setVoiceKey: (provider: string, key: string) =>
            request<Json<"setVoiceKey", 200>>("PUT", "/voice/keys", { provider, key }),
        removeVoiceKey: (provider: string) =>
            request<Json<"removeVoiceKey", 200>>("DELETE", `/voice/keys?${new URLSearchParams({ provider })}`),
        transcribeSpeech: (body: VoiceTranscription) =>
            request<Json<"transcribeSpeech", 200>>("POST", "/voice/transcribe", body),
        speakText: (body: VoiceSpeech) => request<Json<"speakText", 200>>("POST", "/voice/speak", body),
        speechVoices: (provider: string) =>
            request<Json<"speechVoices", 200>>("GET", `/voice/voices?${new URLSearchParams({ provider })}`),
        fetchRegistry: (source: string) =>
            request<unknown>("GET", `/registries/fetch?${new URLSearchParams({ source })}`),
        basePrompts: () => request<Json<"listBasePrompts", 200>>("GET", "/prompts"),
        createAgent: (body: NewAgent) => request<void>("POST", "/agents", body),
        disableAgent: (name: string) => request<void>("POST", `/agents/${encodeURIComponent(name)}/disable`),
        deleteAgentFile: (name: string) => request<void>("DELETE", `/agents/${encodeURIComponent(name)}`),
        plugins: () => request<Json<"listPlugins", 200>>("GET", "/plugins"),
        grammars: () => request<Json<"listGrammars", 200>>("GET", "/grammars"),
        reloadPlugins: () => request<Json<"reloadPlugins", 200>>("POST", "/plugins/reload"),
        setPluginEnabled: (path: string, enabled: boolean) =>
            request<Json<"setPluginEnabled", 200>>("PUT", "/plugins/enabled", { path, enabled }),
        installPlugin: (body: components["schemas"]["Install"]) =>
            request<Json<"installPlugin", 200>>("POST", "/plugins/install", body),
        removePlugin: (path: string) =>
            request<Json<"removePlugin", 200>>("DELETE", `/plugins?${new URLSearchParams({ path })}`),
        skills: (workspaceId?: string) =>
            request<Json<"listSkills", 200>>(
                "GET",
                `/skills${workspaceId ? `?${new URLSearchParams({ workspace: workspaceId })}` : ""}`,
            ),
        setSkillEnabled: (path: string, enabled: boolean, workspace?: string) =>
            request<Json<"setSkillEnabled", 200>>("PUT", "/skills/enabled", { path, enabled, workspace }),
        skillPacks: () => request<Json<"listSkillPacks", 200>>("GET", "/skills/packs"),
        installSkillPack: (body: components["schemas"]["InstallPack"]) =>
            request<Json<"installSkillPack", 200>>("POST", "/skills/packs", body),
        removeSkillPack: (id: string) =>
            request<Json<"removeSkillPack", 200>>("DELETE", `/skills/packs?${new URLSearchParams({ id })}`),
        bundles: () => request<Json<"listBundles", 200>>("GET", "/bundles"),
        installBundle: (body: InstallBundle) => request<Json<"installBundle", 200>>("POST", "/bundles", body),
        removeBundle: (id: string) =>
            request<Json<"removeBundle", 200>>("DELETE", `/bundles?${new URLSearchParams({ id })}`),
        setBundleEnabled: (id: string, enabled: boolean) =>
            request<Json<"setBundleEnabled", 200>>("PUT", "/bundles/enabled", { id, enabled }),
        setBundlePart: (id: string, kind: BundlePartKind, name: string, enabled: boolean) =>
            request<Json<"setBundlePart", 200>>("PUT", "/bundles/parts", { id, kind, name, enabled }),
        configurePlugin: (path: string, config: unknown) =>
            request<Json<"configurePlugin", 200>>("PUT", "/plugins/config", { path, config }),
        languageServers: (workspaceId?: string) =>
            request<Json<"listLanguageServers", 200>>(
                "GET",
                `/lsp${workspaceId ? `?${new URLSearchParams({ workspace: workspaceId })}` : ""}`,
            ),
        checkLanguageServer: (name: string, workspace?: string) =>
            request<Json<"checkLanguageServer", 200>>("POST", "/lsp/check", { name, workspace }),
        installLanguageServer: (name: string, workspace?: string) =>
            request<Json<"installLanguageServer", 200>>("POST", "/lsp/install", { name, workspace }),
        setLanguageServerEnabled: (name: string, enabled: boolean, workspace?: string) =>
            request<Json<"setLanguageServerEnabled", 200>>("PUT", "/lsp/enabled", { name, enabled, workspace }),
        tools: (workspaceId?: string) =>
            request<Json<"listTools", 200>>(
                "GET",
                `/tools${workspaceId ? `?${new URLSearchParams({ workspace: workspaceId })}` : ""}`,
            ),
        saveBasePrompt: (id: string, text: string) =>
            request<Json<"saveBasePrompt", 200>>("PUT", `/prompts/${id}`, { text }),
        resetBasePrompt: (id: string) => request<Json<"resetBasePrompt", 200>>("DELETE", `/prompts/${id}`),
        session: (id: string) => request<Json<"getSession", 200>>("GET", `/sessions/${id}`),
        updateSession: (id: string, body: components["schemas"]["PatchSession"]) =>
            request<Json<"updateSession", 200>>("PATCH", `/sessions/${id}`, body),
        deleteSession: (id: string) => request<void>("DELETE", `/sessions/${id}`),
        purgeArchivedSession: (id: string) => request<void>("DELETE", `/sessions/${id}?archived=true`),
        purgeWorkspace: (id: string) => request<Json<"purgeWorkspace", 200>>("POST", `/workspaces/${id}/purge`),
        messages: (id: string, params: operations["listMessages"]["parameters"]["query"] = {}, signal?: AbortSignal) =>
            request<Json<"listMessages", 200>>(
                "GET",
                `/sessions/${id}/messages${query({ ...params })}`,
                undefined,
                signal,
            ),
        submit: (id: string, prompt: Prompt) =>
            request<Json<"submitTurn", 202>>("POST", `/sessions/${id}/turns`, prompt),
        findFiles: (workspaceId: string, text: string, signal?: AbortSignal) =>
            request<Json<"findFiles", 200>>(
                "GET",
                `/workspaces/${workspaceId}/files${query({ query: text })}`,
                undefined,
                signal,
            ),
        abort: (id: string, only?: "turn") =>
            request<Json<"abortTurn", 200>>("POST", `/sessions/${id}/abort${query({ only })}`),
        providers: () => request<Json<"listProviders", 200>>("GET", "/providers"),
        setProviderKey: (id: string, key: string) => request<void>("PUT", `/providers/${id}/key`, { key }),
        removeProviderCredentials: (id: string) => request<void>("DELETE", `/providers/${id}/credentials`),
        localServer: (id: string) => request<Json<"getLocalServer", 200>>("GET", `/providers/${id}/server`),
        setLocalServer: (id: string, input: LocalServerInput) =>
            request<Json<"setLocalServer", 200>>("PUT", `/providers/${id}/server`, input),
        startOAuth: (id: string, mode: components["schemas"]["OAuthMode"]) =>
            request<Json<"startOAuth", 200>>("POST", `/providers/${id}/oauth`, { mode }),
        finishOAuth: (id: string, input: string, state?: string) =>
            request<void>("POST", `/providers/${id}/oauth/callback`, { input, state }),
        reorderProviderAccounts: (id: string, order: string[]) =>
            request<void>("PUT", `/providers/${id}/accounts`, { order }),
        changeProviderAccount: (
            id: string,
            account: string,
            change: { label?: string; cyberVerified?: boolean; fastOnly?: boolean },
        ) => request<void>("PATCH", `/providers/${id}/accounts/${encodeURIComponent(account)}`, change),
        removeProviderAccount: (id: string, account: string) =>
            request<void>("DELETE", `/providers/${id}/accounts/${encodeURIComponent(account)}`),
        permissions: () => request<Json<"listPermissions", 200>>("GET", "/permissions"),
        replyPermission: (id: string, body: ReplyBody) => request<void>("POST", `/permissions/${id}/reply`, body),
        permissionRules: () => request<Json<"listPermissionRules", 200>>("GET", "/permission-rules"),
        savePermissionRules: (rules: PermissionRule[]) =>
            request<Json<"savePermissionRules", 200>>("PUT", "/permission-rules", rules),
        permissionGrants: (workspaceId: string) =>
            request<Json<"listPermissionGrants", 200>>("GET", `/workspaces/${workspaceId}/permission-grants`),
        revokePermissionGrant: (workspaceId: string, grant: PermissionGrant) =>
            request<void>("POST", `/workspaces/${workspaceId}/permission-grants/revoke`, grant),
        revokePermissionGrants: (workspaceId: string) =>
            request<void>("DELETE", `/workspaces/${workspaceId}/permission-grants`),
        questions: () => request<Json<"listQuestions", 200>>("GET", "/questions"),
        answerQuestion: (id: string, answers: string[][]) =>
            request<void>("POST", `/questions/${id}/reply`, { answers }),
        rejectQuestion: (id: string) => request<void>("POST", `/questions/${id}/reject`),
        mcpServers: () => request<Json<"listMcpServers", 200>>("GET", "/mcp"),
        saveMcpServer: (
            name: string,
            config: McpServerConfig,
            options: { create?: boolean; readOnlyTrusted?: boolean; workspace?: string } = {},
        ) => {
            const query = new URLSearchParams();
            if (options.create) query.set("create", "true");
            if (options.readOnlyTrusted !== undefined) query.set("readOnlyTrusted", String(options.readOnlyTrusted));
            if (options.workspace) query.set("workspace", options.workspace);

            const search = query.size ? `?${query}` : "";

            return request<Json<"saveMcpServer", 200>>("PUT", `/mcp/${name}${search}`, config);
        },
        renameMcpServer: (name: string, to: string, workspace?: string) =>
            request<Json<"renameMcpServer", 200>>("POST", `/mcp/${name}/rename${inWorkspace(workspace)}`, { to }),
        removeMcpServer: (name: string) => request<void>("DELETE", `/mcp/${name}`),
        connectMcpServer: (name: string, workspace?: string) =>
            request<Json<"connectMcpServer", 200>>("POST", `/mcp/${name}/connect${inWorkspace(workspace)}`),
        disconnectMcpServer: (name: string, workspace?: string) =>
            request<Json<"disconnectMcpServer", 200>>("POST", `/mcp/${name}/disconnect${inWorkspace(workspace)}`),
        signInMcpServer: (name: string) => request<Json<"signInMcpServer", 200>>("POST", `/mcp/${name}/signin`),
        signOutMcpServer: (name: string) => request<Json<"signOutMcpServer", 200>>("DELETE", `/mcp/${name}/signin`),
        mcpSavedValue: (name: string, key: string) =>
            request<Json<"mcpSavedValue", 200>>("GET", `/mcp/${name}/values/${encodeURIComponent(key)}`),
        setMcpServerEnabled: (name: string, enabled: boolean, workspace?: string) =>
            request<Json<"setMcpServerEnabled", 200>>("PUT", `/mcp/${name}/enabled${inWorkspace(workspace)}`, {
                enabled,
            }),
        todos: (id: string) => request<Json<"listTodos", 200>>("GET", `/sessions/${id}/todos`),
        tasks: (id: string) => request<Json<"listTasks", 200>>("GET", `/sessions/${id}/tasks`),
        stopTask: (id: string) => request<Json<"abortTask", 200>>("POST", `/tasks/${id}/abort`),
        processes: (id: string) => request<Json<"listProcesses", 200>>("GET", `/sessions/${id}/processes`),
        stopProcess: (id: string) => request<Json<"stopProcess", 200>>("POST", `/processes/${id}/stop`),
        moveCallToBackground: (id: string, callId: string) =>
            request<void>("POST", `/sessions/${id}/calls/${encodeURIComponent(callId)}/background`),
        bringToFront: (id: string, front: { processId: string } | { taskId: string }) =>
            request<void>("POST", `/sessions/${id}/front`, front),
        askAside: (id: string, question: string) =>
            request<Json<"askAside", 200>>("POST", `/sessions/${id}/aside`, { question }),
        processOutput: (id: string) => request<Json<"processOutput", 200>>("GET", `/processes/${id}/output`),
        browser: (id: string) => request<Json<"getBrowser", 200>>("GET", `/sessions/${id}/browser`),
        startBrowser: (id: string) => request<Json<"startBrowser", 200>>("POST", `/sessions/${id}/browser`),
        stopBrowser: (id: string) => request<Json<"stopBrowser", 200>>("POST", `/sessions/${id}/browser/stop`),
        browserEngines: () => request<Json<"browserEngines", 200>>("GET", "/browser/engines"),
        downloadBrowserEngine: (engine: string) => request<undefined>("POST", `/browser/engines/${engine}/download`),
        setBrowserEnginePath: (engine: string, path: string | null) =>
            request<Json<"setBrowserEnginePath", 200>>("PUT", `/browser/engines/${engine}/path`, { path }),
        workspaceBrowser: (workspaceId: string) =>
            request<Json<"workspaceBrowser", 200>>("GET", `/workspaces/${workspaceId}/browser`),
        saveBrowserCredential: (workspaceId: string, name: string, body: components["schemas"]["CredentialInput"]) =>
            request<Json<"saveBrowserCredential", 200>>(
                "PUT",
                `/workspaces/${workspaceId}/browser/credentials/${encodeURIComponent(name)}`,
                body,
            ),
        removeBrowserCredential: (workspaceId: string, name: string) =>
            request<Json<"removeBrowserCredential", 200>>(
                "DELETE",
                `/workspaces/${workspaceId}/browser/credentials/${encodeURIComponent(name)}`,
            ),
        /** The view socket's address: frames of the browser's active page out, the user's input in. */
        browserViewUrl: (id: string) =>
            `${target.url.replace(/^http/, "ws")}/sessions/${id}/browser/view?token=${target.token}`,
        reviewTurn: (sessionId: string, messageId: string) =>
            request<Json<"reviewTurn", 200>>("GET", `/sessions/${sessionId}/review/${messageId}`),
        reviewWorkspace: (workspaceId: string, source: GitSource, target?: string) =>
            request<Json<"reviewWorkspace", 200>>(
                "GET",
                `/workspaces/${workspaceId}/review${query({ source, target })}`,
            ),
        reviewRefs: (workspaceId: string) =>
            request<Json<"reviewRefs", 200>>("GET", `/workspaces/${workspaceId}/review/refs`),
    };
}

export type Client = ReturnType<typeof createClient>;
