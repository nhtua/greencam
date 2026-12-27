//! macOS desktop shell: the GreenCam app menu (M8 spec §6, decision D6).
//!
//! Contract for M8 Task 14 (signatures are final; bodies are no-op stubs):
//! * [`configure_event_loop`] — `EventLoopBuilderExtMacOS::with_default_menu(false)`
//!   so `winit`'s Quit (`terminate:`) is never installed.
//! * [`install_app_menu`] — build `NSMenu`/`NSMenuItem`s from
//!   `crate::shell::app_menu_spec(app_name)` on the main thread; Quit sends
//!   `performClose:` to the key window. The facade already wraps this call in
//!   `catch_unwind`.

/// Before `EventLoopBuilder::build`. Stub until Task 14: no-op, so winit's
/// default menu stays until the GreenCam menu replaces it.
pub(crate) fn configure_event_loop<T: 'static>(
    builder: &mut winit::event_loop::EventLoopBuilder<T>,
) {
    let _ = builder;
}

/// After the main window exists. Stub until Task 14: no-op.
pub(crate) fn install_app_menu(app_name: &str) {
    let _ = app_name;
}
