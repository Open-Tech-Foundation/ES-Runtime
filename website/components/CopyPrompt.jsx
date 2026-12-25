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
      className="inline-flex items-center gap-2 rounded-full border border-zinc-200 bg-white px-5 py-3 text-sm font-semibold text-zinc-900 shadow-sm transition-colors hover:border-zinc-300 hover:bg-zinc-50 dark:border-zinc-700 dark:bg-zinc-900 dark:text-zinc-100 dark:hover:border-zinc-600 dark:hover:bg-zinc-800"
    >
      <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" className="text-brand-500" aria-hidden="true"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
      <span aria-live="polite">{copied ? "Copied" : "Copy prompt for AI agent"}</span>
    </button>
  );
}
