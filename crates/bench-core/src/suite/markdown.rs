//! Markdown for agents can hold settings next to its text. Some of them start
//! programs, or select another model than the plan.

/// Front matter fields that only describe a text, say when it applies or name
/// tools that already exist. An unknown field could do anything.
const FIELDS: [&str; 29] = [
    "allowed-tools",
    "alwaysApply",
    "applyTo",
    "argument-hint",
    "arguments",
    "author",
    "category",
    "color",
    "compatibility",
    "date",
    "description",
    "disable-model-invocation",
    "disallowed-tools",
    "disallowedTools",
    "fileMatchPattern",
    "globs",
    "inclusion",
    "keep-coding-instructions",
    "license",
    "metadata",
    "name",
    "paths",
    "tags",
    "title",
    "tools",
    "trigger",
    "user-invocable",
    "version",
    "when_to_use",
];

/// Whether an agent that loads this file gets nothing but text. This reads
/// front matter line by line. Whatever it cannot follow counts as a setting.
pub(super) fn only_text(text: &str) -> bool {
    let text = text.trim_start_matches(blank);
    !runs_command(text) && describes(text)
}

/// Some programs also skip a byte order mark or a control character, wherever
/// it is.
fn blank(c: char) -> bool {
    c.is_whitespace() || c.is_control() || c == '\u{feff}'
}

/// Agents replace these with the output of the command before anyone reads the
/// file. Within a line, the short form means nothing in the middle of a word, as
/// in `println!`.
fn runs_command(text: &str) -> bool {
    let mut inline = text.match_indices("!`").map(|(at, _)| &text[..at]);
    inline.any(|before| before.chars().next_back().is_none_or(blank)) || text.contains("```!")
}

fn describes(text: &str) -> bool {
    // A language can follow, as in `---json`. Then it is no list of fields.
    if !text.starts_with("---") && !text.starts_with("+++") {
        return true;
    }
    let mut lines = text.lines();
    if lines.next() != Some("---") {
        return false;
    }
    let mut known = false;
    for line in lines {
        if line == "---" {
            return true;
        }
        // Other programs end a line at some of these, and find a field in the
        // rest of it.
        let ends = |c: char| c != '\t' && c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
        if line.contains(ends) {
            return false;
        }
        let item = line == "-" || line.starts_with("- ");
        let value = known && (item || line.starts_with([' ', '\t']));
        if value || line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let field = line.split_once(':');
        known = field.is_some_and(|(name, _)| FIELDS.contains(&name));
        if !known {
            return false;
        }
    }
    // Agents disagree about front matter without this end.
    false
}

#[test]
fn settings_are_told_apart_from_text() {
    for text in [
        "",
        "Plain text with `println!` and `a!`b.\n",
        "Wow! `This` is fine.\n\n```sh\necho hi!\n```\n",
        "# Title\n\n---\n\nhooks: only a word below a line\n",
        "---\nname:\trates\ndescription: Check prices.\n---\n\nText\n",
        "---\r\nname: rates\r\n---\r\nText\r\n",
        "\u{feff}---\ndescription: >\n  Several\n\n  lines\nglobs:\n- src/*.rs\n- tests/*.rs\n# Note\nmetadata:\n  hooks: inert here\n   \n---\nText\n",
        "---\n---\nhooks: below the end\n",
        "Text\u{2028}hooks: {}\n",
        "---\nallowed-tools: Bash(git status)\n---\n",
    ] {
        assert!(only_text(text), "{text}");
    }
    for text in [
        "---\nname: a\rhooks: {}\n---\n",
        "---\nname: a\u{85}hooks: {}\n---\n",
        "---\nname: a\u{2028}hooks: {}\n---\n",
        "---\nname: a\u{c}hooks: {}\n---\n",
        "---\nname: a\u{1e}hooks: {}\n---\n",
        "---\nname: a\u{2029}hooks: {}\n---\n",
        "---\nname: a\u{2028}\n---\n",
        "---\u{2028}\nname: a\n---\n",
        "---\nname: a\n-hooks: {}\n---\n",
        "---\nname: a\n...\nhooks: {}\n---\n",
        "---\nname: a\n--- \nhooks: {}\n---\n",
        "---yaml\nhooks: {}\n---\n",
        "---json\n{\"hooks\": {}}\n---\n",
        "+++\nhooks = 1\n+++\n",
        "---\nname: a\nhooks:\n  PreToolUse: []\n---\n",
        "\n\n---\nhooks: {}\n---\n",
        "\u{feff}---\nhooks: {}\n---\n",
        " \u{feff}---\nhooks: {}\n---\n",
        "\u{feff}\n\u{feff} ---\nhooks: {}\n---\n",
        "\u{1c}---\nhooks: {}\n---\n",
        "Today is\u{feff}!`date`.\n",
        "Today is\u{1}!`date`.\n",
        "Text\n\u{feff}```!\nnode --version\n```\n",
        "Text\r```!\rnode --version\r```\r",
        "Text\u{2028}```!\u{2028}node --version\u{2028}```\u{2028}",
        "- ```!\n  node --version\n  ```\n",
        "---\n\"hooks\": {}\n---\n",
        "---\n? hooks\n: {}\n---\n",
        "---\n{hooks: {}}\n---\n",
        "---\n  hooks: {}\n---\n",
        "---\n<<: *shared\n---\n",
        "---\nmcpServers: {}\n---\n",
        "---\nname: a\nmodel: other\n---\n",
        "---\nname: a\neffort: high\n---\n",
        "---\nHooks: {}\n---\n",
        "---\nname: a\nNo end\n",
        "---\nname: a\n",
        "!`date`",
        "Today is !`date`.\n",
        "- Status:\t!`git status`\n",
        "```!\nnode --version\n```\n",
        "Text\n  ```! \nnode --version\n  ```\n",
    ] {
        assert!(!only_text(text), "{text}");
    }
}
