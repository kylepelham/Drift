/** Switching the desktop's main window between this PC's Drift and the Drift on a linked computer, or giving a linked
 * computer a window of its own. On this PC the shell does it (src-tauri/src/computers.rs); on another computer, shown
 * through the shell's local proxy, the proxy's own API does, and reports which PC it can return to. A phone's proxy
 * has no PC of its own, so it offers no switcher. */

import { shellInvoke, shellWindow } from "../shell";
import { appConnector } from "../app/api";
import { isAppRuntime } from "../runtime";

export type LinkedComputer = {
    id: string;
    name: string;
    /** Its address on the network it was last reached on. */
    address?: string;
    /** Whether it can be reached away from its network, through its tunnel. */
    anywhere: boolean;
};

/** A computer with Remote Access on that answered on this network. */
export type NearbyComputer = { id: string; name: string; address: string; linked: boolean };

/** A computer asked to accept this device: the request waited on, and the code both screens show. */
export type WaitingComputer = { id: string; name: string; code: string };

/** Finding computers and asking one to accept this device; its user accepts or declines it. */
export type Connector = {
    nearby(): Promise<NearbyComputer[]>;
    ask(address: string): Promise<WaitingComputer>;
    /** Resolves once the computer accepted, to its id; rejects when it declined or the request ran out. */
    answer(request: string): Promise<{ id: string }>;
    cancel(request: string): Promise<unknown>;
};

/** The linked computers, and whether the sidebar shows them as tabs for one-click switching. */
type LinkedComputers = { computers: LinkedComputer[]; tabs: boolean };

export type ComputerSwitcher = {
    /** The linked computer this window shows; undefined while it shows this PC. */
    current?: string;
    list(): Promise<LinkedComputers>;
    setTabs(on: boolean): Promise<unknown>;
    /** The linked computers that answer now, by id. */
    online(): Promise<string[]>;
    /** Shows a linked computer's Drift in this window. */
    open(id: string): Promise<void>;
    /** Shows this PC's own Drift again: in this window, or by bringing the main window forward from a computer's own. */
    home(): Promise<void>;
    /** Shows a linked computer in a window of its own, leaving this one on this PC; absent in that window. */
    openWindow?(id: string): Promise<unknown>;
    /** Finds computers and asks one to accept this PC; a computer it accepted is then opened. */
    connector: Connector;
    /** Unlinks a computer, signing this PC out of it. */
    forget(id: string): Promise<void>;
};

type ProxyComputers = {
    computers: (LinkedComputer & { active: boolean })[];
    tabs: boolean;
    local?: string | null;
};

async function proxyCall<T>(method: "GET" | "POST", path: string, body?: unknown): Promise<T> {
    const response = await fetch(`/app/api${path}`, {
        method,
        credentials: "same-origin",
        headers: body === undefined ? undefined : { "content-type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
    });
    const value = (await response.json().catch(() => null)) as (T & { error?: string }) | null;
    if (!response.ok || !value) throw new Error(value?.error || `request failed (${response.status})`);

    return value;
}

function shellSwitcher(invoke: NonNullable<ReturnType<typeof shellInvoke>>): ComputerSwitcher {
    return {
        list: () => invoke<LinkedComputers>("computers_list"),
        setTabs: (on) => invoke("computers_set_tabs", { on }),
        online: () => invoke<string[]>("computers_online"),
        open: (id) => invoke("computers_open", { id }),
        home: async () => {},
        openWindow: (id) => invoke("computers_open_window", { id }),
        connector: {
            nearby: () => invoke<NearbyComputer[]>("computers_nearby"),
            ask: (address) => invoke<WaitingComputer>("computers_ask", { address }),
            answer: (id) => invoke<{ id: string }>("computers_answer", { id }),
            cancel: (id) => invoke("computers_cancel", { id }),
        },
        forget: (id) => invoke("computers_forget", { id }),
    };
}

function proxySwitcher(current: string | undefined): ComputerSwitcher {
    const showChosen = () => window.location.replace("/app");
    const ownWindow = shellWindow()?.label === "computer";
    return {
        current,
        list: () => proxyCall<ProxyComputers>("GET", "/computers"),
        setTabs: (on) => proxyCall("POST", "/tabs", { on }),
        online: () => proxyCall<{ online: string[] }>("GET", "/online").then((value) => value.online),
        open: async (id) => {
            await proxyCall("POST", "/use", { id });
            showChosen();
        },
        home: async () => {
            await proxyCall("POST", "/local");
        },
        openWindow: ownWindow ? undefined : (id) => proxyCall("POST", "/window", { id }),
        connector: appConnector,
        forget: async (id) => {
            await proxyCall("POST", "/forget", { id });
            if (id !== current) return;
            await proxyCall("POST", "/local");
            if (ownWindow) shellWindow()?.close();
        },
    };
}

/** The switcher for this window, or undefined where there is no PC to switch from: a browser, or the phone app. */
export async function computerSwitcher(): Promise<ComputerSwitcher | undefined> {
    const invoke = shellInvoke();
    if (invoke) return shellSwitcher(invoke);
    if (!isAppRuntime()) return undefined;

    const reported = await proxyCall<ProxyComputers>("GET", "/computers").catch(() => undefined);
    if (!reported?.local) return undefined;

    return proxySwitcher(reported.computers.find((computer) => computer.active)?.id);
}
