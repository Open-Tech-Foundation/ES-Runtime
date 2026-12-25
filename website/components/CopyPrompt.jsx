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
      className="inline-flex items-center gap-2 rounded-full border border-brand-200 bg-brand-50/60 px-5 py-3 text-sm font-semibold text-brand-800 shadow-sm transition-colors hover:border-brand-300 hover:bg-brand-50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-brand-400 dark:border-brand-800/70 dark:bg-brand-950/40 dark:text-brand-200 dark:hover:border-brand-700 dark:hover:bg-brand-950/70"
    >
      {copied ? (
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" className="text-emerald-600 dark:text-emerald-400" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>
      ) : (
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" className="text-brand-500 dark:text-brand-400" aria-hidden="true"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>
      )}
      <span aria-live="polite">{copied ? "Copied" : "Copy prompt for AI agent"}</span>
    </button>
  );
}
