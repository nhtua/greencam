//! Shared user-space Python tooling (M8 spec §4.1, §7.3): the onnxsim venv
//! directory, `import` probes, and venv bootstrap used by the Dependencies
//! Installer on every OS.
//!
//! Empty until M8 Task 15 moves the code here from `linux/setup_helper.rs`
//! (`onnxsim_venv_dir`, `python_imports_ok`, `python_tools_ready`,
//! `bootstrap_python_tools`). No `target_os` cfg belongs in this module.
