import { selectedSession } from "../state/selection";
import { aside, closeAside } from "../state/aside";
import { TextShimmer } from "./text-shimmer";
import { useEngine } from "../engine";
import { Markdown } from "./markdown";
import { t } from "../state/i18n";
import { Show } from "solid-js";

/** The newest `/btw` question of the open conversation and its answer, until closed or asked again. */
export function AsidePanel() {
    const engine = useEngine();
    const shown = () => {
        const current = aside();
        return current && current.sessionId === selectedSession() ? current : null;
    };

    return (
        <Show when={shown()}>
            {(current) => (
                <div
                    class="composer-layer-card fade-up min-w-0 rounded-lg border border-accent/40 bg-surface text-sm"
                    role="region"
                    aria-label={t("drift.aside.title")}
                    onKeyDown={(event) => {
                        if (event.key === "Escape") closeAside(current().sessionId);
                    }}
                >
                    <div class="flex items-start gap-2 px-3 pt-2">
                        <span class="shrink-0 text-xs font-medium text-accent">{t("drift.aside.title")}</span>
                        <span class="min-w-0 flex-1 text-xs break-words whitespace-pre-wrap text-ink-muted">
                            {current().question}
                        </span>
                        <button
                            class="flex size-5 shrink-0 items-center justify-center rounded text-ink-faint transition-colors hover:bg-overlay hover:text-ink"
                            title={t("drift.aside.close")}
                            aria-label={t("drift.aside.close")}
                            onClick={() => closeAside(current().sessionId)}
                        >
                            <svg
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                stroke-width="2"
                                class="size-3.5"
                            >
                                <path d="M6 6l12 12M18 6L6 18" />
                            </svg>
                        </button>
                    </div>
                    <div class="max-h-[min(20rem,40dvh)] overflow-y-auto overscroll-contain px-3 pt-1 pb-2.5">
                        <Show
                            when={current().answer}
                            fallback={
                                <Show
                                    when={current().error}
                                    fallback={<TextShimmer text={t("drift.aside.thinking")} class="text-xs" />}
                                >
                                    {(error) => <div class="text-xs text-danger">{error()}</div>}
                                </Show>
                            }
                        >
                            {(answer) => (
                                <div class="text-ink">
                                    <Markdown
                                        text={answer()}
                                        directory={engine.state.sessions[current().sessionId]?.directory}
                                        done
                                    />
                                </div>
                            )}
                        </Show>
                    </div>
                </div>
            )}
        </Show>
    );
}
