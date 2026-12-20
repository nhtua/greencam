//! `AppController` (M5 plan Task 6): the state machine that applies
//! [`crate::app::command::UiCommand`]s, emits [`crate::app::effect::AppEffect`]s,
//! rebuilds [`crate::app::view_model::UiViewModel`] behind `vm_revision`,
//! and owns Undo/Redo + Look lifecycle.
//!
//! Task 1 stub: intentionally empty (YAGNI).
