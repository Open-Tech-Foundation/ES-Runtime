// The text the landing page's "Copy prompt for AI agent" button copies. One
// home: the button imports it, and crates/cli-common/tests/agent_skill.rs checks
// that every link in it resolves. It points the agent at the docs and the skill
// rather than repeating them, and never tells it to install anything unasked.
const SITE = "https://esrun.opentechf.org";

export const agentPrompt = `I want to use ES-Runtime (esrun and esdev) in this project.

1. Read ${SITE}/skills/es-runtime/SKILL.md for the rules, and ${SITE}/llms.txt for the docs.
2. Check whether esdev is installed (esdev --version). If not, show me the install command from ${SITE}/docs/install and wait for me to run it.
3. Then help me start: create a project with esdev create, explain each step, and use the narrowest permission flags when we run it with esrun.

Ask before running any command that installs software or changes files outside this project.`;
