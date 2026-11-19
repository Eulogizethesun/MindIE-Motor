// Copyright (c) Huawei Technologies Co., Ltd. 2025-2026. All rights reserved.
// MindIE is licensed under Mulan PSL v2.
// You can use this software according to the terms and conditions of the Mulan PSL v2.
// You may obtain a copy of Mulan PSL v2 at:
//         http://license.coscl.org.cn/MulanPSL2
// THIS SOFTWARE IS PROVIDED ON AN "AS IS" BASIS, WITHOUT WARRANTIES OF ANY KIND,
// EITHER EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO NON-INFRINGEMENT,
// MERCHANTABILITY OR FIT FOR A PARTICULAR PURPOSE.
// See the Mulan PSL v2 for more details.

//! `--test app_lifecycle`: module registry semantics, hot-reload propagation,
//! the daemon-loop stop rules and the config-watcher attachment lifecycle.

use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use motor_rt::app::{LineSource, ReadOutcome};
use motor_rt::{Application, Module, StartWatch};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "motor-rt-app-{tag}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

struct RecordingModule {
    label: String,
    events: Arc<Mutex<Vec<String>>>,
    update_error: Option<String>,
    stop_error: Option<String>,
}

impl RecordingModule {
    fn new(label: &str, events: Arc<Mutex<Vec<String>>>) -> Self {
        Self {
            label: label.to_string(),
            events,
            update_error: None,
            stop_error: None,
        }
    }

    fn failing(mut self, update: Option<&str>, stop: Option<&str>) -> Self {
        self.update_error = update.map(str::to_string);
        self.stop_error = stop.map(str::to_string);
        self
    }
}

impl Module for RecordingModule {
    fn update_config(&mut self) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("update:{}", self.label));
        match self.update_error.as_ref() {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    fn stop(&mut self) -> Result<(), String> {
        self.events
            .lock()
            .unwrap()
            .push(format!("stop:{}", self.label));
        match self.stop_error.as_ref() {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

struct ScriptedLines {
    script: Vec<ReadOutcome>,
    index: usize,
}

impl LineSource for ScriptedLines {
    fn read_line(&mut self, _timeout: Duration) -> ReadOutcome {
        let outcome = self
            .script
            .get(self.index)
            .cloned()
            .unwrap_or(ReadOutcome::Eof);
        self.index += 1;
        outcome
    }
}

#[test]
fn modules_update_in_order_and_stop_in_reverse() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let app = Application::new(Duration::from_secs(1));
    app.add_module("alpha", RecordingModule::new("alpha", events.clone()));
    app.add_module("beta", RecordingModule::new("beta", events.clone()));
    app.add_module("gamma", RecordingModule::new("gamma", events.clone()));
    assert_eq!(
        app.handle().module_names(),
        vec!["alpha".to_string(), "beta".to_string(), "gamma".to_string()]
    );

    app.handle().on_config_updated();
    {
        let seen = events.lock().unwrap();
        assert_eq!(
            seen.as_slice(),
            [
                "update:alpha".to_string(),
                "update:beta".to_string(),
                "update:gamma".to_string()
            ]
        );
    }

    app.handle().stop_all_modules();
    {
        let seen = events.lock().unwrap();
        assert_eq!(
            &seen[3..],
            [
                "stop:gamma".to_string(),
                "stop:beta".to_string(),
                "stop:alpha".to_string()
            ]
        );
    }
    assert!(app.handle().module_names().is_empty());
    assert!(app.handle().stop_errors().is_empty());
}

#[test]
fn a_failing_module_does_not_block_siblings() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let app = Application::new(Duration::from_secs(1));
    app.add_module("alpha", RecordingModule::new("alpha", events.clone()));
    app.add_module(
        "beta",
        RecordingModule::new("beta", events.clone())
            .failing(Some("update boom"), Some("stop boom")),
    );
    app.add_module("gamma", RecordingModule::new("gamma", events.clone()));

    app.handle().on_config_updated();
    assert_eq!(
        app.handle().update_errors(),
        vec!["beta: update boom".to_string()]
    );
    assert!(events.lock().unwrap().contains(&"update:gamma".to_string()));

    events.lock().unwrap().clear();
    app.handle().stop_all_modules();
    assert_eq!(
        app.handle().stop_errors(),
        vec!["beta: stop boom".to_string()]
    );
    assert!(events.lock().unwrap().contains(&"stop:alpha".to_string()));
    assert!(events.lock().unwrap().contains(&"stop:gamma".to_string()));
}

#[test]
fn reload_refreshes_interval_and_prints_summary() {
    let app = Application::new(Duration::from_secs(1));
    let summaries = Arc::new(AtomicU64::new(0));
    let counter = summaries.clone();
    app.handle()
        .set_interval_source(|| Duration::from_millis(250));
    app.handle().set_config_summary(move || {
        counter.fetch_add(1, Ordering::Relaxed);
    });
    assert_eq!(app.handle().check_interval(), Duration::from_secs(1));
    app.handle().on_config_updated();
    assert_eq!(app.handle().check_interval(), Duration::from_millis(250));
    assert_eq!(summaries.load(Ordering::Relaxed), 1);
}

#[test]
fn run_stops_on_stdin_stop_and_shuts_modules_down() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut app = Application::new(Duration::from_millis(1));
    app.add_module("engine", RecordingModule::new("engine", events.clone()));
    let mut lines = ScriptedLines {
        script: vec![
            ReadOutcome::Line("keep-alive".to_string()),
            ReadOutcome::Line("STOP".to_string()),
        ],
        index: 0,
    };
    let mut ticks = 0;
    let code = app.run(&mut lines, || ticks += 1);
    assert_eq!(code, -1);
    assert!(app.stop_requested());
    assert_eq!(ticks, 2);
    assert_eq!(
        events.lock().unwrap().as_slice(),
        ["stop:engine".to_string()]
    );
    assert!(app.handle().module_names().is_empty());
}

#[test]
fn config_watcher_attach_and_detach() {
    let dir = temp_dir("watch");
    let app = Application::new(Duration::from_secs(1));
    let missing = app.handle().start_config_watcher(
        dir.join("absent.json"),
        Duration::from_millis(50),
        || Ok(true),
    );
    assert_eq!(missing, StartWatch::MissingPath);
    assert_eq!(app.handle().config_watcher_alive(), None);

    let file = dir.join("user_config.json");
    fs::write(&file, "{}").expect("write");
    let started = app
        .handle()
        .start_config_watcher(&file, Duration::from_millis(50), || Ok(true));
    assert_eq!(started, StartWatch::Started);
    assert_eq!(app.handle().config_watcher_alive(), Some(true));

    let again = app
        .handle()
        .start_config_watcher(&file, Duration::from_millis(50), || Ok(true));
    assert_eq!(again, StartWatch::AlreadyStarted);

    app.handle().shutdown();
    assert_eq!(app.handle().config_watcher_alive(), None);
    let _ = fs::remove_dir_all(&dir);
}
