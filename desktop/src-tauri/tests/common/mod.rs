//! Fake phone (ADB double) plus real FFmpeg fixtures shared by the flow tests.
#![allow(dead_code)]

use bili_core::app::{App, Event};
use bili_core::log::Logger;
use bili_core::runner::{strings, Runner};
use bili_core::scan::{entries_command, CHINA_ROOT, ROOT};
use bili_core::tools::Fetch;
use bili_core::{Cancel, Error, Res};
use std::collections::BTreeMap;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub fn ffmpeg() -> PathBuf {
    let path = std::env::var("BILI_TEST_FFMPEG").expect("set BILI_TEST_FFMPEG to a real ffmpeg.exe (ffprobe.exe beside it)");
    PathBuf::from(path)
}

pub fn ffprobe() -> PathBuf {
    ffmpeg().with_file_name("ffprobe.exe")
}

pub fn real(args: &[&str]) -> String {
    Runner::new(Logger::memory()).run(&ffmpeg().to_string_lossy(), &strings(args), &Cancel::default(), &mut |_| {}, 120).expect("ffmpeg fixture")
}

pub fn probe(path: &Path) -> serde_json::Value {
    let out = Runner::new(Logger::memory())
        .run(
            &ffprobe().to_string_lossy(),
            &strings(&["-v", "error", "-show_streams", "-of", "json", &path.to_string_lossy()]),
            &Cancel::default(),
            &mut |_| {},
            60,
        )
        .unwrap();
    serde_json::from_str(&out).unwrap()
}

pub struct Media {
    pub video: Vec<u8>,
    pub audio: Vec<u8>,
    pub cover: Vec<u8>,
    pub cover_only: Vec<u8>,
    pub damaged: Vec<u8>,
}

/// Real H.264/AAC fragmented sources and a JPEG cover, generated once with the real ffmpeg.
pub fn media() -> &'static Media {
    static M: OnceLock<Media> = OnceLock::new();
    M.get_or_init(|| {
        let dir = tempdir();
        let p = |n: &str| dir.join(n).to_string_lossy().into_owned();
        real(&[
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=160x90:rate=10",
            "-t",
            "1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+frag_keyframe+empty_moov",
            "-f",
            "mp4",
            &p("video.m4s"),
        ]);
        real(&[
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000",
            "-t",
            "1",
            "-c:a",
            "aac",
            "-movflags",
            "+frag_keyframe+empty_moov",
            "-f",
            "mp4",
            &p("audio.m4s"),
        ]);
        real(&["-hide_banner", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x180", "-frames:v", "1", &p("cover.jpg")]);
        real(&[
            "-hide_banner",
            "-nostdin",
            "-v",
            "error",
            "-i",
            &p("cover.jpg"),
            "-i",
            &p("audio.m4s"),
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-c",
            "copy",
            "-disposition:v:0",
            "attached_pic",
            "-f",
            "mp4",
            &p("cover-only.m4s"),
        ]);
        let video = std::fs::read(p("video.m4s")).unwrap();
        // Zero the media payload but keep headers: still probeable as H.264, not decodable.
        let mut damaged = video.clone();
        let mdat = damaged.windows(4).position(|w| w == b"mdat").expect("mdat box");
        let size = u32::from_be_bytes(damaged[mdat - 4..mdat].try_into().unwrap()) as usize;
        damaged[mdat + 4..mdat - 4 + size].fill(0);
        Media {
            video,
            audio: std::fs::read(p("audio.m4s")).unwrap(),
            cover: std::fs::read(p("cover.jpg")).unwrap(),
            cover_only: std::fs::read(p("cover-only.m4s")).unwrap(),
            damaged,
        }
    })
}

fn short_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].into()
}

/// A new folder below this run's own root in %TEMP%\bili-tests. The first call deletes what finished runs left behind;
/// a running one keeps its lock file open, so test programs that run side by side do not touch each other.
pub fn tempdir() -> PathBuf {
    static ROOT: OnceLock<(PathBuf, std::fs::File)> = OnceLock::new();
    let (root, _lock) = ROOT.get_or_init(|| {
        let all = std::env::temp_dir().join("bili-tests");
        std::fs::create_dir_all(&all).unwrap();
        let exclusive = |lock: &Path| std::fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0).open(lock);
        for lock in std::fs::read_dir(&all).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "lock")) {
            let finished = lock.with_extension("");
            if exclusive(&lock).is_ok() && (std::fs::remove_dir_all(&finished).is_ok() || !finished.exists()) {
                let _ = std::fs::remove_file(&lock);
            }
        }
        let root = all.join(short_id());
        let lock = exclusive(&root.with_extension("lock")).unwrap();
        (root, lock)
    });
    let dir = root.join(short_id());
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[derive(Default)]
pub struct Phone {
    pub devices: String,
    pub package: bool,
    pub china: bool,
    pub files: BTreeMap<String, Vec<u8>>,
    pub extra_entries: Vec<String>,
    pub disconnected: bool,
    pub devices_timeout: bool,
    pub fail_pull: Option<String>,
    pub cancel_pull: Option<String>,
    /// The user cancels while the phone is answering a size inventory.
    pub cancel_inventory: bool,
    pub disconnect_after_pull: Option<String>,
    pub fail_stat: Option<String>,
    pub fail_tool: bool,
    /// Not unlocked since it started: the shared storage is not there yet.
    pub locked: bool,
    pub calls: Vec<Vec<String>>,
    pub pulls: Vec<String>,
}

pub const SERIAL: &str = "PHONE-SERIAL-1";

impl Phone {
    pub fn one_device() -> Phone {
        Phone { devices: format!("List of devices attached\n{SERIAL}\tdevice product:x model:SM_S9260 device:y\n"), package: true, ..Default::default() }
    }

    /// Adds one part with the given quality directories; each holds video/audio (and index.json when `meta`).
    pub fn add(&mut self, id: &str, title: &str, qualities: &[&str], cover: bool) -> String {
        self.add_in(ROOT, id, title, qualities, cover)
    }

    pub fn add_in(&mut self, root: &str, id: &str, title: &str, qualities: &[&str], cover: bool) -> String {
        let remote = format!("{root}{id}");
        let m = media();
        self.files.insert(format!("{remote}/entry.json"), format!(r#"{{"title":"{title}","is_completed":true,"page_data":{{"part":"第一集"}}}}"#).into_bytes());
        for q in qualities {
            self.files.insert(format!("{remote}/{q}/video.m4s"), m.video.clone());
            self.files.insert(format!("{remote}/{q}/audio.m4s"), m.audio.clone());
            self.files.insert(format!("{remote}/{q}/index.json"), br#"{"video":[{"width":160,"height":90,"codecs":"avc1"}]}"#.to_vec());
        }
        if cover {
            self.files.insert(format!("{remote}/cover.jpg"), m.cover.clone());
        }
        remote
    }

    pub fn device_queries(&self) -> usize {
        self.calls.iter().filter(|c| c.first().map(String::as_str) == Some("devices")).count()
    }

    fn shell(&mut self, command: &str) -> Res<String> {
        let unquote = |s: &str| s.trim().strip_prefix('\'').and_then(|x| x.strip_suffix('\'')).expect("quoted argument").replace("'\"'\"'", "'");
        if let Some(rest) = command.strip_prefix("pm list packages --user 0 ") {
            let installed = match rest {
                "com.bilibili.app.in" => self.package,
                "tv.danmaku.bili" => self.china,
                other => panic!("unexpected package query {other}"),
            };
            return Ok(if installed { format!("package:{rest}\n") } else { String::new() });
        }
        if let Some(root) = [ROOT, CHINA_ROOT].into_iter().find(|root| command == entries_command(root)) {
            assert!((root == ROOT && self.package) || (root == CHINA_ROOT && self.china), "scanned an app that is not installed: {root}");
            if self.locked {
                return Err(Error::Failed("find: No such file or directory".into()));
            }
            let mut lines: Vec<String> = self.files.keys().filter(|k| k.starts_with(root) && k.ends_with("/entry.json")).cloned().collect();
            if root == ROOT {
                lines.extend(self.extra_entries.clone());
            }
            return Ok(lines.join("\n"));
        }
        if let Some(rest) = command.strip_prefix("find ") {
            let stat = rest.strip_suffix(" -type f -exec stat -c '%s %n' {} +");
            // A cache root is passed with its trailing slash, an item folder without one.
            let dir = unquote(stat.or_else(|| rest.strip_suffix(" -type f")).expect("find form")).trim_end_matches('/').to_string();
            let found = self.files.iter().filter(|(k, _)| k.starts_with(&format!("{dir}/")));
            if stat.is_none() {
                return Ok(found.map(|(k, _)| k.clone()).collect::<Vec<_>>().join("\n"));
            }
            // Like real `find -exec stat {} +`: a file that cannot be stat'ed fails the whole call.
            if found.clone().any(|(k, _)| self.fail_stat.as_ref().is_some_and(|f| k.contains(f.as_str()))) {
                return Err(Error::Failed("stat: No such file".into()));
            }
            return Ok(found.map(|(k, v)| format!("{} {k}", v.len())).collect::<Vec<_>>().join("\n"));
        }
        if let Some(rest) = command.strip_prefix("stat -c %s ") {
            let path = unquote(rest);
            if self.fail_stat.as_ref().is_some_and(|f| path.contains(f.as_str())) {
                return Err(Error::Failed("stat: No such file".into()));
            }
            return self.files.get(&path).map(|f| f.len().to_string()).ok_or_else(|| Error::Failed("stat: No such file".into()));
        }
        if let Some(rest) = command.strip_prefix("cat ") {
            return self.files.get(&unquote(rest)).map(|f| String::from_utf8_lossy(f).into_owned()).ok_or_else(|| Error::Failed("cat: No such file".into()));
        }
        panic!("unexpected (possibly writing) phone command: {command}");
    }

    pub fn handle(&mut self, args: &[String], cancel: &Cancel) -> Res<String> {
        self.calls.push(args.to_vec());
        match args[0].as_str() {
            "version" => return if self.fail_tool { Err(Error::Failed("not runnable".into())) } else { Ok("Android Debug Bridge version 1.0.41\n".into()) },
            "devices" => {
                assert_eq!(args, ["devices", "-l"]);
                return if self.devices_timeout {
                    Err(Error::Timeout("adb.exe 超時（15 秒），程序已停止。".into()))
                } else if self.disconnected {
                    Ok("List of devices attached
"
                    .into())
                } else {
                    Ok(self.devices.clone())
                };
            }
            "-s" => {}
            other => panic!("unexpected adb command {other}"),
        }
        if self.disconnected || !self.devices.contains(&format!("{}\tdevice", args[1])) {
            return Err(Error::Failed(format!("adb: device '{}' not found", args[1])));
        }
        match args[2].as_str() {
            "shell" => {
                assert_eq!(args.len(), 4);
                if self.cancel_inventory && args[3].contains("-exec stat") {
                    cancel.cancel();
                    return Err(Error::Cancelled);
                }
                self.shell(&args[3])
            }
            "pull" => {
                let (remote, local) = (&args[3], &args[4]);
                if self.fail_pull.as_ref().is_some_and(|f| remote.contains(f.as_str())) {
                    return Err(Error::Failed("adb: error: device offline".into()));
                }
                let data = self.files.get(remote).cloned().ok_or_else(|| Error::Failed("adb: error: remote object does not exist".into()))?;
                std::fs::write(local, data).unwrap();
                self.pulls.push(remote.clone());
                if self.disconnect_after_pull.as_ref().is_some_and(|f| remote.contains(f.as_str())) {
                    self.disconnected = true;
                }
                if self.cancel_pull.as_ref().is_some_and(|f| remote.contains(f.as_str())) {
                    cancel.cancel();
                    return Err(Error::Cancelled);
                }
                Ok("1 file pulled".into())
            }
            other => panic!("unexpected adb subcommand {other}"),
        }
    }
}

pub type Shared = Arc<Mutex<Phone>>;

pub fn runner(phone: &Shared, log: Arc<Logger>) -> Runner {
    let phone = phone.clone();
    Runner::with_fake(
        log,
        Arc::new(move |exe: &str, args: &[String], cancel: &Cancel, _: &mut dyn FnMut(&str)| {
            exe.ends_with("fake-adb.exe").then(|| phone.lock().unwrap().handle(args, cancel))
        }),
    )
}

pub struct Harness {
    pub dir: PathBuf,
    pub app: App,
    pub phone: Shared,
    pub log: Arc<Logger>,
    pub events: Arc<Mutex<Vec<Event>>>,
}

pub fn no_network() -> Box<Fetch> {
    Box::new(|_: &str, _: &Path, _: u64, _: &Cancel, _: &mut dyn FnMut(u64)| panic!("tests must not use the network"))
}

pub fn write_settings(dir: &Path) {
    std::fs::write(dir.join("fake-adb.exe"), b"fake").unwrap();
    let settings = serde_json::json!({
        "Adb": "fake-adb.exe",
        "Ffmpeg": ffmpeg(),
        "Ffprobe": ffprobe(),
        "Output": dir.join("output"),
        "Temp": "",
        "Theme": "dark",
        "SettingsVersion": 2
    });
    std::fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
}

pub fn harness_in(dir: PathBuf, phone: Phone, fetch: Box<Fetch>) -> Harness {
    let phone = Arc::new(Mutex::new(phone));
    let log = Logger::memory();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let app = App::new(dir.clone(), runner(&phone, log.clone()), fetch, Arc::new(move |e| sink.lock().unwrap().push(e)), None);
    Harness { dir, app, phone, log, events }
}

pub fn harness(phone: Phone) -> Harness {
    let dir = tempdir();
    write_settings(&dir);
    harness_in(dir, phone, no_network())
}

pub fn mp4s(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    names.sort();
    names
}
