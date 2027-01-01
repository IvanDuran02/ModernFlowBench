//! The body approved for a synthetic Chat Completions call. No URLs, request
//! headers, credentials or provider options come from the worker.
use super::{Installed, Refusal, Result, Window, wire};
use crate::trial::{End, Ended, Locked, marked};
use modernflowbench_core::suite::{Id, Identity, import_json};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Serialize)]
pub(super) struct Policy {
    /// The provider's own spelling. Two models can have the same label.
    pub model: String,
    pub label: Id,
    pub effort: Option<Id>,
    pub context: u32,
    pub output: u32,
    pub max_tokens_field: &'static str,
    tools: Vec<&'static str>,
    pub header_timeout: bool,
    pub chunk_timeout: bool,
}

impl Policy {
    pub(super) fn new(identity: &Identity, model: &str, window: Window) -> Result<Self> {
        let label = super::model_id(model)?;
        if identity.model_id.as_ref() != Some(&label) {
            return Err(Refusal::Config("model name").into());
        }
        if window.output == 0 || !window.fits() {
            return Err(Refusal::Config("context or output tokens").into());
        }
        let Window { context, output } = window;
        // OpenCode ignores capitals as well when it chooses the tools.
        let family = model.to_ascii_lowercase();
        let mut tools = vec!["read", "glob", "grep", "shell", "opencode_worktree_remove"];
        if family.contains("gpt-") && !family.contains("oss") && !family.contains("gpt-4") {
            tools.push("patch");
        } else {
            tools.extend(["edit", "write"]);
        }
        Ok(Self {
            model: model.into(),
            label,
            effort: identity.effort.clone(),
            context,
            output,
            max_tokens_field: if family.contains("deepseek") {
                "max_tokens"
            } else {
                "max_completion_tokens"
            },
            tools,
            header_timeout: false,
            chunk_timeout: false,
        })
    }

    fn function<'a>(&self, value: &'a Value, declaration: bool) -> Option<&'a str> {
        let f = &value["function"];
        let name = f["name"].as_str()?;
        let valid = if declaration {
            exact(value, &["type", "function"])
                && (exact(f, &["name", "description", "parameters"])
                    || (f["strict"] == false
                        && exact(f, &["name", "description", "parameters", "strict"])))
                && f["description"].is_string()
                && f["parameters"].is_object()
        } else {
            exact(value, &["type", "function", "id"])
                && value["id"].is_string()
                && exact(f, &["name", "arguments"])
                && f["arguments"].is_string()
        };
        // A model can call a tool that does not exist. OpenCode answers that and
        // repeats the name. Only a declaration offers a tool.
        let known = if declaration {
            self.tools.contains(&name)
        } else {
            (1..=64).contains(&name.len())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        };
        (valid && value["type"] == "function" && known).then_some(name)
    }

    fn message(&self, message: &Value) -> bool {
        let text = message["content"].is_string();
        match message["role"].as_str() {
            Some("system" | "user") => text && exact(message, &["role", "content"]),
            Some("tool") => {
                text && exact(message, &["role", "content", "tool_call_id"])
                    && message["tool_call_id"].is_string()
            }
            Some("assistant") => {
                let mut keys = vec!["role", "content"];
                if let Some(reasoning) = message.get("reasoning_content") {
                    if !reasoning.is_string() {
                        return false;
                    }
                    keys.push("reasoning_content");
                }
                if let Some(calls) = message.get("tool_calls") {
                    keys.push("tool_calls");
                    if !calls.as_array().is_some_and(|list| {
                        !list.is_empty() && list.iter().all(|v| self.function(v, false).is_some())
                    }) {
                        return false;
                    }
                } else if !text {
                    return false;
                }
                exact(message, &keys) && (text || message["content"].is_null())
            }
            _ => false,
        }
    }

    /// With little room left, the program asks for a shorter answer, and for a
    /// summary of the conversation without tools. Both are sent like that.
    fn body(&self, input: &str) -> Option<String> {
        let mut body = import_json(input.as_bytes()).ok()?;
        let fields = body.as_object_mut()?;
        let messages = fields.remove("messages")?;
        let tools = fields.remove("tools");
        let output = fields.remove(self.max_tokens_field)?.as_u64()?;
        let mut controls = json!({"model":self.model,
            "stream":true,"stream_options":{"include_usage":true}});
        if let Some(effort) = &self.effort {
            controls["reasoning_effort"] = json!(effort);
        }
        if body != controls
            || !(1..=self.output.into()).contains(&output)
            || messages.as_array()?.is_empty()
            || !messages.as_array()?.iter().all(|v| self.message(v))
        {
            return None;
        }
        controls.as_object_mut()?.remove("stream_options");
        controls["stream"] = json!(false);
        controls[self.max_tokens_field] = json!(output);
        controls["messages"] = messages;
        if let Some(tools) = tools {
            let mut seen = BTreeSet::new();
            for tool in tools.as_array()? {
                if !seen.insert(self.function(tool, true)?) {
                    return None;
                }
            }
            controls["tools"] = tools;
        }
        Some(controls.to_string())
    }
}

fn exact(object: &Value, keys: &[&str]) -> bool {
    object
        .as_object()
        .is_some_and(|map| map.len() == keys.len() && keys.iter().all(|&k| map.contains_key(k)))
}

impl Installed {
    pub(in crate::trial) fn request(&self, plan: &Locked, input: &str) -> Ended<String> {
        let body = self
            .policy
            .body(input)
            .ok_or_else(|| (End::Refused, "unapproved model request".into()))?;
        if body.len() > wire::MAX_REQUEST {
            return Err(super::too_large());
        }
        if plan.leaks(body.as_bytes()) {
            return Err(marked("request"));
        }
        Ok(body)
    }
}
