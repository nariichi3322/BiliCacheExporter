//! Application-level flows: settings, connect/scan, quality choice, export, cover, batch and recovery.
//! ADB is a fake phone; FFmpeg/FFprobe are real (BILI_TEST_FFMPEG).
mod common;

use bili_core::app::{App, Event, Selection, SettingsInput};
use bili_core::batch::{Outcome, Summary};
use bili_core::export::{export, Request};
use bili_core::log::Logger;
use bili_core::scan::{Adb, CacheItem, CHINA_ROOT, ROOT};
use bili_core::storage::Storage;
use bili_core::Cancel;
use common::*;
use std::path::Path;

fn sel(id: usize) -> Selection {
    Selection { id, variant: None, danmaku: false }
}

fn input(h: &Harness) -> SettingsInput {
    let s = h.app.snapshot().settings;
    SettingsInput {
        adb: s.adb,
        ffmpeg: s.ffmpeg,
        ffprobe: s.ffprobe,
        output: s.output,
        temp: s.temp,
        theme: s.theme,
        accent: s.accent,
        check_updates: true,
        full_decode: s.full_decode,
    }
}

fn results(h: &Harness) -> Vec<(usize, Outcome, String)> {
    h.events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| if let Event::Result { result } = e { Some((result.id, result.outcome, result.message.clone())) } else { None })
        .collect()
}

// ---------- 01: settings, tools, logs, no startup query ----------

#[test]
fn settings_keep_values_unknown_keys_and_theme() {
    let dir = tempdir();
    let existing = r#"{"Adb":"D:\\old\\adb.exe","Ffmpeg":"D:\\ff\\bin\\ffmpeg.exe","Output":"E:\\Videos","Temp":"F:\\tmp","Custom":42}"#;
    std::fs::write(dir.join("settings.json"), existing).unwrap();
    let h = harness_in(dir.clone(), Phone::one_device(), no_network());
    let s = h.app.snapshot().settings;
    assert_eq!(
        (s.adb.as_str(), s.ffmpeg.as_str(), s.output.as_str(), s.temp.as_str(), s.theme.as_str()),
        (r"D:\old\adb.exe", r"D:\ff\bin\ffmpeg.exe", r"E:\Videos", r"F:\tmp", "dark")
    );
    let mut i = input(&h);
    i.theme = "light".into();
    h.app.save_settings(i).unwrap();
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["Custom"], 42, "unknown values are not dropped");
    assert_eq!(saved["Output"], r"E:\Videos");
    // Restart: theme persists.
    let again = harness_in(dir, Phone::one_device(), no_network());
    assert_eq!(again.app.snapshot().settings.theme, "light");
}

#[test]
fn relative_folders_are_refused_when_saved_but_old_ones_do_not_block_other_settings() {
    let h = harness(Phone::one_device());
    let before = h.app.snapshot().settings.output;
    for field in ["output", "temp"] {
        let mut i = input(&h);
        *(if field == "output" { &mut i.output } else { &mut i.temp }) = "exports".into();
        assert!(h.app.save_settings(i).unwrap_err().message.contains("完整路徑"), "{field}");
    }
    assert_eq!(h.app.snapshot().settings.output, before);
    let mut i = input(&h);
    i.temp = "".into();
    h.app.save_settings(i).unwrap();
    // Saved by an older version, which accepted it.
    let dir = tempdir();
    std::fs::write(dir.join("settings.json"), r#"{"Output":" exports ","Temp":"temp"}"#).unwrap();
    let h = harness_in(dir, Phone::one_device(), no_network());
    let mut i = input(&h);
    i.theme = "light".into();
    assert_eq!(h.app.save_settings(i).unwrap().theme, "light");
}

#[test]
fn corrupt_settings_are_reported_not_replaced() {
    let dir = tempdir();
    std::fs::write(dir.join("settings.json"), "{ broken").unwrap();
    let h = harness_in(dir.clone(), Phone::one_device(), no_network());
    let snap = h.app.snapshot();
    assert!(snap.settings_error.unwrap().contains("設定檔損壞"));
    assert_eq!(h.app.output_dir(), snap.settings.output, "the output folder falls back to the same default as the snapshot");
    let i = SettingsInput {
        adb: String::new(),
        ffmpeg: String::new(),
        ffprobe: String::new(),
        output: "C:\\x".into(),
        temp: String::new(),
        theme: "dark".into(),
        accent: "blue".into(),
        check_updates: true,
        full_decode: false,
    };
    assert!(h.app.save_settings(i).is_err());
    assert_eq!(std::fs::read_to_string(dir.join("settings.json")).unwrap(), "{ broken", "corrupt file untouched");
    h.app.reset_settings().unwrap();
    let aside: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("settings.corrupt-")).collect();
    assert_eq!(std::fs::read_to_string(aside[0].path()).unwrap(), "{ broken", "reset moves the corrupt file aside");
    assert!(h.app.snapshot().settings_error.is_none());
}

#[test]
fn unwritable_folder_blocks_with_actionable_message() {
    let dir = tempdir();
    write_settings(&dir);
    let phone = std::sync::Arc::new(std::sync::Mutex::new(Phone::one_device()));
    let app = App::new(dir.clone(), runner(&phone, Logger::memory()), no_network(), std::sync::Arc::new(|_| {}), Some("程式資料夾無法寫入".into()));
    let s = app.snapshot().settings;
    let err = app
        .save_settings(SettingsInput {
            adb: s.adb,
            ffmpeg: s.ffmpeg,
            ffprobe: s.ffprobe,
            output: s.output,
            temp: s.temp,
            theme: "light".into(),
            accent: "blue".into(),
            check_updates: true,
            full_decode: false,
        })
        .unwrap_err();
    assert!(err.message.contains("可寫的位置"));
    assert!(app.connect(None).unwrap_err().message.contains("可寫的位置"));
    // A real non-writable target: the "folder" is a file.
    std::fs::write(dir.join("blocked"), b"x").unwrap();
    assert!(bili_core::storage::ensure_writable(&dir.join("blocked")).unwrap_err().to_string().contains("無法寫入"));
}

#[test]
fn tools_are_validated_by_running_them_not_by_path() {
    let h = harness(Phone::one_device());
    let tools = h.app.check_tools().unwrap();
    assert!(tools.iter().all(|t| t.ok), "{tools:?}");
    assert!(tools[1].message.starts_with("ffmpeg version"));
    let mut i = input(&h);
    i.ffmpeg = r"C:\Windows\System32\where.exe".into();
    i.ffprobe = r"Z:\missing\ffprobe.exe".into();
    i.adb = String::new();
    h.app.save_settings(i).unwrap();
    let tools = h.app.check_tools().unwrap();
    assert!(tools[0].message.contains("尚未設定 ADB"));
    assert!(!tools[1].ok && tools[1].message.contains("FFmpeg"), "{}", tools[1].message);
    assert!(tools[2].message.contains("找不到 FFprobe"));
    let missing = h.app.connect(None).unwrap_err();
    assert_eq!(missing.missing, vec!["adb"], "missing tool offers the download");
}

#[test]
fn startup_and_idle_never_query_devices() {
    let h = harness(Phone::one_device());
    std::thread::sleep(std::time::Duration::from_millis(400));
    h.app.snapshot();
    h.app.check_tools().unwrap();
    h.app.save_settings(input(&h)).unwrap();
    assert_eq!(h.phone.lock().unwrap().device_queries(), 0);
    h.app.connect(None).unwrap();
    assert_eq!(h.phone.lock().unwrap().device_queries(), 1, "one listing per user action");
}

#[test]
fn logs_go_to_log_folder_redacted_and_keep_old_logs() {
    let dir = tempdir();
    std::fs::write(dir.join("session-old.log"), "old root log").unwrap();
    std::fs::create_dir_all(dir.join("log")).unwrap();
    std::fs::write(dir.join("log").join("session-previous.log"), "previous").unwrap();
    let log = Logger::open(&dir).unwrap();
    let profile = std::env::var("USERPROFILE").unwrap();
    log.log(&format!(r#"> adb "-s" "{SERIAL}" "pull" "https://x.y/v.m4s?token=secret" "{profile}\Videos\a.mp4""#));
    log.log(&format!("{SERIAL}\tdevice model:X"));
    let text = std::fs::read_to_string(log.path.as_ref().unwrap()).unwrap();
    assert!(log.path.as_ref().unwrap().starts_with(dir.join("log")));
    assert!(!text.contains(SERIAL) && !text.contains("secret") && !text.to_lowercase().contains(&profile.to_lowercase()), "{text}");
    assert!(text.contains("[device]") && text.contains("[redacted]") && text.contains("[user]"));
    assert_eq!(std::fs::read_to_string(dir.join("session-old.log")).unwrap(), "old root log");
    assert!(dir.join("log").join("session-previous.log").exists());
}

// ---------- 02: manual connect and scan ----------

#[test]
fn device_problems_have_distinct_messages() {
    let cases = [
        ("List of devices attached\n", "找不到 Android 裝置"),
        (&*format!("List of devices attached\n{SERIAL}\tunauthorized usb:1\n"), "尚未授權"),
        (&*format!("List of devices attached\n{SERIAL}\toffline\n"), "離線"),
    ];
    for (devices, expected) in cases {
        let h = harness(Phone { devices: devices.into(), package: true, ..Default::default() });
        let e = h.app.connect(None).unwrap_err();
        assert!(e.message.contains(expected), "{} vs {expected}", e.message);
        assert!(h.app.snapshot().serial.is_none() && h.app.snapshot().items.is_empty());
    }
    let h = harness(Phone { devices_timeout: true, ..Phone::one_device() });
    assert!(h.app.connect(None).unwrap_err().message.contains("逾時"));
    h.phone.lock().unwrap().devices_timeout = false;
    h.phone.lock().unwrap().add("1/c_1", "影片", &["80"], true);
    assert_eq!(h.app.connect(None).unwrap().items.len(), 1, "after fixing, connect works again");
    // ADB that cannot start (not an executable).
    let mut i = input(&h);
    std::fs::write(h.dir.join("broken.exe"), b"not a program").unwrap();
    i.adb = h.dir.join("broken.exe").to_string_lossy().into();
    h.app.save_settings(i).unwrap();
    assert!(h.app.connect(None).unwrap_err().message.contains("無法啟動"));
}

#[test]
fn multiple_devices_need_an_explicit_choice() {
    let mut phone = Phone::one_device();
    phone.devices.push_str("OTHER-2\tdevice model:Pixel\n");
    phone.add("1/c_1", "影片", &["80"], false);
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    assert!(r.serial.is_none() && r.devices.len() == 2 && r.items.is_empty());
    assert!(h.phone.lock().unwrap().calls.iter().all(|c| c[0] == "devices"), "nothing read from any phone yet");
    let r = h.app.connect(Some(SERIAL.into())).unwrap();
    assert_eq!(r.serial.as_deref(), Some(SERIAL));
    assert_eq!(r.items.len(), 1);
    assert!(h.phone.lock().unwrap().calls.iter().filter(|c| c[0] == "-s").all(|c| c[1] == SERIAL), "bound to chosen serial");
}

#[test]
fn scan_is_read_only_shows_real_metadata_and_isolates_bad_rows() {
    let mut phone = Phone::one_device();
    let good = phone.add("100/c_1", "中文標題：測試 🎬", &["80"], true);
    let bad = phone.add("200/c_2", "壞資料", &["64"], false);
    phone.files.insert(format!("{bad}/entry.json"), b"{ not json".to_vec());
    phone.extra_entries.push(format!("{ROOT}300/../../evil/entry.json"));
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    assert_eq!(r.items.len(), 3);
    let item = r.items.iter().find(|i| i.remote == good).unwrap();
    assert_eq!(item.title, "中文標題：測試 🎬 — 第一集");
    assert!(item.cover.as_ref().unwrap().starts_with("data:image/jpeg;base64,"));
    assert_eq!(item.auto_variant, Some(0), "single complete quality is the source");
    assert_eq!(item.quality, "160×90", "row shows the short label");
    assert!(item.variants[0].quality.contains("80（快取目錄）") && item.variants[0].quality.contains("width=160"), "details keep raw metadata");
    let broken = r.items.iter().find(|i| i.remote == bad).unwrap();
    assert!(broken.issue.contains("entry.json 無法解析"));
    let evil = r.items.iter().find(|i| i.title == "不合法的快取路徑").unwrap();
    assert!(evil.remote.is_empty() && !evil.issue.is_empty());
    let phone = h.phone.lock().unwrap();
    assert!(phone.pulls.iter().all(|p| p.ends_with("/cover.jpg")), "no media pulled during scan: {:?}", phone.pulls);
    assert!(phone
        .calls
        .iter()
        .filter(|c| c[0] == "-s" && c[2] == "shell")
        .all(|c| ["pm list", "if [ -d ", "find ", "stat -c", "cat "].iter().any(|p| c[3].starts_with(p))));
    assert!(h.log.lines().iter().all(|l| !l.contains(SERIAL)), "serial redacted in logs");
    assert!(h.events.lock().unwrap().iter().filter(|e| matches!(e, Event::Item { .. })).count() == 3, "rows stream as found");
}

#[test]
fn empty_cache_and_missing_app() {
    let h = harness(Phone::one_device());
    assert!(h.app.connect(None).unwrap().items.is_empty());
    let h = harness(Phone { package: false, ..Phone::one_device() });
    assert!(h.app.connect(None).unwrap_err().message.contains("國際版"));
    assert!(h.app.snapshot().serial.is_none(), "failed scan leaves no usable state");
    let h = harness(Phone { locked: true, ..Phone::one_device() });
    assert!(h.app.connect(None).is_err(), "unreachable storage is a failure, not an empty phone");
}

#[test]
fn china_app_is_scanned_and_same_video_in_both_apps_is_one_row() {
    let mut phone = Phone { package: false, china: true, ..Phone::one_device() };
    phone.add_in(CHINA_ROOT, "1/c_1", "中國版影片", &["16"], true);
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    assert_eq!(r.items.len(), 1);
    assert_eq!(r.items[0].title, "中國版影片 — 第一集");
    assert_eq!(r.items[0].source, "中國版（tv.danmaku.bili）");
    assert_eq!(h.app.export(r.generation, vec![sel(r.items[0].id)]).unwrap().successful, 1);
    assert!(mp4s(&h.dir.join("output")).contains(&"中國版影片 — 第一集.mp4".to_string()));
    assert!(!r.items[0].exported, "nothing in the output folder before the first export");
    assert!(h.app.scan().unwrap().items[0].exported, "a rescan sees the exported file");

    // The same part in both apps is one row; its qualities from both apps share one menu.
    let mut phone = Phone { china: true, ..Phone::one_device() };
    let intl = phone.add("1/c_1", "影片", &["80", "64"], false);
    phone.files.remove(&format!("{intl}/64/audio.m4s"));
    phone.add_in(CHINA_ROOT, "1/c_1", "影片", &["16", "64"], true);
    phone.add("2/c_2", "別部", &["80"], false);
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    assert_eq!(r.items.len(), 2);
    let merged = r.items.iter().find(|i| i.title == "影片 — 第一集").unwrap();
    assert_eq!(merged.source, "國際版（com.bilibili.app.in）、中國版（tv.danmaku.bili）");
    let mut qualities: Vec<&str> = merged.variants.iter().map(|v| v.quality.split('（').next().unwrap()).collect();
    qualities.sort();
    assert_eq!(qualities, ["16", "64", "80"], "one entry per quality");
    assert!(merged.variants.iter().all(|v| v.issue.is_empty()), "the complete 64 from the China app replaced the broken one");
    assert!(merged.needs_choice && merged.has_cover && merged.remote.starts_with(CHINA_ROOT), "cover comes from the app that has one");
    assert_eq!(h.events.lock().unwrap().iter().filter(|e| matches!(e, Event::Item { item } if item.id == merged.id)).count(), 2, "merged row is re-sent");
    let q80 = merged.variants.iter().position(|v| v.quality.starts_with("80")).unwrap();
    assert!(merged.variants[q80].video.starts_with(ROOT));
    let summary = h.app.export(r.generation, vec![Selection { id: merged.id, variant: Some(q80), danmaku: false }]).unwrap();
    assert_eq!(summary, Summary { total: 1, successful: 1, ..Default::default() }, "international media with the China cover");

    // Export only accepts media of the same part, under a supported app's cache root.
    let mut phone = Phone { package: false, china: true, ..Phone::one_device() };
    phone.add_in(CHINA_ROOT, "1/c_1", "外部", &["16"], true);
    phone.add_in(CHINA_ROOT, "2/c_2", "別部", &["16"], true);
    let shared = std::sync::Arc::new(std::sync::Mutex::new(phone));
    let runner = runner(&shared, Logger::memory());
    let adb = Adb { runner: &runner, exe: "fake-adb.exe".into() };
    let item = adb.scan(SERIAL, &Cancel::default(), &mut |_| {}).unwrap().into_iter().find(|i| i.remote.ends_with("1/c_1")).unwrap();
    let storage = Storage::new(&tempdir(), Logger::memory()).unwrap();
    let out = tempdir();
    for part in ["/sdcard/Android/data/com.example.other/download/1/c_1", &format!("{CHINA_ROOT}2/c_2"), &format!("{ROOT}2/c_2")] {
        let variant = bili_core::scan::Variant { video: format!("{part}/16/video.m4s"), audio: format!("{part}/16/audio.m4s"), ..item.variants[0].clone() };
        let request = Request {
            serial: SERIAL,
            item: &item,
            variant: &variant,
            ffmpeg: &ffmpeg(),
            ffprobe: &ffprobe(),
            output: &out.to_string_lossy(),
            temp: "",
            full_decode: true,
        };
        assert!(export(&runner, &adb, &storage, &request, &Cancel::default(), &mut |_, _| {}).unwrap_err().to_string().contains("同一個分 P"), "{part}");
    }
}

#[test]
fn rescan_rechecks_device_and_switching_invalidates_list() {
    let mut phone = Phone::one_device();
    phone.add("1/c_1", "A", &["80"], false);
    phone.devices.push_str("OTHER-2\tdevice model:Pixel\n");
    let h = harness(phone);
    let first = h.app.connect(Some(SERIAL.into())).unwrap();
    let again = h.app.scan().unwrap();
    assert!(again.generation > first.generation);
    let switched = h.app.connect(Some("OTHER-2".into())).unwrap();
    assert_eq!(switched.serial.as_deref(), Some("OTHER-2"));
    assert!(switched.generation > again.generation, "switching device starts a new list");
    let e = h.app.export(first.generation, vec![sel(0)]).unwrap_err();
    assert!(e.message.contains("清單已更新"), "old phone's selection rejected");
    h.app.connect(Some(SERIAL.into())).unwrap();
    h.phone.lock().unwrap().devices = "List of devices attached\n".into();
    let e = h.app.scan().unwrap_err();
    assert!(e.message.contains("已拔除"));
    assert!(h.app.snapshot().items.is_empty());
}

#[test]
fn disconnect_during_scan_leaves_nothing_exportable() {
    let mut phone = Phone::one_device();
    phone.add("1/c_1", "A", &["80"], true);
    phone.add("2/c_2", "B", &["80"], true);
    phone.disconnect_after_pull = Some("1/c_1/cover.jpg".into());
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    let b = r.items.iter().find(|i| i.remote.ends_with("2/c_2")).unwrap();
    assert!(b.issue.contains("掃描失敗"), "{}", b.issue);
    let e = h.app.export(r.generation, vec![sel(0)]).unwrap_err();
    assert!(e.message.contains("已離線或已拔除"), "{}", e.message);
    assert!(h.phone.lock().unwrap().pulls.iter().all(|p| p.ends_with("cover.jpg")));
    let lines = h.log.lines();
    assert!(lines.iter().any(|l| l.contains("device '[device]' not found")), "ADB disconnect error was logged");
    assert!(lines.iter().all(|l| !l.contains(SERIAL)), "serial must not reach the log");
}

#[test]
fn cancel_during_scan_leaves_no_list() {
    let mut phone = Phone::one_device();
    let first = phone.add("1/c_1", "A", &["80"], true);
    phone.add("2/c_2", "B", &["80"], true);
    phone.cancel_pull = Some(format!("{first}/cover.jpg"));
    let h = harness(phone);
    let e = h.app.connect(None).unwrap_err();
    assert!(e.cancelled, "{}", e.message);
    let snap = h.app.snapshot();
    assert!(snap.items.is_empty() && snap.serial.is_none());
    assert!(!h.app.is_busy(), "user can connect again");
}

#[test]
fn cancel_during_inventory_leaves_no_list() {
    let mut phone = Phone::one_device();
    phone.add("1/c_1", "A", &["80"], true);
    phone.cancel_inventory = true;
    let h = harness(phone);
    let e = h.app.connect(None).unwrap_err();
    assert!(e.cancelled, "{}", e.message);
    let snap = h.app.snapshot();
    assert!(snap.items.is_empty() && snap.serial.is_none());
    let phone = h.phone.lock().unwrap();
    assert_eq!(
        phone.calls.iter().filter(|c| c.get(3).is_some_and(|s| s.contains("-exec stat"))).count(),
        1,
        "cancelling does not fall back to per-item listings"
    );
}

#[test]
fn overlapping_operations_are_refused() {
    let mut phone = Phone::one_device();
    phone.add("1/c_1", "A", &["80"], false);
    let h = std::sync::Arc::new(harness(phone));
    let gen = h.app.connect(None).unwrap().generation;
    let worker = {
        let h = h.clone();
        std::thread::spawn(move || h.app.export(gen, vec![sel(0)]))
    };
    while !h.app.is_busy() {
        std::thread::yield_now();
    }
    assert_eq!(h.app.snapshot().busy, Some("export"));
    assert!(h.app.scan().unwrap_err().message.contains("作業進行中"));
    assert!(h.app.export(gen, vec![sel(0)]).unwrap_err().message.contains("作業進行中"));
    worker.join().unwrap().unwrap();
    assert_eq!(h.app.snapshot().busy, None);
    assert!(matches!(h.events.lock().unwrap().last(), Some(Event::Idle)), "a reloaded page learns that the work ended");
}

#[test]
fn closing_the_app_stops_running_work_first() {
    use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    let dir = tempdir();
    write_settings(&dir);
    let mut phone = Phone::one_device();
    phone.add("1/c_1", "A", &["80"], false);
    let phone = Arc::new(Mutex::new(phone));
    let (pulling, stuck) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(true)));
    let log = Logger::memory();
    let runner = {
        let (pulling, stuck) = (pulling.clone(), stuck.clone());
        let fake = move |exe: &str, args: &[String], cancel: &Cancel, _: &mut dyn FnMut(&str)| {
            if args.get(2).is_some_and(|a| a == "pull") {
                pulling.store(true, SeqCst);
                while stuck.load(SeqCst) || !cancel.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                return Some(Err(bili_core::Error::Cancelled));
            }
            exe.ends_with("fake-adb.exe").then(|| phone.lock().unwrap().handle(args, cancel))
        };
        bili_core::runner::Runner::with_fake(log.clone(), Arc::new(fake))
    };
    let app = Arc::new(App::new(dir.clone(), runner, no_network(), Arc::new(|_| {}), None));
    let generation = app.connect(None).unwrap().generation;
    let worker = {
        let app = app.clone();
        std::thread::spawn(move || app.export(generation, vec![sel(0)]))
    };
    while !pulling.load(SeqCst) {
        std::thread::yield_now();
    }
    let gave_up = || log.lines().iter().filter(|l| l.contains("作業未能及時停止")).count();
    app.shutdown(Duration::from_millis(100));
    assert!(app.is_busy() && gave_up() == 1, "waiting is limited, and the ADB server is left alone while our client runs");
    stuck.store(false, SeqCst);
    app.shutdown(Duration::from_secs(5));
    assert!(!app.is_busy() && gave_up() == 1);
    assert_eq!(worker.join().unwrap().unwrap().cancelled, 1);
    assert!(std::fs::read_dir(dir.join("output").join(".bili-temp")).unwrap().next().is_none(), "temporary files are cleaned up");
}

// ---------- 03: qualities and non-exportable rows ----------

#[test]
fn multi_quality_requires_explicit_valid_choice() {
    let mut phone = Phone::one_device();
    let remote = phone.add("1/c_1", "多畫質", &["80", "116"], false);
    phone.files.insert(format!("{remote}/116/index.json"), b"{ corrupt".to_vec());
    let one = phone.add("2/c_2", "只有一個完整", &["80", "64"], false);
    phone.files.remove(&format!("{one}/64/audio.m4s"));
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    let multi = r.items.iter().find(|i| i.remote == remote).unwrap();
    assert!(multi.needs_choice && multi.auto_variant.is_none() && multi.variants.len() == 2, "one row, two candidates");
    let q116 = multi.variants.iter().position(|v| v.quality.starts_with("116")).unwrap();
    assert!(multi.variants[q116].quality.contains("畫質資料無法讀取") && multi.variants[q116].issue.is_empty(), "bad optional metadata does not block media");
    assert_eq!(multi.variants[q116].label, "畫質資料無法讀取", "readable fallback label");
    let single = r.items.iter().find(|i| i.remote == one).unwrap();
    let broken = single.variants.iter().position(|v| v.quality.starts_with("64")).unwrap();
    assert_eq!(single.auto_variant, Some(1 - broken));
    assert!(single.variants[broken].issue.contains("缺少"));
    let e = h.app.export(r.generation, vec![sel(multi.id)]).unwrap_err();
    assert!(e.message.contains("選擇畫質"));
    assert!(h.app.export(r.generation, vec![Selection { id: single.id, variant: Some(broken), danmaku: false }]).unwrap_err().message.contains("無法匯出"));
    assert!(h.app.export(r.generation, vec![Selection { id: multi.id, variant: Some(9), danmaku: false }]).is_err());
    assert!(h.phone.lock().unwrap().pulls.is_empty(), "rejected before any transfer");
    let summary = h.app.export(r.generation, vec![Selection { id: multi.id, variant: Some(q116), danmaku: false }]).unwrap();
    assert_eq!(summary.successful, 1, "this item was cached without a cover, which is a complete export");
    assert_eq!(h.phone.lock().unwrap().pulls, vec![format!("{remote}/116/video.m4s"), format!("{remote}/116/audio.m4s")], "only the chosen quality is pulled");
}

#[test]
fn incomplete_missing_empty_and_unknown_items_stay_visible_with_reasons() {
    let mut phone = Phone::one_device();
    let incomplete = phone.add("1/c_1", "未完成", &["80"], false);
    phone.files.insert(format!("{incomplete}/entry.json"), r#"{"title":"未完成","is_completed":false}"#.as_bytes().to_vec());
    let missing = phone.add("2/c_2", "缺檔", &["80"], false);
    phone.files.remove(&format!("{missing}/80/video.m4s"));
    let empty = phone.add("3/c_3", "空檔", &["80"], false);
    phone.files.insert(format!("{empty}/80/audio.m4s"), Vec::new());
    let unknown = phone.add("4/c_4", "未知格式", &[], false);
    phone.files.insert(format!("{unknown}/lua.flv.bili2api.80/0.blv"), b"x".to_vec());
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    let issue = |remote: &str| r.items.iter().find(|i| i.remote == remote).unwrap().issue.clone();
    assert!(issue(&incomplete).contains("下載尚未完成"));
    assert!(issue(&missing).contains("缺少 video.m4s 或 audio.m4s"));
    assert!(issue(&empty).contains("影音檔案為空"));
    assert!(issue(&unknown).contains("待辨識／不支援"));
    let u = r.items.iter().find(|i| i.remote == unknown).unwrap();
    assert!(u.inventory.iter().any(|f| f.path == "lua.flv.bili2api.80/0.blv" && f.size == Some(1)), "read-only inventory");
    for item in &r.items {
        assert!(h.app.export(r.generation, vec![sel(item.id)]).is_err());
    }
}

#[test]
fn scan_reads_all_file_sizes_of_a_cache_root_in_one_call() {
    let mut phone = Phone { china: true, ..Phone::one_device() };
    phone.add("1/c_1", "一", &["80", "64"], true);
    phone.add("2/c_2", "二", &["80"], true);
    phone.add_in(CHINA_ROOT, "3/c_3", "三", &["16"], true);
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    assert_eq!(r.items.len(), 3);
    assert_eq!(r.items[0].variants.len(), 2);
    assert_eq!(r.items[0].inventory.len(), 8, "only its own files: {:?}", r.items[0].inventory);
    assert!(r.items.iter().all(|i| i.issue.is_empty() && i.inventory.iter().all(|f| f.size.is_some())));
    let phone = h.phone.lock().unwrap();
    let shells: Vec<&str> = phone.calls.iter().filter(|c| c[0] == "-s" && c[2] == "shell").map(|c| c[3].as_str()).collect();
    assert!(!shells.iter().any(|c| c.starts_with("stat ")), "no per-file stat: {shells:?}");
    assert_eq!(shells.iter().filter(|c| c.contains("-exec stat")).count(), 2, "one inventory per cache root, not per item: {shells:?}");
}

#[test]
fn unparseable_inventory_falls_back_and_only_fails_the_odd_item() {
    let mut phone = Phone::one_device();
    let odd = phone.add("1/c_1", "怪", &["80"], false);
    // A line break in a file name splits its line of the listing in two.
    phone.files.insert(format!("{odd}/a\nb"), b"x".to_vec());
    phone.add("2/c_2", "好", &["80"], false);
    let h = harness(phone);
    let items = h.app.connect(None).unwrap().items;
    assert!(items[0].issue.contains("掃描失敗"), "{}", items[0].issue);
    assert!(items[1].issue.is_empty() && items[1].auto_variant == Some(0), "{:?}", items[1]);
    assert!(items[1].inventory.iter().all(|f| f.size.is_some()));
}

#[test]
fn a_file_that_cannot_be_sized_only_marks_its_own_line() {
    let mut phone = Phone::one_device();
    let remote = phone.add("1/c_1", "一", &["80"], false);
    phone.files.insert(format!("{remote}/danmaku.xml"), b"x".to_vec());
    phone.fail_stat = Some("danmaku.xml".into());
    phone.add("2/c_2", "二", &["80"], false);
    let h = harness(phone);
    let mut items = h.app.connect(None).unwrap().items;
    let item = items.remove(0);
    assert_eq!(item.auto_variant, Some(0), "media still exportable: {:?}", item.variants);
    let bad = item.inventory.iter().find(|f| f.path == "danmaku.xml").unwrap();
    assert!(bad.size.is_none() && !bad.error.is_empty());
    assert!(item.inventory.iter().filter(|f| f.path != "danmaku.xml").all(|f| f.size.is_some()));
    // The whole-root inventory failed on that file; the other item is listed on its own and is untouched.
    assert!(items[0].issue.is_empty() && items[0].auto_variant == Some(0) && items[0].inventory.iter().all(|f| f.size.is_some()), "{:?}", items[0]);
}

// ---------- 04/05: single export, cover, safety ----------

fn exported(h: &Harness) -> Vec<String> {
    mp4s(&h.dir.join("output")).into_iter().filter(|n| n.ends_with(".mp4") && !n.starts_with(".bili")).collect()
}

#[test]
fn export_embeds_original_cover_and_verifies() {
    let mut phone = Phone::one_device();
    let remote = phone.add("1/c_1", "中文:影片", &["80"], true);
    phone.add("2/c_2", "未選", &["80"], true);
    let h = harness(phone);
    let mut i = input(&h);
    i.full_decode = true;
    h.app.save_settings(i).unwrap();
    let r = h.app.connect(None).unwrap();
    let id = r.items.iter().find(|i| i.remote == remote).unwrap().id;
    h.phone.lock().unwrap().pulls.clear();
    let summary = h.app.export(r.generation, vec![sel(id)]).unwrap();
    assert_eq!(summary, Summary { total: 1, successful: 1, ..Default::default() });
    assert_eq!(exported(&h), vec!["中文_影片 — 第一集.mp4"]);
    let target = h.dir.join("output").join("中文_影片 — 第一集.mp4");
    let streams = probe(&target)["streams"].as_array().unwrap().clone();
    assert!(streams.iter().any(|s| s["codec_name"] == "h264" && s["width"] == 160 && s["disposition"]["attached_pic"] == 0));
    assert!(streams.iter().any(|s| s["codec_name"] == "aac"));
    assert!(streams.iter().any(|s| s["codec_name"] == "mjpeg" && s["disposition"]["attached_pic"] == 1 && s["width"] == 320));
    let extracted = h.dir.join("extracted.jpg");
    real(&[
        "-hide_banner",
        "-nostdin",
        "-v",
        "error",
        "-i",
        &target.to_string_lossy(),
        "-map",
        "0:v:1",
        "-c",
        "copy",
        "-f",
        "image2",
        &extracted.to_string_lossy(),
    ]);
    assert_eq!(std::fs::read(&extracted).unwrap(), media().cover, "embedded cover is the original bytes");
    assert_eq!(
        h.phone.lock().unwrap().pulls,
        vec![format!("{remote}/80/video.m4s"), format!("{remote}/80/audio.m4s"), format!("{remote}/cover.jpg")],
        "unselected item not transferred"
    );
    assert!(
        !h.dir.join("output").join("cover.jpg").exists() && !h.dir.join("output").join(".bili-temp").read_dir().unwrap().any(|_| true),
        "no stray cover or temp"
    );
    // Same title again: numbered, earlier file untouched.
    let before = std::fs::read(&target).unwrap();
    h.app.export(r.generation, vec![sel(id)]).unwrap();
    assert_eq!(exported(&h), vec!["中文_影片 — 第一集 (1).mp4", "中文_影片 — 第一集.mp4"]);
    assert_eq!(std::fs::read(&target).unwrap(), before);
    assert!(h.log.lines().iter().all(|l| !l.contains("codec_name")), "ffprobe JSON stays out of the log");
    let progress: Vec<String> =
        h.events.lock().unwrap().iter().filter_map(|e| if let Event::Progress { progress } = e { Some(progress.stage.clone()) } else { None }).collect();
    for stage in ["傳輸 video.m4s", "檢查串流", "合併 MP4", "嵌入原始封面", "驗證影音完整性", "完成"] {
        assert!(progress.iter().any(|p| p == stage), "missing stage {stage}");
    }
}

/// The test video with a Dolby Vision configuration box (profile 8.4), which FFmpeg reads but cannot create itself.
fn dolby_vision_video() -> Vec<u8> {
    let dir = tempdir();
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    std::fs::write(path("in.m4s"), &media().video).unwrap();
    // The index (moov) comes last in this file, so growing it moves no media.
    real(&["-hide_banner", "-nostdin", "-v", "error", "-i", &path("in.m4s"), "-c", "copy", &path("plain.mp4")]);
    let mut data = std::fs::read(path("plain.mp4")).unwrap();
    let size = |data: &[u8], at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
    let (mut parents, mut at, mut end) = (Vec::new(), 0, 0);
    for (name, header) in [(b"moov", 8), (b"trak", 8), (b"mdia", 8), (b"minf", 8), (b"stbl", 8), (b"stsd", 16), (b"avc1", 86)] {
        while &data[at + 4..at + 8] != name {
            at += size(&data, at) as usize;
        }
        parents.push(at);
        end = at + size(&data, at) as usize;
        at += header;
    }
    let mut dvvc = [0u8; 32];
    dvvc[3] = 32;
    dvvc[4..8].copy_from_slice(b"dvvC");
    dvvc[8] = 1;
    dvvc[10..12].copy_from_slice(&((8u16 << 9) | (6 << 3) | 0b101).to_be_bytes());
    dvvc[12] = 4 << 4;
    data.splice(end..end, dvvc);
    for parent in parents {
        let grown = size(&data, parent) + 32;
        data[parent..parent + 4].copy_from_slice(&grown.to_be_bytes());
    }
    data
}

#[test]
fn dolby_vision_configuration_survives_with_and_without_a_cover() {
    let mut phone = Phone::one_device();
    let video = dolby_vision_video();
    for (id, title, cover) in [("1/c_1", "有封面", true), ("2/c_2", "無封面", false)] {
        let remote = phone.add(id, title, &["126"], cover);
        phone.files.insert(format!("{remote}/126/video.m4s"), video.clone());
    }
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    assert_eq!(h.app.export(r.generation, vec![sel(0), sel(1)]).unwrap().successful, 2);
    for name in exported(&h) {
        let streams = probe(&h.dir.join("output").join(&name))["streams"].to_string();
        assert!(streams.contains("DOVI configuration record"), "{name}: {streams}");
    }
}

#[test]
fn exported_hints_follow_the_output_folder() {
    let mut phone = Phone::one_device();
    phone.add("1/c_1", "片", &["80"], false);
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    h.app.export(r.generation, vec![sel(0)]).unwrap();
    let move_to = |folder: &str| {
        let mut i = input(&h);
        i.output = h.dir.join(folder).to_string_lossy().into_owned();
        h.app.save_settings(i).unwrap();
        let hints = h.app.update_exported().unwrap();
        let snapshot = h.app.snapshot();
        assert_eq!(snapshot.generation, r.generation, "the list itself stays");
        assert_eq!(hints, [snapshot.items[0].exported]);
        hints[0]
    };
    assert!(!move_to("empty"));
    assert!(move_to("output"));
}

#[test]
fn danmaku_become_a_sidecar_ass_and_never_fail_the_export() {
    let mut phone = Phone::one_device();
    let with = phone.add("1/c_1", "有彈幕", &["80"], true);
    let disabled = phone.add("2/c_2", "彈幕關閉", &["80"], true);
    let broken = phone.add("3/c_3", "彈幕壞掉", &["80"], true);
    phone.add("4/c_4", "沒有彈幕", &["80"], true);
    phone.files.insert(
        format!("{with}/danmaku.xml"),
        r#"<?xml version="1.0" encoding="UTF-8"?><i><state>0</state><d p="3.12900,1,25,16777215,1769259328,0,5abec846,2031453501405815552,3">好耶</d></i>"#
            .into(),
    );
    phone.files.insert(
        format!("{disabled}/danmaku.xml"),
        r#"<?xml version="1.0" encoding="UTF-8"?><i><state>2</state><text>本视频弹幕功能已被关闭</text></i>"#.into(),
    );
    phone.files.insert(format!("{broken}/danmaku.xml"), b"x".to_vec());
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    let counts: Vec<(String, usize)> = r.items.iter().map(|i| (i.remote.clone(), i.danmaku)).collect();
    assert!(counts.iter().all(|(remote, n)| *n == usize::from(*remote == with)), "only drawable comments are counted: {counts:?}");
    let ticked = |i: &CacheItem| Selection { danmaku: true, ..sel(i.id) };
    let summary = h.app.export(r.generation, r.items.iter().map(ticked).collect()).unwrap();
    assert_eq!(summary, Summary { total: 4, successful: 4, ..Default::default() }, "{:?}", results(&h));
    let out = h.dir.join("output");
    let ass = || -> Vec<String> { mp4s(&out).into_iter().filter(|n| n.ends_with(".ass")).collect() };
    assert_eq!(ass(), vec!["有彈幕 — 第一集.ass"], "only the item with drawable danmaku gets one");
    let text = std::fs::read_to_string(out.join("有彈幕 — 第一集.ass")).unwrap();
    assert!(text.contains(r"Dialogue: 0,0:00:03.13,0:00:11.13,Danmaku,,0,0,0,,{\an7\move(1920,0,-100,0)}好耶"), "{text}");
    // A second export of the same title pairs the new subtitle with the numbered MP4.
    let item = r.items.iter().find(|i| i.remote == with).unwrap();
    h.app.export(r.generation, vec![ticked(item)]).unwrap();
    assert!(out.join("有彈幕 — 第一集 (1).ass").exists());
    // Not ticked: MP4 only, and danmaku.xml is never transferred.
    h.phone.lock().unwrap().pulls.clear();
    h.app.export(r.generation, vec![sel(item.id)]).unwrap();
    assert!(out.join("有彈幕 — 第一集 (2).mp4").exists() && ass().len() == 2);
    assert!(h.phone.lock().unwrap().pulls.iter().all(|p| !p.ends_with("danmaku.xml")));
    assert!(!out.join(".bili-temp").read_dir().unwrap().any(|_| true), "temp cleaned");
}

#[test]
fn a_cache_without_a_cover_is_complete_and_a_broken_cover_is_partial() {
    let mut phone = Phone::one_device();
    let none = phone.add("1/c_1", "沒有封面", &["80"], false);
    let broken = phone.add("2/c_2", "壞封面", &["80"], true);
    phone.files.insert(format!("{broken}/cover.jpg"), b"not an image at all".to_vec());
    let h = harness(phone);
    let mut settings = input(&h);
    settings.full_decode = true;
    h.app.save_settings(settings).unwrap();
    let r = h.app.connect(None).unwrap();
    let id_of = |remote: &str| r.items.iter().find(|i| i.remote == remote).unwrap().id;
    let ids: Vec<Selection> = r.items.iter().map(|i| sel(i.id)).collect();
    let summary = h.app.export(r.generation, ids).unwrap();
    assert_eq!((summary.successful, summary.partial), (1, 1), "{:?}", results(&h));
    for name in exported(&h) {
        let streams = probe(&h.dir.join("output").join(&name))["streams"].as_array().unwrap().clone();
        assert!(streams.iter().any(|s| s["codec_name"] == "h264") && streams.iter().all(|s| s["disposition"]["attached_pic"] == 0));
    }
    let messages = results(&h);
    assert!(messages.iter().any(|(id, o, _)| *id == id_of(&none) && *o == Outcome::Success), "{messages:?}");
    assert!(messages.iter().any(|(id, o, m)| *id == id_of(&broken) && *o == Outcome::Partial && m.contains("JPEG／PNG")), "{messages:?}");
    let stages: Vec<String> = h
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            Event::Progress { progress } if progress.id == id_of(&none) => Some(progress.stage.clone()),
            _ => None,
        })
        .collect();
    assert!(stages.iter().any(|s| s == "驗證影音完整性"), "the cover-less MP4 is still fully decoded: {stages:?}");
    assert!(!stages.iter().any(|s| s.contains("封面")), "no cover stage for a cache without one: {stages:?}");
}

fn direct_export(
    phone: Phone,
    remote: &str,
    output: &Path,
    space: Option<Box<bili_core::storage::Space>>,
) -> Result<bili_core::export::ExportResult, bili_core::Error> {
    let shared = std::sync::Arc::new(std::sync::Mutex::new(phone));
    let log = Logger::memory();
    let runner = runner(&shared, log.clone());
    let adb = Adb { runner: &runner, exe: "fake-adb.exe".into() };
    let state = tempdir();
    let storage = match space {
        Some(space) => Storage::with_space(&state, log, space).unwrap(),
        None => Storage::new(&state, log).unwrap(),
    };
    let items = adb.scan(SERIAL, &Cancel::default(), &mut |_| {}).unwrap();
    let item = items.iter().find(|i| i.remote == remote).unwrap();
    let variant = item.exportable_variant(None).unwrap();
    let request =
        Request { serial: SERIAL, item, variant, ffmpeg: &ffmpeg(), ffprobe: &ffprobe(), output: &output.to_string_lossy(), temp: "", full_decode: true };
    export(&runner, &adb, &storage, &request, &Cancel::default(), &mut |_, _| {})
}

#[test]
fn bad_media_never_reported_as_success() {
    for (name, data, expected) in [
        ("封面冒充", media().cover_only.clone(), "正片 video"),
        ("全零", vec![0u8; media().video.len()], "ffprobe"),
        ("損壞封包", media().damaged.clone(), "video"),
    ] {
        let mut phone = Phone::one_device();
        let remote = phone.add("1/c_1", name, &["80"], true);
        phone.files.insert(format!("{remote}/80/video.m4s"), data);
        let out = tempdir();
        let e = direct_export(phone, &remote, &out, None).unwrap_err();
        assert!(e.to_string().contains(expected), "{name}: {e}");
        assert!(mp4s(&out).iter().all(|n| !n.ends_with(".mp4")), "{name}: no MP4 left: {:?}", mp4s(&out));
    }
}

#[test]
fn full_decode_runs_only_when_turned_on() {
    for full_decode in [false, true] {
        let mut phone = Phone::one_device();
        phone.add("1/c_1", "驗證", &["80"], true);
        let h = harness(phone);
        assert!(!h.app.snapshot().settings.full_decode, "off unless the user turns it on");
        let mut i = input(&h);
        i.full_decode = full_decode;
        h.app.save_settings(i).unwrap();
        let r = h.app.connect(None).unwrap();
        assert_eq!(h.app.export(r.generation, vec![sel(r.items[0].id)]).unwrap().successful, 1);
        let decoded = h.events.lock().unwrap().iter().any(|e| matches!(e, Event::Progress { progress } if progress.stage == "驗證影音完整性"));
        assert_eq!(decoded, full_decode);
    }
}

#[test]
fn changed_source_space_and_unwritable_output_fail_safely() {
    let mut phone = Phone::one_device();
    let remote = phone.add("1/c_1", "變動", &["80"], true);
    let shared = std::sync::Arc::new(std::sync::Mutex::new(phone));
    let log = Logger::memory();
    let runner = runner(&shared, log.clone());
    let adb = Adb { runner: &runner, exe: "fake-adb.exe".into() };
    let items = adb.scan(SERIAL, &Cancel::default(), &mut |_| {}).unwrap();
    // Source changed after scan: size check catches it.
    shared.lock().unwrap().files.get_mut(&format!("{remote}/80/video.m4s")).unwrap().push(0);
    let out = tempdir();
    let storage = Storage::new(&tempdir(), log.clone()).unwrap();
    let request = Request {
        serial: SERIAL,
        item: &items[0],
        variant: &items[0].variants[0],
        ffmpeg: &ffmpeg(),
        ffprobe: &ffprobe(),
        output: &out.to_string_lossy(),
        temp: "",
        full_decode: true,
    };
    let e = export(&runner, &adb, &storage, &request, &Cancel::default(), &mut |_, _| {}).unwrap_err();
    assert!(e.to_string().contains("傳輸大小與掃描時不同"));
    assert!(std::fs::read_dir(out.join(".bili-temp")).unwrap().next().is_none(), "temp cleaned");
    // Not enough space: refused before transfer.
    let pulls = shared.lock().unwrap().pulls.len();
    let tight = Storage::with_space(&tempdir(), log.clone(), Box::new(|_| Ok(("C:\\".into(), 1024)))).unwrap();
    let e = export(&runner, &adb, &tight, &request, &Cancel::default(), &mut |_, _| {}).unwrap_err();
    assert!(e.to_string().contains("空間不足"));
    assert_eq!(shared.lock().unwrap().pulls.len(), pulls);
    // Output "folder" is a file.
    std::fs::write(out.join("file"), b"x").unwrap();
    let file_output = out.join("file").to_string_lossy().into_owned();
    let request = Request { output: &file_output, ..request };
    assert!(export(&runner, &adb, &storage, &request, &Cancel::default(), &mut |_, _| {}).unwrap_err().to_string().contains("無法寫入"));
    // Separate temp drive path works (different folder, same machine).
    let temp = tempdir();
    let ok_out = tempdir();
    shared.lock().unwrap().files.get_mut(&format!("{remote}/80/video.m4s")).unwrap().pop();
    let (ok_out, temp_text) = (ok_out.to_string_lossy().into_owned(), temp.to_string_lossy().into_owned());
    let request = Request { output: &ok_out, temp: &temp_text, ..request };
    export(&runner, &adb, &storage, &request, &Cancel::default(), &mut |_, _| {}).unwrap();
    assert!(std::fs::read_dir(&temp).unwrap().next().is_none(), "custom temp cleaned");
}

#[test]
fn reserved_and_long_names_are_safe() {
    let mut phone = Phone::one_device();
    let remote = phone.add("1/c_1", "CON", &["80"], true);
    phone.files.insert(format!("{remote}/entry.json"), br#"{"title":"CON"}"#.to_vec());
    let out = tempdir();
    let r = direct_export(phone, &remote, &out, None).unwrap();
    assert!(r.path.ends_with("_CON.mp4"));
    let mut phone = Phone::one_device();
    let long = "長".repeat(180) + "?*";
    let remote = phone.add("1/c_1", &long, &["80"], true);
    let r = direct_export(phone, &remote, &out, None).unwrap();
    assert!(Path::new(&r.path).file_stem().unwrap().to_string_lossy().chars().count() <= 110);
    // Deep output folder + long title: the final path exceeds MAX_PATH (260) and must still be written.
    let deep = out.join("深".repeat(60)).join("層".repeat(60));
    let mut phone = Phone::one_device();
    let remote = phone.add("1/c_1", &long, &["80"], true);
    let r = direct_export(phone, &remote, &deep, None).unwrap();
    assert!(r.path.encode_utf16().count() > 260 && Path::new(&r.path).exists(), "{}", r.path.len());
}

// ---------- 04/06: disconnect, cancel, batch, retry, recovery ----------

#[test]
fn disconnect_before_and_during_export() {
    let mut phone = Phone::one_device();
    phone.add("1/c_1", "A", &["80"], true);
    phone.add("2/c_2", "B", &["80"], true);
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    h.phone.lock().unwrap().pulls.clear();
    h.phone.lock().unwrap().devices = "List of devices attached\n".into();
    let e = h.app.export(r.generation, vec![sel(0)]).unwrap_err();
    assert!(e.message.contains("尚未開始匯出") && h.phone.lock().unwrap().pulls.is_empty());
    // Reconnect does not resume; then unplug mid-transfer.
    let devices = Phone::one_device().devices;
    h.phone.lock().unwrap().devices = devices;
    let r = h.app.connect(None).unwrap();
    assert!(exported(&h).is_empty(), "no auto resume");
    h.phone.lock().unwrap().fail_pull = Some("1/c_1/80/audio.m4s".into());
    let s = h.app.export(r.generation, vec![sel(0), sel(1)]).unwrap();
    assert_eq!((s.failed, s.successful), (1, 1), "failure continues with next item");
    assert!(results(&h).iter().any(|(_, o, m)| *o == Outcome::Failed && m.contains("offline")));
    assert_eq!(exported(&h).len(), 1);
    assert!(std::fs::read_dir(h.dir.join("output").join(".bili-temp")).unwrap().next().is_none());
}

#[test]
fn cancel_stops_queue_keeps_finished_and_retry_works() {
    let mut phone = Phone::one_device();
    for (id, t) in [("1/c_1", "第一部"), ("2/c_2", "第二部"), ("3/c_3", "第三部")] {
        phone.add(id, t, &["80"], true);
    }
    phone.cancel_pull = Some("2/c_2/80/video.m4s".into());
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    let all: Vec<Selection> = r.items.iter().map(|i| sel(i.id)).collect();
    let s = h.app.export(r.generation, all).unwrap();
    assert_eq!((s.successful, s.cancelled, s.not_started), (1, 1, 1));
    assert_eq!(exported(&h), vec!["第一部 — 第一集.mp4"]);
    assert!(std::fs::read_dir(h.dir.join("output").join(".bili-temp")).unwrap().next().is_none(), "cancelled job cleaned");
    assert!(mp4s(&h.dir.join("output")).iter().all(|n| !n.contains("partial")));
    // Manual retry of the unfinished items re-transfers them; it never reuses leftovers.
    h.phone.lock().unwrap().cancel_pull = None;
    h.phone.lock().unwrap().pulls.clear();
    let s = h.app.export(r.generation, vec![sel(1), sel(2)]).unwrap();
    assert_eq!(s.successful, 2);
    assert_eq!(h.phone.lock().unwrap().pulls.iter().filter(|p| p.ends_with("video.m4s")).count(), 2);
    assert_eq!(exported(&h).len(), 3);
}

#[test]
fn partial_retry_adds_numbered_file_without_overwriting() {
    let mut phone = Phone::one_device();
    let remote = phone.add("1/c_1", "封面稍後", &["80"], true);
    phone.fail_pull = Some("cover.jpg".into());
    let h = harness(phone);
    // Scan pulls covers too; let that one succeed.
    h.phone.lock().unwrap().fail_pull = None;
    let r = h.app.connect(None).unwrap();
    h.phone.lock().unwrap().fail_pull = Some(format!("{remote}/cover.jpg"));
    assert_eq!(h.app.export(r.generation, vec![sel(0)]).unwrap().partial, 1);
    let first = std::fs::read(h.dir.join("output").join("封面稍後 — 第一集.mp4")).unwrap();
    h.phone.lock().unwrap().fail_pull = None;
    assert_eq!(h.app.export(r.generation, vec![sel(0)]).unwrap().successful, 1);
    assert_eq!(exported(&h), vec!["封面稍後 — 第一集 (1).mp4", "封面稍後 — 第一集.mp4"]);
    assert_eq!(std::fs::read(h.dir.join("output").join("封面稍後 — 第一集.mp4")).unwrap(), first);
}

#[test]
fn cancel_during_cover_stage_leaves_no_output() {
    let mut phone = Phone::one_device();
    let remote = phone.add("1/c_1", "封面時取消", &["80"], true);
    let h = harness(phone);
    let r = h.app.connect(None).unwrap();
    h.phone.lock().unwrap().cancel_pull = Some(format!("{remote}/cover.jpg"));
    let s = h.app.export(r.generation, vec![sel(0)]).unwrap();
    assert_eq!(s.cancelled, 1);
    assert!(exported(&h).is_empty() && mp4s(&h.dir.join("output")).iter().all(|n| !n.contains("partial")), "{:?}", mp4s(&h.dir.join("output")));
    assert!(std::fs::read_dir(h.dir.join("output").join(".bili-temp")).unwrap().next().is_none());
}

/// Separate volumes: the temp folder needs room for the source, the output folder for the merged and the covered MP4.
#[test]
fn temp_and_output_on_different_volumes_need_their_own_space() {
    const MIB: u64 = 1024 * 1024;
    let (media, reserve) = (100 * MIB, 64 * MIB);
    let (output, temp) = (tempdir(), tempdir());
    let enough = |temp_free: u64, output_free: u64| {
        let temp_volume = temp.clone();
        let space = move |path: &Path| Ok(if path.starts_with(&temp_volume) { ("T:\\".to_string(), temp_free) } else { ("O:\\".to_string(), output_free) });
        let storage = Storage::with_space(&tempdir(), Logger::memory(), Box::new(space)).unwrap();
        let result = storage.create_job(&output.to_string_lossy(), &temp.to_string_lossy(), media).map(|_| ());
        result.map_err(|e| assert!(e.to_string().contains("空間不足"), "{e}")).is_ok()
    };
    assert!(enough(media + reserve, 2 * media + reserve));
    assert!(!enough(media + reserve - 1, 2 * media + reserve));
    assert!(!enough(media + reserve, 2 * media + reserve - 1));
}

/// The same with a real second volume: set BILI_TEST_OTHER_VOLUME, e.g. to D:\, and run with `--ignored`.
#[test]
#[ignore = "needs BILI_TEST_OTHER_VOLUME"]
fn temp_on_another_volume() {
    let volume = std::env::var("BILI_TEST_OTHER_VOLUME").expect("set BILI_TEST_OTHER_VOLUME to another drive");
    let mut phone = Phone::one_device();
    let remote = phone.add("1/c_1", "跨磁碟", &["80"], true);
    let shared = std::sync::Arc::new(std::sync::Mutex::new(phone));
    let log = Logger::memory();
    let runner = runner(&shared, log.clone());
    let adb = Adb { runner: &runner, exe: "fake-adb.exe".into() };
    let items = adb.scan(SERIAL, &Cancel::default(), &mut |_| {}).unwrap();
    let temp = Path::new(&volume).join(format!("bili-test-temp-{}", uuid::Uuid::new_v4().simple()));
    let out = tempdir();
    let (out_text, temp_text) = (out.to_string_lossy().into_owned(), temp.to_string_lossy().into_owned());
    assert_ne!(bili_core::storage::disk_space(&out).unwrap().0, bili_core::storage::disk_space(Path::new(&volume)).unwrap().0);
    let storage = Storage::new(&tempdir(), log).unwrap();
    let request = Request {
        serial: SERIAL,
        item: &items[0],
        variant: &items[0].variants[0],
        ffmpeg: &ffmpeg(),
        ffprobe: &ffprobe(),
        output: &out_text,
        temp: &temp_text,
        full_decode: true,
    };
    let result = export(&runner, &adb, &storage, &request, &Cancel::default(), &mut |_, _| {}).unwrap();
    assert!(result.cover_error.is_none() && Path::new(&result.path).exists() && remote.ends_with("c_1"));
    assert!(std::fs::read_dir(&temp).unwrap().next().is_none(), "temp on other volume cleaned");
    std::fs::remove_dir(&temp).unwrap();
}

#[test]
fn crash_leftovers_are_recovered_only_with_ownership_proof() {
    let h = harness(Phone::one_device());
    let out = h.dir.join("output");
    let temp = out.join(".bili-temp");
    let registry = h.dir.join(".bili-jobs");
    std::fs::create_dir_all(&registry).unwrap();
    let make = |id: &str, marker: &str| {
        let job = bili_core::storage::TemporaryJob { id: id.into(), temp_root: temp.to_string_lossy().into(), output_root: out.to_string_lossy().into() };
        std::fs::create_dir_all(job.directory()).unwrap();
        std::fs::write(job.directory().join(".bili-owned"), marker).unwrap();
        std::fs::write(job.directory().join("video.m4s"), b"leftover").unwrap();
        std::fs::write(job.partial_path(), b"partial").unwrap();
        std::fs::write(registry.join(format!("{id}.json")), serde_json::to_string(&job).unwrap()).unwrap();
        job
    };
    let owned = make("0123456789abcdef0123456789abcdef", "0123456789abcdef0123456789abcdef");
    let foreign = make("fedcba9876543210fedcba9876543210", "someone-else");
    std::fs::write(out.join("keep.mp4"), b"user video").unwrap();
    // A live job (lock held) must be skipped.
    let state = h.dir.clone();
    let storage = Storage::new(&state, Logger::memory()).unwrap();
    let live = storage.create_job(&out.to_string_lossy(), "", 1).unwrap();
    assert_eq!(h.app.snapshot().recoverable_jobs, 1, "only the crashed job with valid ownership is offered");
    let (cleaned, kept) = h.app.recover_jobs().unwrap();
    assert_eq!((cleaned, kept), (1, 0));
    assert!(!owned.directory().exists() && !owned.partial_path().exists());
    assert!(foreign.directory().exists() && foreign.partial_path().exists(), "unproven ownership kept");
    assert!(live.record.directory().exists(), "active job untouched");
    assert_eq!(std::fs::read(out.join("keep.mp4")).unwrap(), b"user video");
    drop(live);
}

#[test]
fn leftovers_on_an_unplugged_drive_stay_on_record() {
    let h = harness(Phone::one_device());
    let drive = ('D'..='Z').map(|c| format!(r"{c}:\")).find(|d| !Path::new(d).exists()).expect("an unused drive letter");
    let registry = h.dir.join(".bili-jobs");
    std::fs::create_dir_all(&registry).unwrap();
    let job = bili_core::storage::TemporaryJob {
        id: "0123456789abcdef0123456789abcdef".into(),
        temp_root: format!(r"{drive}out\.bili-temp"),
        output_root: format!("{drive}out"),
    };
    std::fs::write(registry.join(format!("{}.json", job.id)), serde_json::to_string(&job).unwrap()).unwrap();
    assert_eq!(h.app.recover_jobs().unwrap(), (0, 1), "nothing was cleaned, so nothing may be reported as cleaned");
    assert_eq!(h.app.snapshot().recoverable_jobs, 1, "offered again once the drive is back");
}

#[test]
fn cancel_during_real_ffmpeg_stops_process() {
    let runner = bili_core::runner::Runner::new(Logger::memory());
    let cancel = Cancel::default();
    let c = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        c.cancel();
    });
    let started = std::time::Instant::now();
    let args =
        bili_core::runner::strings(&["-hide_banner", "-nostdin", "-v", "error", "-re", "-f", "lavfi", "-i", "testsrc2=size=32x32:rate=1", "-f", "null", "-"]);
    let e = runner.run(&ffmpeg().to_string_lossy(), &args, &cancel, &mut |_| {}, 30).unwrap_err();
    assert_eq!(e, bili_core::Error::Cancelled);
    assert!(started.elapsed().as_secs() < 5);
    let e = runner.run(&ffmpeg().to_string_lossy(), &args, &Cancel::default(), &mut |_| {}, 1).unwrap_err();
    assert!(matches!(e, bili_core::Error::Timeout(ref m) if !m.contains("手機")));
}
