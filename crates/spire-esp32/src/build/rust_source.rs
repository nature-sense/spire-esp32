// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Rust source module — `tree-sitter-rust` ASTs for `.rs`, and nothing else.
//!
//! Rust builds are Cargo's, and this crate does not own Cargo. The module exists
//! so the `rs` extension has an owner in the BuildManager's AST-parsing router:
//! before it, `.rs` had no parser at all, so `parse_and_store` refused the files
//! of the very workspace it runs in. Every build/test/lint/format question is
//! answered "not supported", and the capability declares it, so the manager
//! refuses those calls before routing here.

use async_trait::async_trait;

use super::ast_parse;
use super::{BuildModuleMessage, ModuleCapability};
use crate::Actor;

/// Static Rust source module: parsing only.
pub struct RustSourceModule;

impl RustSourceModule {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RustSourceModule {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Actor for RustSourceModule {
    type Message = BuildModuleMessage;

    async fn handle(&mut self, msg: Self::Message) {
        match msg {
            BuildModuleMessage::DescribeCapabilities { reply_to } => {
                let _ = reply_to.send(ModuleCapability {
                    name: "rust_source".to_string(),
                    // No config file: `Cargo.toml` belongs to the Cargo module of
                    // whichever composition root owns builds. Claiming it here
                    // would take analysis away from a module that implements it.
                    config_files: Vec::new(),
                    build_system: "Cargo".to_string(),
                    language: "Rust".to_string(),
                    source_extensions: vec!["rs".to_string()],
                    supports_clean: false,
                    supports_lint: false,
                    supports_format: false,
                    supports_fix: false,
                    supports_flash: false,
                    mcp_servers: vec![],
                });
            }

            BuildModuleMessage::ParseSourceFile {
                file_path,
                reply_to,
            } => {
                let _ = reply_to.send(ast_parse::parse_rust_file(&file_path));
            }

            // The manager gates these on the capability above; answering keeps a
            // mis-routed call from becoming a lost channel.
            BuildModuleMessage::Analyze { reply_to, .. } => {
                let _ = reply_to.send(Err(
                    "analyze not supported for the rust source module".to_string()
                ));
            }
            BuildModuleMessage::Build { reply_to, .. } => {
                let _ = reply_to.send(Err(
                    "build not supported for the rust source module".to_string()
                ));
            }
            BuildModuleMessage::BuildStreaming { reply_to, .. } => {
                let _ = reply_to.send(Err(
                    "build not supported for the rust source module".to_string()
                ));
            }
            BuildModuleMessage::Test { reply_to, .. } => {
                let _ = reply_to.send(Err(
                    "test not supported for the rust source module".to_string()
                ));
            }
            BuildModuleMessage::Clean { reply_to, .. } => {
                let _ = reply_to.send(Err(
                    "clean not supported for the rust source module".to_string()
                ));
            }
            BuildModuleMessage::Lint { reply_to, .. }
            | BuildModuleMessage::LintStreaming { reply_to, .. } => {
                let _ = reply_to.send(Err(
                    "lint not supported for the rust source module".to_string()
                ));
            }
            BuildModuleMessage::Format { reply_to, .. } => {
                let _ = reply_to.send(Err(
                    "format not supported for the rust source module".to_string()
                ));
            }
            BuildModuleMessage::Fix { reply_to, .. }
            | BuildModuleMessage::FixStreaming { reply_to, .. } => {
                let _ = reply_to.send(Err(
                    "fix not supported for the rust source module".to_string()
                ));
            }
            BuildModuleMessage::Flash { reply_to, .. } => {
                let _ = reply_to.send(Err(
                    "flash not supported for the rust source module".to_string()
                ));
            }
            BuildModuleMessage::ScaffoldBuildConfig { reply_to, .. } => {
                let _ = reply_to.send(Err(
                    "scaffold not supported for the rust source module".to_string()
                ));
            }
            BuildModuleMessage::CallTool { reply_to, .. } => {
                let _ = reply_to.send(serde_json::json!({
                    "error": "rust source module CallTool not wired"
                }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    async fn capabilities() -> ModuleCapability {
        let (tx, rx) = oneshot::channel();
        RustSourceModule::new()
            .handle(BuildModuleMessage::DescribeCapabilities { reply_to: tx })
            .await;
        rx.await.unwrap()
    }

    /// The extension is why this module exists: without an owner for `rs`,
    /// `parse_and_store` answers "No parser registered for .rs".
    #[tokio::test]
    async fn declares_rs_and_claims_no_config_file() {
        let cap = capabilities().await;
        assert_eq!(cap.source_extensions, vec!["rs".to_string()]);
        assert!(cap.config_files.is_empty());
        assert!(!cap.supports_clean);
        assert!(!cap.supports_lint);
        assert!(!cap.supports_format);
        assert!(!cap.supports_fix);
        assert!(!cap.supports_flash);
    }

    /// A build routed here by mistake answers with an error instead of dropping
    /// the reply channel.
    #[tokio::test]
    async fn build_is_refused_not_dropped() {
        let (tx, rx) = oneshot::channel();
        RustSourceModule::new()
            .handle(BuildModuleMessage::Build {
                path: ".".into(),
                metadata: Default::default(),
                opts: Default::default(),
                build_spec: None,
                reply_to: tx,
            })
            .await;
        let result = rx.await.unwrap();
        assert!(result.unwrap_err().contains("not supported"));
    }

    /// Parsing is the whole job: a `.rs` file comes back as a Rust AST, not as
    /// an error for having no owner.
    #[tokio::test]
    async fn parses_rs_into_rust_nodes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lib.rs");
        std::fs::write(&file, "pub fn greet() -> u8 {\n    0\n}\n").unwrap();

        let (tx, rx) = oneshot::channel();
        RustSourceModule::new()
            .handle(BuildModuleMessage::ParseSourceFile {
                file_path: file.clone(),
                reply_to: tx,
            })
            .await;
        let result = rx.await.unwrap().expect("parsed");
        assert_eq!(result.language, "Rust");
        assert_eq!(result.file_path, file.to_string_lossy());
        assert_eq!(result.nodes.len(), 1, "{:?}", result.nodes);
        let greet = &result.nodes[0];
        assert_eq!(greet.name.as_deref(), Some("greet"));
        assert_eq!(greet.kind.as_deref(), Some("function"));
        assert_eq!(greet.return_type.as_deref(), Some("u8"));
        assert!(greet.is_public);
    }
}
