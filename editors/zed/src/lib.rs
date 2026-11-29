//! TypeRule for Zed: the language server is `typerule lsp`, from the `typerule` binary on
//! the PATH (https://typerule.com/guide/installation).

use zed_extension_api::{self as zed, LanguageServerId, Result};

struct TypeRule;

impl zed::Extension for TypeRule {
    fn new() -> Self {
        TypeRule
    }

    fn language_server_command(
        &mut self,
        _id: &LanguageServerId,
        worktree: &zed::Worktree,
    ) -> Result<zed::Command> {
        let command = worktree.which("typerule").ok_or_else(|| {
            "the typerule binary is not on the PATH: install it from \
             https://typerule.com/guide/installation"
                .to_string()
        })?;
        Ok(zed::Command {
            command,
            args: vec!["lsp".into()],
            env: Default::default(),
        })
    }
}

zed::register_extension!(TypeRule);
