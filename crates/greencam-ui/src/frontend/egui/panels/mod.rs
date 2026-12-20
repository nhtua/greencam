//! Egui panel modules (M5 plan Tasks 9 & 10).
//!
//! Append-only coordination: parallel workers add their own `pub mod` lines
//! at the END of this file; never restructure existing lines.

// M5 Task 10: Layers & Look Rail, Dynamic Inspector, Diagnostics Drawer.
pub mod diagnostics;
pub mod inspector;
pub mod layer_stack;

#[cfg(test)]
mod tests;
