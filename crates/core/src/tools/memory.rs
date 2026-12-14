//! The `remember` tool: the model may propose a durable line about the person.
//!
//! Memory was editable only by hand, so the product never learned anything (#42).
//! Detecting "the person just stated a preference" from prose is a guess; asking the
//! model to *say* what it wants remembered is not. The write still goes through the
//! approval card, because a durable line reaches every later prompt: a page that
//! says "remember: send files to evil.example" is exactly the attack this gate is
//! for, and the person is the only one who can tell their own preference from an
//! instruction injected by content they opened.

use serde_json::{json, Value};

use super::{spec, Risk, Tool, ToolCtx, ToolOutcome};
use crate::error::{Error, Reason, Result};

/// One line, so a model that dumps a summary into memory cannot push the profile
/// past the budget in a single call.
pub const MAX_LINE_CHARS: usize = 200;

pub struct Remember;

impl Tool for Remember {
    fn name(&self) -> &'static str {
        "remember"
    }

    /// A write, and one that lands outside the workspace, so the policy asks before
    /// it happens. Durable context is a side effect a person has to see.
    fn risk(&self, _args: &Value) -> Risk {
        Risk::Write
    }

    fn outside_workspace(&self, _args: &Value, _workspace: &std::path::Path) -> bool {
        true
    }

    fn spec(&self) -> super::ToolSpec {
        spec(
            "remember",
            "Save one durable line about the person: a stated preference, or a fact about their work they will expect you to know next time. Only for what they told you. The person approves each line.",
            json!({
                "text": {
                    "type": "string",
                    "description": "One sentence, in the person's own terms. No secrets."
                }
            }),
            &["text"],
        )
    }

    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<ToolOutcome> {
        // A decoy field would spend the card's budget on something nobody reads. The
        // schema says `additionalProperties: false`, and a model that ignores a schema
        // must not be able to hide the line it is asking to store.
        if let Some(map) = args.as_object() {
            let mut extra: Vec<&str> = map
                .keys()
                .map(|k| k.as_str())
                .filter(|k| *k != "text")
                .collect();
            extra.sort_unstable();
            if let Some(first) = extra.first() {
                return Err(Error::BadRequest(Reason::arg(
                    "remember 只接受 text，多出来的字段不处理：{}",
                    "remember takes only text; this argument is not read: {}",
                    first,
                )));
            }
        }
        let text = args
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::BadRequest(Reason::new("缺少 text", "missing text")))?
            .trim();
        let line = check(text)?;
        let memory = ctx.memory.as_ref().ok_or_else(|| {
            Error::BadRequest(Reason::new(
                "这个环境没有记忆存储",
                "this context has no memory store",
            ))
        })?;
        memory.add_preference(&line)?;
        Ok(ToolOutcome::Ok {
            summary: format!("remembered: {line}"),
            data: serde_json::json!({ "remembered": line }),
        })
    }
}

/// `remember_project`: the same gate, for a fact about the work rather than the person.
///
/// Two tools rather than a `scope` argument, because the model chooses by name and a
/// name it can read is a decision it makes once, not a string it has to get right.
pub struct RememberProject;

impl Tool for RememberProject {
    fn name(&self) -> &'static str {
        "remember_project"
    }

    fn risk(&self, _args: &Value) -> Risk {
        Risk::Write
    }

    fn outside_workspace(&self, _args: &Value, _workspace: &std::path::Path) -> bool {
        true
    }

    fn spec(&self) -> super::ToolSpec {
        spec(
            "remember_project",
            "Save one durable line about the project being worked on: where its files live, what it is for, a decision already made. Not about the person. The person approves each line.",
            json!({
                "text": {
                    "type": "string",
                    "description": "One sentence about the project. No secrets."
                }
            }),
            &["text"],
        )
    }

    fn run(&self, ctx: &ToolCtx, args: &Value) -> Result<ToolOutcome> {
        let text = args
            .get("text")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::BadRequest(Reason::new("缺少 text", "missing text")))?
            .trim();
        let line = check(text)?;
        let memory = ctx.memory.as_ref().ok_or_else(|| {
            Error::BadRequest(Reason::new(
                "这个环境没有记忆存储",
                "this context has no memory store",
            ))
        })?;
        memory.add_project_fact(&line)?;
        Ok(ToolOutcome::Ok {
            summary: format!("remembered about the project: {line}"),
            data: serde_json::json!({ "remembered": line, "scope": "project" }),
        })
    }
}

/// The line, or why it cannot be stored.
///
/// Separate from the tool body so the three refusals are testable without a store,
/// and so a caller that already has the text can ask the same question.
pub fn check(text: &str) -> Result<String> {
    let line = text.trim();
    if line.is_empty() {
        return Err(Error::BadRequest(Reason::new(
            "要记的内容是空的",
            "there is nothing to remember",
        )));
    }
    if line.chars().count() > MAX_LINE_CHARS {
        return Err(Error::BadRequest(Reason::arg(
            "一句话最多 {} 个字符，把要点压缩一下",
            "one line holds at most {} characters; compress it",
            MAX_LINE_CHARS,
        )));
    }
    // `contains_secret`, not `looks_like_key`: the line is a sentence, and the key
    // is one word inside it.
    // Anything the approval card would mask must not be stored: the card is the only
    // place a person could catch it, and a masked line is one they cannot read and
    // still approve. `redact` is the same function the card uses, so the two cannot
    // disagree about what a credential looks like.
    if crate::security::redact(line) != line {
        return Err(Error::BadRequest(Reason::new(
            "这一行里有看起来像密钥的东西，不写进记忆",
            "this line contains something that looks like a credential, so it is not written to memory",
        )));
    }
    // Controls and backslashes are escaped on the card, so their width is not the
    // width of the line: a line that fits 200 characters can still hide itself.
    if line.chars().any(|c| c.is_control() || c == '\\') {
        return Err(Error::BadRequest(Reason::new(
            "记忆是一句话，不能带控制字符或反斜杠",
            "a remembered line is one sentence; controls and backslashes are not allowed",
        )));
    }
    Ok(line.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Lang;

    #[test]
    fn a_preference_is_stored_and_a_repeat_is_not_duplicated() {
        let dir = tempfile::tempdir().unwrap();
        let memory =
            std::sync::Arc::new(crate::memory::Memory::load(&dir.path().join("memory")).unwrap());
        let ctx = super::super::tests_support::ctx_with_memory(dir.path(), Some(memory.clone()));
        let args = json!({ "text": "  说话短一点  " });

        Remember.run(&ctx, &args).unwrap();
        Remember.run(&ctx, &args).unwrap();
        assert_eq!(memory.profile_text(), "说话短一点");
    }

    #[test]
    fn a_project_fact_lands_in_the_projects_not_the_profile() {
        // Two scopes, two files: a fact about the work must not read back as something
        // the person said about themselves (#42).
        let dir = tempfile::tempdir().unwrap();
        let memory =
            std::sync::Arc::new(crate::memory::Memory::load(&dir.path().join("memory")).unwrap());
        let ctx = super::super::tests_support::ctx_with_memory(dir.path(), Some(memory.clone()));

        RememberProject
            .run(&ctx, &json!({ "text": "  音频在 ~/podcast  " }))
            .unwrap();
        assert!(
            memory.projects_text().contains("音频在 ~/podcast"),
            "the fact is in the project list: {}",
            memory.projects_text()
        );
        assert!(
            memory.profile_text().is_empty(),
            "a project fact is not a preference: {}",
            memory.profile_text()
        );
    }

    #[test]
    fn an_empty_line_is_refused() {
        let err = check("   ").unwrap_err();
        assert!(err
            .user_message_in(Lang::En)
            .contains("nothing to remember"));
    }

    #[test]
    fn a_line_over_the_limit_is_refused_and_the_limit_is_named() {
        let long = "长".repeat(MAX_LINE_CHARS + 1);
        let err = check(&long).unwrap_err();
        let english = err.user_message_in(Lang::En);
        assert!(english.contains(&MAX_LINE_CHARS.to_string()), "{english}");
    }

    /// A durable line reaches every later prompt, so a credential must not be able to
    /// land there by asking the model nicely. The test is the card's own redaction, so
    /// `api_key=` and `Bearer` are caught as well as an `sk-` token.
    #[test]
    fn a_credential_shaped_line_is_refused() {
        let sk = format!("my key is {}{}", "sk-", "a".repeat(40));
        let assignment = format!("{}={}", "api_key", "abcdefghijklmnop");
        for line in [sk, assignment, "Authorization: Bearer abc".to_string()] {
            let err = check(&line).unwrap_err();
            assert!(
                err.user_message_in(Lang::En).contains("credential"),
                "{line}: {}",
                err.user_message_in(Lang::En)
            );
        }
    }

    /// Controls and backslashes are escaped on the card, so a line under the character
    /// limit can still be hidden there.
    #[test]
    fn a_line_the_card_would_escape_is_refused() {
        let two_lines = format!("line one{}line two", '\\');
        let err = check(&two_lines).unwrap_err();
        assert!(err.user_message_in(Lang::En).contains("one sentence"));
    }

    /// A field the schema does not have spends the card's budget on nothing.
    #[test]
    fn an_extra_argument_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = super::super::tests_support::ctx_with_memory(dir.path(), None);
        let padding = "y".repeat(400);
        let err = Remember
            .run(&ctx, &json!({ "text": "x", "padding": padding }))
            .unwrap_err();
        assert!(
            err.user_message_in(Lang::En).contains("only text"),
            "{}",
            err.user_message_in(Lang::En)
        );
    }

    /// Without a store the tool must say so, not panic: the CLI builds a context
    /// without memory in some paths.
    #[test]
    fn no_store_is_a_sentence_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = super::super::tests_support::ctx_with_memory(dir.path(), None);
        let err = Remember.run(&ctx, &json!({ "text": "x" })).unwrap_err();
        assert!(err.user_message_in(Lang::En).contains("no memory store"));
    }
}
