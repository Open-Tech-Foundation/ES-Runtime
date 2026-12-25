// A button that copies the AI-agent prompt (src/agentPrompt.js) to the
// clipboard, for a reader who starts with a coding agent rather than the docs.
import { agentPrompt } from "../src/agentPrompt.js";

export default function CopyPrompt() {
  let copied = $state(false);

  async function copy() {
    await navigator.clipboard.writeText(agentPrompt);
    copied = true;
    setTimeout(() => (copied = false), 2000);
  }

  return (
    <button
      type="button"
      onclick={copy}
      title="Copies a prompt to paste into your AI coding agent"
      className="inline-flex items-center gap-1.5 rounded-full bg-zinc-950 px-4 py-2 text-[13px] font-semibold text-white shadow-sm transition-colors hover:bg-zinc-800 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-zinc-500 dark:bg-black dark:ring-1 dark:ring-inset dark:ring-white/15 dark:hover:bg-zinc-900"
    >
      {copied ? (
        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" className="text-emerald-400" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>
      ) : (
        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" className="text-zinc-300" aria-hidden="true"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
      )}
      <span aria-live="polite">{copied ? "Copied" : "Copy prompt for AI agent"}</span>
    </button>
  );
}
