//! Background `InferenceEngine` worker thread (`AM-28`, `AM-29`, `AM-31`).
//!
//! Parks via `Condvar` at **0.0 ms CPU** whenever `active_capabilities == 0`. Reloads strictly
//! when [`ModelReloadKey`] changes (never on `MatteEdge` adjustments). Recovers from mid-run
//! `PipelineError::ModelRunFailed` by keeping the last good `MatteChannelFrame` untouched and
//! falling back to CPU EP.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use greencam_core::{
    CapabilityId, EpName, ModelInputFrame, ModelInputPreset, PipelineError, TripleConsumer,
};

use crate::adapters::{create_matting_adapter, ModelConfig};
use crate::channel::{capability_mask_contains, AiChannelProducers};
use crate::ep::{init_environment, is_cpu_ep, EpChainConfig};
use crate::scheduler::{CapabilityRunner, CapabilityScheduler, MattingRunner};

/// Complete reload identity for an AI model session.
///
/// Intentionally excludes `MatteEdge` (`feather_px` / `threshold`) so edge adjustments never
/// trigger an ONNX session reload (`AM-31`).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct ModelReloadKey {
    pub model_id: String,
    pub user_path: Option<PathBuf>,
    pub input_preset: ModelInputPreset,
    pub cpu_only: bool,
}

enum EngineCmd {
    UpdateActiveCapabilities(u32),
    SetModel(ModelReloadKey),
    RetryModel,
    ResetState,
    UnloadModel {
        model_id: String,
        ack: mpsc::SyncSender<()>,
    },
    InstallRunner(Box<dyn CapabilityRunner>),
    Shutdown,
}

#[derive(Default)]
struct WakeState {
    frame_seq: u64,
    cmd_seq: u64,
    shutdown: bool,
}

/// Handle to the dedicated background `"greencam-ai"` inference worker thread.
pub struct InferenceEngine {
    cmd_tx: mpsc::Sender<EngineCmd>,
    wake: Arc<(Mutex<WakeState>, Condvar)>,
    active_caps: Arc<AtomicU32>,
    reload_count: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl InferenceEngine {
    /// Spawns the `"greencam-ai"` worker thread reading `input_rx` and publishing to `producers`.
    pub fn spawn(
        input_rx: TripleConsumer<ModelInputFrame>,
        producers: AiChannelProducers,
        models_dir: PathBuf,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let wake = Arc::new((Mutex::new(WakeState::default()), Condvar::new()));
        let active_caps = Arc::new(AtomicU32::new(0));
        let reload_count = Arc::new(AtomicU64::new(0));

        let worker_wake = Arc::clone(&wake);
        let worker_caps = Arc::clone(&active_caps);
        let worker_reloads = Arc::clone(&reload_count);

        let thread = thread::Builder::new()
            .name("greencam-ai".to_owned())
            .spawn(move || {
                worker_loop(
                    input_rx,
                    cmd_rx,
                    producers,
                    models_dir,
                    worker_wake,
                    worker_caps,
                    worker_reloads,
                );
            })
            .expect("failed to spawn greencam-ai worker thread");

        Self {
            cmd_tx,
            wake,
            active_caps,
            reload_count,
            thread: Some(thread),
        }
    }

    /// Updates the active capability bitmask. Setting `0` parks the worker thread at `0.0 ms`.
    pub fn update_active_capabilities(&self, mask: u32) {
        self.active_caps.store(mask, Ordering::Release);
        let _ = self.cmd_tx.send(EngineCmd::UpdateActiveCapabilities(mask));
        self.bump_cmd_and_notify();
    }

    /// Wakes the worker thread when a new `ModelInputFrame` is available.
    /// Does not wake when `active_capabilities == 0`.
    pub fn notify_input_ready(&self) {
        if self.active_caps.load(Ordering::Acquire) == 0 {
            return;
        }
        let (lock, cvar) = &*self.wake;
        if let Ok(mut state) = lock.lock() {
            state.frame_seq = state.frame_seq.wrapping_add(1);
            cvar.notify_one();
        }
    }

    /// Requests a model load/reload. Identical [`ModelReloadKey`] values are deduplicated
    /// on the worker thread and perform zero reloads.
    pub fn set_model(&self, key: ModelReloadKey) {
        let _ = self.cmd_tx.send(EngineCmd::SetModel(key));
        self.bump_cmd_and_notify();
    }

    /// Clears the deduplicated reload key and retries loading the most recent model.
    /// Useful after the user installs `libonnxruntime.so` or fixes a missing file at runtime.
    pub fn retry_model(&self) {
        let _ = self.cmd_tx.send(EngineCmd::RetryModel);
        self.bump_cmd_and_notify();
    }

    /// Signals every active runner to reset temporal/recurrent state (`reset_state()`).
    pub fn reset_state(&self) {
        let _ = self.cmd_tx.send(EngineCmd::ResetState);
        self.bump_cmd_and_notify();
    }

    /// Installs a custom/mock [`CapabilityRunner`] on the worker thread (used by tests & M7+).
    pub fn install_runner(&self, runner: Box<dyn CapabilityRunner>) {
        let _ = self.cmd_tx.send(EngineCmd::InstallRunner(runner));
        self.bump_cmd_and_notify();
    }

    /// Drains and drops the active runner for `model_id`, blocking until the worker acknowledges.
    pub fn unload_model(&self, model_id: impl Into<String>) {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        let _ = self.cmd_tx.send(EngineCmd::UnloadModel {
            model_id: model_id.into(),
            ack: ack_tx,
        });
        self.bump_cmd_and_notify();
        let _ = ack_rx.recv();
    }

    /// Returns the current active capability bitmask.
    pub fn active_capabilities(&self) -> u32 {
        self.active_caps.load(Ordering::Acquire)
    }

    /// Returns how many distinct model loads/reloads have been triggered.
    pub fn reload_count(&self) -> u64 {
        self.reload_count.load(Ordering::Acquire)
    }

    /// Stops and joins the worker thread cleanly.
    pub fn shutdown(mut self) {
        self.stop_and_join();
    }

    fn bump_cmd_and_notify(&self) {
        let (lock, cvar) = &*self.wake;
        if let Ok(mut state) = lock.lock() {
            state.cmd_seq = state.cmd_seq.wrapping_add(1);
            cvar.notify_one();
        }
    }

    fn stop_and_join(&mut self) {
        let _ = self.cmd_tx.send(EngineCmd::Shutdown);
        let (lock, cvar) = &*self.wake;
        if let Ok(mut state) = lock.lock() {
            state.shutdown = true;
            state.cmd_seq = state.cmd_seq.wrapping_add(1);
            cvar.notify_one();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for InferenceEngine {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

struct WorkerTelemetry {
    active_ep: EpName,
    gpu_provider_available: bool,
    cpu_ep_clamped: bool,
    active_capabilities: u32,
    active_model_id: String,
    active_model_input_size: Option<(u32, u32)>,
    model_loading: bool,
    warmup_ms: Option<f32>,
    mask_seq_lag: u64,
    decoupled_30hz: bool,
    last_error: Option<String>,
    infer_count: u64,
    last_inference_ns: u64,
}

impl Default for WorkerTelemetry {
    fn default() -> Self {
        Self {
            active_ep: EpName::Cpu,
            gpu_provider_available: false,
            cpu_ep_clamped: false,
            active_capabilities: 0,
            active_model_id: String::new(),
            active_model_input_size: None,
            model_loading: false,
            warmup_ms: None,
            mask_seq_lag: 0,
            decoupled_30hz: false,
            last_error: None,
            infer_count: 0,
            last_inference_ns: 0,
        }
    }
}

impl WorkerTelemetry {
    fn publish(&self, producers: &mut AiChannelProducers) {
        producers.telemetry.write_with(|snap| {
            snap.active_ep = self.active_ep;
            snap.gpu_provider_available = self.gpu_provider_available;
            snap.cpu_ep_clamped = self.cpu_ep_clamped;
            snap.active_capabilities = self.active_capabilities;
            snap.active_model_id.clone_from(&self.active_model_id);
            snap.active_model_input_size = self.active_model_input_size;
            snap.model_loading = self.model_loading;
            snap.warmup_ms = self.warmup_ms;
            snap.mask_seq_lag = self.mask_seq_lag;
            snap.decoupled_30hz = self.decoupled_30hz;
            snap.last_error.clone_from(&self.last_error);
            snap.infer_count = self.infer_count;
            snap.last_inference_ns = self.last_inference_ns;
        });
        producers.telemetry.publish();
    }
}

fn resolve_model_path(models_dir: &std::path::Path, key: &ModelReloadKey) -> PathBuf {
    if let Some(user_path) = &key.user_path {
        user_path.clone()
    } else {
        models_dir.join(format!("{}.onnx", key.model_id))
    }
}

fn try_load_matting(
    models_dir: &std::path::Path,
    key: &ModelReloadKey,
) -> Result<(Box<dyn CapabilityRunner>, EpName), PipelineError> {
    let model_path = resolve_model_path(models_dir, key);
    if !model_path.exists() {
        if key.user_path.is_none() {
            return Err(PipelineError::ModelLoadFailed(std::borrow::Cow::Borrowed(
                greencam_core::NO_MODEL_INSTALLED,
            )));
        }
        return Err(PipelineError::ModelLoadFailed(std::borrow::Cow::Owned(
            format!(
                "model file not found: {} — download or import it in AI Models",
                model_path.display()
            ),
        )));
    }
    let env = init_environment()?;
    let ep_config = if key.cpu_only {
        EpChainConfig::cpu_fallback()
    } else {
        EpChainConfig::for_model_path(&key.model_id, &model_path)
    };
    let model_cfg = ModelConfig {
        model_id: key.model_id.clone(),
        model_path,
        input_preset: key.input_preset,
        ep_config,
    };
    let adapter = create_matting_adapter(&env, &model_cfg)?;
    let active_ep = adapter.active_ep();
    let max_bytes = key.input_preset.side_px() as usize * key.input_preset.side_px() as usize * 4;
    let runner = MattingRunner::new(adapter, active_ep, max_bytes);
    Ok((Box::new(runner), active_ep))
}

fn worker_loop(
    mut input_rx: TripleConsumer<ModelInputFrame>,
    cmd_rx: mpsc::Receiver<EngineCmd>,
    mut producers: AiChannelProducers,
    models_dir: PathBuf,
    wake: Arc<(Mutex<WakeState>, Condvar)>,
    active_caps: Arc<AtomicU32>,
    reload_count: Arc<AtomicU64>,
) {
    let mut scheduler = CapabilityScheduler::new();
    let mut current_key: Option<ModelReloadKey> = None;
    let mut telemetry = WorkerTelemetry::default();
    let mut seen_frame_seq = 0u64;
    let mut seen_cmd_seq = 0u64;
    let mut logged_first_frame = false;
    let mut logged_missing_runner = false;
    let mut logged_first_ok = false;

    // Probe available execution providers on startup without panicking so the
    // UI immediately sees GPU availability (or the missing ONNX Runtime error).
    match init_environment() {
        Ok(_) => {
            let report = crate::ep::EpAvailabilityReport::probe();
            let best = report.first_available(false);
            greencam_core::gc_info!(
                greencam_core::LogChannel::Ai,
                "worker started, best EP: {best}"
            );
            telemetry.active_ep = best;
            telemetry.gpu_provider_available = !is_cpu_ep(best);
            telemetry.cpu_ep_clamped = is_cpu_ep(best);
            telemetry.last_error = None;
        }
        Err(err) => {
            greencam_core::gc_error!(
                greencam_core::LogChannel::Ai,
                "worker started, ORT init failed: {err}"
            );
            telemetry.last_error = Some(err.to_string());
        }
    }
    telemetry.publish(&mut producers);

    loop {
        let mut shutdown = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                EngineCmd::UpdateActiveCapabilities(mask) => {
                    if telemetry.active_capabilities != mask {
                        greencam_core::gc_debug!(
                            greencam_core::LogChannel::Ai,
                            "active_capabilities=0x{mask:x}"
                        );
                    }
                    telemetry.active_capabilities = mask;
                    telemetry.publish(&mut producers);
                }
                EngineCmd::SetModel(key) => {
                    if key.model_id.is_empty() {
                        let _ = scheduler.remove_runner(CapabilityId::Matting);
                        current_key = None;
                        telemetry.active_model_id.clear();
                        telemetry.active_model_input_size = None;
                        telemetry.model_loading = false;
                        telemetry.last_error = None;
                        telemetry.publish(&mut producers);
                        continue;
                    }
                    if current_key.as_ref() == Some(&key) {
                        continue;
                    }
                    reload_count.fetch_add(1, Ordering::AcqRel);
                    telemetry.active_model_id.clone_from(&key.model_id);
                    telemetry.active_model_input_size = None;
                    telemetry.model_loading = true;
                    telemetry.last_error = None;
                    telemetry.publish(&mut producers);
                    greencam_core::gc_info!(
                        greencam_core::LogChannel::Ai,
                        "loading model '{}' ({:?}, cpu_only={}) from {:?}",
                        key.model_id,
                        key.input_preset,
                        key.cpu_only,
                        resolve_model_path(&models_dir, &key)
                    );
                    let load_res = try_load_matting(&models_dir, &key);
                    telemetry.model_loading = false;
                    match load_res {
                        Ok((runner, ep)) => {
                            let native = runner.input_size();
                            if let Some((w, h)) = native {
                                greencam_core::gc_info!(
                                    greencam_core::LogChannel::Ai,
                                    "loaded model '{}' ({:?}, native {w}x{h}) on {ep}",
                                    key.model_id,
                                    key.input_preset
                                );
                            } else {
                                greencam_core::gc_info!(
                                    greencam_core::LogChannel::Ai,
                                    "loaded model '{}' ({:?}) on {ep}",
                                    key.model_id,
                                    key.input_preset
                                );
                            }
                            scheduler.install_runner(runner);
                            telemetry.active_ep = ep;
                            telemetry.active_model_input_size = native;
                            telemetry.gpu_provider_available = !is_cpu_ep(ep);
                            telemetry.cpu_ep_clamped = is_cpu_ep(ep);
                            telemetry.last_error = None;
                            current_key = Some(key);
                            logged_missing_runner = false;
                            logged_first_ok = false;
                        }
                        Err(err) => {
                            greencam_core::gc_error!(
                                greencam_core::LogChannel::Ai,
                                "failed to load model '{}' ({:?}): {err}",
                                key.model_id,
                                key.input_preset
                            );
                            telemetry.last_error = Some(err.to_string());
                            current_key = Some(key);
                        }
                    }
                    telemetry.publish(&mut producers);
                }
                EngineCmd::RetryModel => {
                    if init_environment().is_ok() {
                        let report = crate::ep::EpAvailabilityReport::probe();
                        let best = report.first_available(false);
                        telemetry.active_ep = best;
                        telemetry.gpu_provider_available = !is_cpu_ep(best);
                        telemetry.cpu_ep_clamped = is_cpu_ep(best);
                    }
                    if let Some(key) = current_key.take() {
                        let mut retry_key = key;
                        if telemetry.gpu_provider_available {
                            retry_key.cpu_only = false;
                        }
                        reload_count.fetch_add(1, Ordering::AcqRel);
                        telemetry.active_model_id.clone_from(&retry_key.model_id);
                        telemetry.model_loading = true;
                        telemetry.last_error = None;
                        telemetry.publish(&mut producers);
                        let load_res = try_load_matting(&models_dir, &retry_key);
                        telemetry.model_loading = false;
                        match load_res {
                            Ok((runner, ep)) => {
                                telemetry.active_model_input_size = runner.input_size();
                                scheduler.install_runner(runner);
                                telemetry.active_ep = ep;
                                telemetry.gpu_provider_available = !is_cpu_ep(ep);
                                telemetry.cpu_ep_clamped = is_cpu_ep(ep);
                                telemetry.last_error = None;
                            }
                            Err(err) => {
                                telemetry.active_model_input_size = None;
                                telemetry.last_error = Some(err.to_string());
                            }
                        }
                        current_key = Some(retry_key);
                    }
                    telemetry.publish(&mut producers);
                }
                EngineCmd::ResetState => {
                    scheduler.reset_all();
                }
                EngineCmd::UnloadModel { model_id, ack } => {
                    if current_key
                        .as_ref()
                        .is_some_and(|key| key.model_id == model_id)
                        || telemetry.active_model_id == model_id
                    {
                        let _ = scheduler.remove_runner(CapabilityId::Matting);
                        current_key = None;
                        telemetry.active_model_id.clear();
                        telemetry.active_model_input_size = None;
                        telemetry.model_loading = false;
                        telemetry.publish(&mut producers);
                    }
                    let _ = ack.send(());
                }
                EngineCmd::InstallRunner(runner) => {
                    let ep = runner.active_ep();
                    let cap = runner.capability();
                    let native = runner.input_size();
                    scheduler.install_runner(runner);
                    if cap == CapabilityId::Matting {
                        telemetry.active_ep = ep;
                        telemetry.active_model_input_size = native;
                        telemetry.gpu_provider_available = !is_cpu_ep(ep);
                        telemetry.cpu_ep_clamped = is_cpu_ep(ep);
                        telemetry.last_error = None;
                    }
                    telemetry.publish(&mut producers);
                }
                EngineCmd::Shutdown => {
                    shutdown = true;
                    break;
                }
            }
        }

        if shutdown {
            break;
        }

        let mask = active_caps.load(Ordering::Acquire);
        if mask != 0 {
            let now = Instant::now();
            let mut failed_ep: Option<EpName> = None;
            let mut last_ok_cap: Option<CapabilityId> = None;
            let processed = input_rx.try_read_with(|frame| {
                if !logged_first_frame {
                    logged_first_frame = true;
                    greencam_core::gc_debug!(
                        greencam_core::LogChannel::Ai,
                        "first input frame received: {}x{} seq={} ({} bytes)",
                        frame.width,
                        frame.height,
                        frame.seq.raw(),
                        frame.rgb8.len()
                    );
                }
                if capability_mask_contains(mask, CapabilityId::Matting)
                    && scheduler.runner(CapabilityId::Matting).is_none()
                    && !logged_missing_runner
                {
                    logged_missing_runner = true;
                    greencam_core::gc_info!(
                        greencam_core::LogChannel::Ai,
                        "matting active (0x{mask:x}) and frame arrived, but no matting runner is installed (model='{}')",
                        telemetry.active_model_id
                    );
                }
                scheduler.run_active_with(mask, frame, &mut producers, now, |cap, res| match res {
                    Ok(sample) => {
                        if sample.is_warmup {
                            telemetry.warmup_ms = Some(sample.inference_ns as f32 / 1_000_000.0);
                        }
                        if !logged_first_ok {
                            logged_first_ok = true;
                            greencam_core::gc_debug!(
                                greencam_core::LogChannel::Ai,
                                "first inference ok ({cap:?}) on {}: {:.1} ms (warmup={})",
                                sample.ep,
                                sample.inference_ns as f64 / 1_000_000.0,
                                sample.is_warmup
                            );
                        }
                        telemetry.active_ep = sample.ep;
                        telemetry.gpu_provider_available = !is_cpu_ep(sample.ep);
                        telemetry.cpu_ep_clamped = is_cpu_ep(sample.ep);
                        telemetry.mask_seq_lag = frame.seq.raw().saturating_sub(sample.mask_seq);
                        telemetry.last_inference_ns = sample.inference_ns;
                        if !sample.is_warmup
                            && !is_cpu_ep(sample.ep)
                            && sample.inference_ns >= 500_000_000
                        {
                            telemetry.last_error = Some(format!(
                                "{} took {:.0} ms — model ops may have fallen back to CPU",
                                sample.ep,
                                sample.inference_ns as f64 / 1_000_000.0
                            ));
                        } else {
                            telemetry.last_error = None;
                        }
                        telemetry.infer_count = telemetry.infer_count.saturating_add(1);
                        last_ok_cap = Some(cap);
                    }
                    Err(PipelineError::ModelRunFailed(ep)) => {
                        greencam_core::gc_error!(
                            greencam_core::LogChannel::Ai,
                            "{cap:?} run failed on provider {ep}"
                        );
                        failed_ep = Some(ep);
                    }
                    Err(err) => {
                        greencam_core::gc_error!(
                            greencam_core::LogChannel::Ai,
                            "{cap:?} error: {err}"
                        );
                        telemetry.last_error = Some(err.to_string());
                    }
                });
            });
            if let Some(cap) = last_ok_cap {
                telemetry.decoupled_30hz = scheduler.is_decoupled(cap);
            }

            if processed.is_some() {
                if let Some(ep) = failed_ep {
                    // Preserve the last good MatteChannelFrame (do NOT publish blank mask).
                    telemetry.active_ep = EpName::Cpu;
                    telemetry.gpu_provider_available = false;
                    telemetry.cpu_ep_clamped = true;
                    telemetry.last_error = Some(format!("model run failed on provider {ep}"));
                    if let Some(ref mut key) = current_key {
                        if !key.cpu_only {
                            key.cpu_only = true;
                            reload_count.fetch_add(1, Ordering::AcqRel);
                            if let Ok((runner, fallback_ep)) = try_load_matting(&models_dir, key) {
                                telemetry.active_model_input_size = runner.input_size();
                                scheduler.install_runner(runner);
                                telemetry.active_ep = fallback_ep;
                                telemetry.gpu_provider_available = !is_cpu_ep(fallback_ep);
                                telemetry.cpu_ep_clamped = is_cpu_ep(fallback_ep);
                            }
                        }
                    }
                }
                telemetry.publish(&mut producers);
                continue;
            }
        }

        let (lock, cvar) = &*wake;
        let mut guard = match lock.lock() {
            Ok(g) => g,
            Err(_) => break,
        };
        while !guard.shutdown
            && guard.cmd_seq == seen_cmd_seq
            && (mask == 0 || guard.frame_seq == seen_frame_seq)
        {
            guard = match cvar.wait(guard) {
                Ok(g) => g,
                Err(_) => return,
            };
        }
        seen_cmd_seq = guard.cmd_seq;
        seen_frame_seq = guard.frame_seq;
        if guard.shutdown {
            break;
        }
    }
}
