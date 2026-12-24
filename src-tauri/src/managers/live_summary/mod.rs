//! A recording owns its draft. No live result goes to the store or the final queue.
mod source;
#[cfg(test)]
mod tests;

use crate::commands::session::EndpointView;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, State};
use tauri_specta::Event;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default, PartialEq, serde::Serialize, specta::Type)]
pub struct LiveSummaryView {
    note_id: String,
    instance: u32,
    generation: u32,
    version: u32,
    recording: bool,
    on: bool,
    endpoint: Option<EndpointView>,
    interval_minutes: u32,
    overlap_minutes: u32,
    markdown: String,
    updated_at_ms: Option<i64>,
    coverage_ms: u64,
    behind: bool,
    gap: bool,
    revising: bool,
    updating: bool,
    error: Option<String>,
    unavailable: Option<String>,
}
#[derive(Clone, serde::Serialize, specta::Type, Event)]
pub struct LiveSummaryChanged {
    view: LiveSummaryView,
}

struct Draft {
    view: LiveSummaryView,
    offset: u64,
    inputs: Option<Inputs>,
    accepted: Arc<[source::Row]>,
    notes: String,
    paused: bool,
    source_changed: bool,
    override_on: Option<bool>,
    cancel: CancellationToken,
    disclosed: bool,
    manual: bool,
    next: Instant,
    failures: u32,
}
impl Draft {
    fn new(id: &str, instance: u32, offset: u64) -> Self {
        Self {
            view: LiveSummaryView {
                note_id: id.into(),
                instance,
                recording: true,
                ..Default::default()
            },
            offset,
            inputs: None,
            accepted: Arc::default(),
            notes: String::new(),
            paused: false,
            source_changed: false,
            override_on: None,
            cancel: CancellationToken::new(),
            disclosed: false,
            manual: false,
            next: Instant::now(),
            failures: 0,
        }
    }
    fn matches(&self, instance: u32, generation: u32) -> bool {
        self.view.recording && self.view.instance == instance && self.view.generation == generation
    }
    fn interval(&self) -> Duration {
        Duration::from_secs(u64::from(self.view.interval_minutes) * 60)
    }
    fn disclose(&mut self, now: Instant) {
        if !self.disclosed && self.view.on {
            self.disclosed = true;
            self.next = now + self.interval();
        }
    }
    fn due(&self, now: Instant) -> bool {
        self.view.recording && self.view.on && self.disclosed && (self.manual || now >= self.next)
    }
    fn request_update(&mut self) {
        if self.view.on && !self.paused && !self.view.updating && self.view.unavailable.is_none() {
            self.manual = true;
            self.view.updating = true;
        }
    }
    fn suspend(&mut self) {
        self.cancel_work();
        self.paused = true;
    }

    fn invalidate(&mut self) {
        self.disclosed = false;
        self.cancel_work();
    }

    fn cancel_work(&mut self) {
        self.cancel.cancel();
        self.cancel = CancellationToken::new();
        self.view.generation += 1;
        self.view.updating = false;
        self.view.error = None;
        self.manual = false;
        self.failures = 0;
    }
    fn failed(&mut self, now: Instant, reason: &str) {
        self.view.updating = false;
        self.view.behind = true;
        self.manual = false;
        self.failures += 1;
        if self.failures >= 2 {
            self.view.error = Some(reason.into());
        }
        self.next = now + Duration::from_secs(10 << self.failures.min(3));
    }
    fn freeze(&mut self) {
        if self.view.recording {
            self.invalidate();
            self.view.recording = false;
            self.inputs = None;
            self.accepted = Arc::default();
            self.notes.clear();
        }
    }
}

#[derive(Default)]
pub struct Summaries {
    serial: AtomicU32,
    drafts: Mutex<HashMap<String, Draft>>,
}

impl Summaries {
    fn serial(&self) -> u32 {
        self.serial.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn change<T>(
        &self,
        app: &AppHandle,
        id: &str,
        f: impl FnOnce(&mut Draft) -> T,
    ) -> Option<(LiveSummaryView, T)> {
        let mut drafts = self.drafts.lock().unwrap_or_else(|e| e.into_inner());
        let draft = drafts.get_mut(id)?;
        let old = draft.view.clone();
        let result = f(draft);
        if draft.view != old {
            draft.view.version = self.serial();
            let _ = LiveSummaryChanged {
                view: draft.view.clone(),
            }
            .emit(app);
        }
        Some((draft.view.clone(), result))
    }

    fn clear(&self, app: &AppHandle, id: &str) {
        let mut drafts = self.drafts.lock().unwrap_or_else(|e| e.into_inner());
        if drafts.get(id).is_some_and(|d| !d.view.recording) {
            drafts.remove(id);
            let view = LiveSummaryView {
                note_id: id.into(),
                version: self.serial(),
                ..Default::default()
            };
            let _ = LiveSummaryChanged { view }.emit(app);
        }
    }
}

pub fn clear(app: &AppHandle, id: &str) {
    if let Some(state) = app.try_state::<Summaries>() {
        state.clear(app, id)
    }
}
pub(super) fn pause(app: &AppHandle, id: &str) {
    if let Some(state) = app.try_state::<Summaries>() {
        state.change(app, id, |d| {
            if d.view.recording {
                d.suspend();
            }
        });
    }
}

pub fn freeze(app: &AppHandle, id: &str) {
    if let Some(state) = app.try_state::<Summaries>() {
        state.change(app, id, Draft::freeze);
    }
}

#[tauri::command]
pub fn live_summary(
    state: State<'_, Summaries>,
    note_id: String,
) -> Result<LiveSummaryView, String> {
    let drafts = state.drafts.lock().unwrap_or_else(|e| e.into_inner());
    Ok(drafts
        .get(&note_id)
        .map(|d| d.view.clone())
        .unwrap_or_else(|| LiveSummaryView {
            note_id,
            version: state.serial(),
            ..Default::default()
        }))
}

fn control(
    app: &AppHandle,
    id: &str,
    instance: u32,
    f: impl FnOnce(&mut Draft),
) -> Result<LiveSummaryView, String> {
    app.state::<Summaries>()
        .change(app, id, |d| {
            if d.view.recording && d.view.instance == instance {
                f(d);
            }
        })
        .map(|(v, _)| v)
        .ok_or_else(|| "This recording has ended.".into())
}

#[tauri::command]
pub fn set_live_summary_on(
    app: AppHandle,
    note_id: String,
    instance: u32,
    on: bool,
) -> Result<LiveSummaryView, String> {
    control(&app, &note_id, instance, |d| {
        d.override_on = Some(on);
        if on != d.view.on {
            d.invalidate();
            d.view.on = on;
            d.manual = on;
        }
    })
}
#[tauri::command]
pub fn live_summary_shown(
    app: AppHandle,
    note_id: String,
    instance: u32,
    generation: u32,
) -> Result<LiveSummaryView, String> {
    control(&app, &note_id, instance, |d| {
        if d.matches(instance, generation) {
            d.disclose(Instant::now());
        }
    })
}
#[tauri::command]
pub fn update_live_summary(
    app: AppHandle,
    note_id: String,
    instance: u32,
) -> Result<LiveSummaryView, String> {
    control(&app, &note_id, instance, Draft::request_update)
}

mod worker;
use worker::Inputs;

pub(super) fn start(app: &AppHandle, id: &str, offset: u64) {
    let Some(state) = app.try_state::<Summaries>() else {
        return;
    };
    let instance = state.serial();
    let mut drafts = state.drafts.lock().unwrap_or_else(|e| e.into_inner());
    let mut d = Draft::new(id, instance, offset);
    d.view.version = state.serial();
    let view = d.view.clone();
    if let Some(old) = drafts.insert(id.into(), d) {
        old.cancel.cancel();
    }
    let _ = LiveSummaryChanged { view }.emit(app);
    let app = app.clone();
    let id = id.to_owned();
    tauri::async_runtime::spawn(worker::run(app, id, instance));
}

pub(super) fn source_changed(app: &AppHandle, id: &str) {
    if let Some(state) = app.try_state::<Summaries>() {
        let mut drafts = state.drafts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(draft) = drafts.get_mut(id) {
            draft.source_changed = true;
        }
    }
}

pub(super) fn gap(app: &AppHandle, id: &str) {
    if let Some(state) = app.try_state::<Summaries>() {
        state.change(app, id, |d| {
            if d.view.recording {
                d.view.gap = true
            }
        });
    }
}

pub fn shutdown(app: &AppHandle) {
    if let Some(state) = app.try_state::<Summaries>() {
        for (_, d) in state
            .drafts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
        {
            d.cancel.cancel();
        }
    }
}
