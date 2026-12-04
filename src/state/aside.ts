import { createSignal } from "solid-js";

/** A `/btw` side question on screen: asked, then answered or failed. Only the newest one is kept. */
type Aside = { id: number; sessionId: string; question: string; answer?: string; error?: string };

const [aside, setAside] = createSignal<Aside | null>(null);
let asked = 0;

export { aside };

export function startAside(sessionId: string, question: string) {
    asked += 1;
    setAside({ id: asked, sessionId, question });

    return asked;
}

/** Fills in an answer, unless a newer question or a close has replaced the one it is for. */
export function settleAside(id: number, outcome: { answer: string } | { error: string }) {
    setAside((current) => (current?.id === id ? { ...current, ...outcome } : current));
}

/** Closes the side question shown for `sessionId`; false when none was. */
export function closeAside(sessionId: string | null) {
    if (!sessionId || aside()?.sessionId !== sessionId) return false;
    setAside(null);

    return true;
}
