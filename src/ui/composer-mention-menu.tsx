import { t } from "../state/i18n";
import { For } from "solid-js";

import type { createMentionAutocomplete } from "./composer-mentions";

/** The `@` file suggestions above the composer. */
export function ComposerMentionMenu(props: { mention: ReturnType<typeof createMentionAutocomplete> }) {
    const typeLabel = (kind: string) => {
        if (kind === "file") return t("common.file");
        if (kind === "agent") return t("drift.composer.capability.agent");
        if (kind === "skill") return t("command.category.skill");
        if (kind === "tool") return t("drift.composer.capability.tool");
        return t("command.category.plugin");
    };
    const skillState = (path: { kind: string; enabled?: boolean }) => {
        if (path.kind !== "skill") return "";
        return path.enabled ? " - On" : " - Off";
    };
    return (
        <div class="pop-in absolute bottom-full left-3 z-20 mb-2 w-96 overflow-hidden rounded-lg border border-edge bg-overlay py-1 shadow-xl shadow-black/30">
            <For each={props.mention.hits()}>
                {(path, index) => (
                    <button
                        class="flex w-full items-center px-3 py-1.5 text-left text-xs transition-colors"
                        classList={{
                            "bg-raised text-ink": index() === props.mention.activeIndex(),
                            "text-ink-muted": index() !== props.mention.activeIndex(),
                        }}
                        onMouseEnter={() => props.mention.setCursor(index())}
                        onClick={() => props.mention.pick(path)}
                    >
                        <span class="min-w-0 flex-1 truncate">{path.label}</span>
                        <span class="ml-3 shrink-0 text-[0.68rem] text-ink-faint">
                            {typeLabel(path.kind)}
                            {skillState(path)}
                        </span>
                    </button>
                )}
            </For>
        </div>
    );
}
