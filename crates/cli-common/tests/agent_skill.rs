//! The agent skill (`skills/es-runtime/SKILL.md`) and the landing page's
//! copy-prompt text (`website/src/agentPrompt.js`) send coding agents to site
//! pages and tell them which flags to use. An agent follows them literally, so a
//! renamed page or flag must fail here rather than mislead it.

use std::path::{Path, PathBuf};

use es_runtime_common::Capability;

const SITE: &str = "https://esrun.opentechf.org";
const SKILL: &str = "skills/es-runtime/SKILL.md";
const PROMPT: &str = "website/src/agentPrompt.js";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(file: &str) -> String {
    std::fs::read_to_string(repo().join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

/// The site paths a text links to, with `${SITE}` written out.
fn site_paths(text: &str) -> Vec<String> {
    let text = text.replace("${SITE}", SITE);
    text.match_indices(SITE)
        .map(|(at, _)| {
            text[at + SITE.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || "/-_.".contains(*c))
                .collect::<String>()
                .trim_end_matches('.')
                .to_string()
        })
        .collect()
}

/// Whether the built site serves `path`: a page under `website/app`, a file the
/// docs build writes, or the skill the build copies in.
fn served(path: &str) -> bool {
    match path {
        "/llms.txt" | "/llms-full.txt" => true,
        "/skills/es-runtime/SKILL.md" => repo().join(SKILL).is_file(),
        _ => {
            let dir = repo().join("website/app").join(path.trim_matches('/'));
            ["page.mdx", "page.jsx"]
                .iter()
                .any(|f| dir.join(f).is_file())
        }
    }
}

#[test]
fn every_link_reaches_a_page_the_site_serves() {
    let mut broken = Vec::new();
    for file in [SKILL, PROMPT] {
        let paths = site_paths(&read(file));
        assert!(!paths.is_empty(), "{file} links to no site page");
        for path in paths {
            if !served(&path) {
                broken.push(format!("{file}: {SITE}{path}"));
            }
        }
    }
    assert!(
        broken.is_empty(),
        "links to pages the site does not serve:\n{}",
        broken.join("\n")
    );
}

#[test]
fn every_permission_flag_named_exists() {
    let names: Vec<&str> = Capability::HOST_FACING
        .into_iter()
        .filter_map(Capability::flag_name)
        .collect();
    let text = read(SKILL);
    let mut unknown = Vec::new();
    for (at, _) in text.match_indices("--allow-") {
        let name: String = text[at + "--allow-".len()..]
            .chars()
            .take_while(|c| c.is_ascii_lowercase() || *c == '-')
            .collect();
        if name != "all" && !names.contains(&name.as_str()) {
            unknown.push(format!("--allow-{name}"));
        }
    }
    assert!(
        unknown.is_empty(),
        "{SKILL} names flags that do not exist: {unknown:?}"
    );
}

#[test]
fn the_skill_has_the_frontmatter_agents_read() {
    let text = read(SKILL);
    let front = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map(|(front, _)| front)
        .expect("SKILL.md starts with a --- frontmatter block");
    assert!(
        front.lines().any(|l| l == "name: es-runtime"),
        "name must match the folder"
    );
    assert!(
        front.lines().any(|l| l.starts_with("description: ")),
        "description is required"
    );
}

#[test]
fn the_prompt_never_installs_unasked() {
    let prompt = read(PROMPT);
    assert!(
        !prompt.contains("| bash") && !prompt.contains("| sh"),
        "no pipe-to-shell installs"
    );
    assert!(
        prompt.contains("Ask before running"),
        "the prompt asks before installing"
    );
}
