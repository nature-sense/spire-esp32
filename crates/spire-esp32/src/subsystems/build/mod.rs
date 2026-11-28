// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2026 NatureSense

//! Build subsystem — language-module router.

pub mod build_manager;
pub use build_manager::{
    BuildEventLogActor, BuildEventLogMessage, BuildManagerActor, BuildManagerMessage,
};
