//! AH-AC15/16 / I3-R2 public recovery. Handwritten wire, synthetic local roots.
#![cfg(windows)]
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use wordweave5::{assets, audio_history::*, commit, model, store::Storage};

const OLD_DECK: &str = "old material exact\r\n";
const V1: &str = r#"{ "version":1,"settings":{"topic":"合成 old"},"memories":{},"reviews":[],"suspended":[],"ai_calls":{},"study_seconds":{} }"#;
const PENDING: &str = "pending-material-commit.json";
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ww5-r2-public-{}-{nonce}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fn safe(p: &Path) -> bool {
            let Ok(m) = fs::symlink_metadata(p) else {
                return false;
            };
            if m.file_attributes() & 0x400 != 0 {
                return false;
            }
            !m.is_dir()
                || fs::read_dir(p)
                    .map(|entries| {
                        entries
                            .into_iter()
                            .all(|e| e.map(|e| safe(&e.path())).unwrap_or(false))
                    })
                    .unwrap_or(false)
        }
        if safe(&self.0) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
fn isolated(case: &str, count: usize, body: impl Fn(usize)) {
    if std::env::var("WW5_R2_PUBLIC_CHILD").as_deref() == Ok(case) {
        let i = std::env::var("WW5_R2_PUBLIC_INDEX")
            .unwrap()
            .parse()
            .unwrap();
        assert!(i < count);
        body(i);
        println!("R2_PUBLIC_OK:{case}:{i}");
        return;
    }
    for i in 0..count {
        let temp = Temp::new();
        let scratch = temp.0.join("temp");
        let local = temp.0.join("local");
        fs::create_dir(&scratch).unwrap();
        fs::create_dir(&local).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([case, "--exact", "--nocapture", "--test-threads=1"])
            .env("WW5_R2_PUBLIC_CHILD", case)
            .env("WW5_R2_PUBLIC_INDEX", i.to_string())
            .env("TEMP", scratch)
            .env("TMP", temp.0.join("temp"))
            .env("LOCALAPPDATA", local)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = child.stdout.take().unwrap();
        let mut err = child.stderr.take().unwrap();
        let out = thread::spawn(move || {
            let mut v = Vec::new();
            out.read_to_end(&mut v).unwrap();
            v
        });
        let err = thread::spawn(move || {
            let mut v = Vec::new();
            err.read_to_end(&mut v).unwrap();
            v
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut timeout = false;
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                timeout = true;
                child.kill().unwrap();
                break child.wait().unwrap();
            }
            thread::sleep(Duration::from_millis(10));
        };
        let out = String::from_utf8(out.join().unwrap()).unwrap();
        let err = String::from_utf8(err.join().unwrap()).unwrap();
        assert!(!timeout, "child killed/reaped: {out}\n{err}");
        assert!(status.success(), "{case}/{i}: {status}\n{out}\n{err}");
        assert!(
            out.contains("running 1 test")
                && out.contains("1 passed; 0 failed")
                && out.contains(&format!("R2_PUBLIC_OK:{case}:{i}"))
        );
        eprintln!("R2 public {case}/{i} complete");
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    Directory,
    File(Vec<u8>),
    Lock(u64),
}
type Ledger = BTreeMap<PathBuf, Entry>;
fn ledger(root: &Path) -> Ledger {
    fn walk(root: &Path, p: &Path, out: &mut Ledger) {
        for e in fs::read_dir(p).unwrap() {
            let p = e.unwrap().path();
            let m = fs::symlink_metadata(&p).unwrap();
            assert_eq!(m.file_attributes() & 0x400, 0);
            let rel = p.strip_prefix(root).unwrap().to_owned();
            if m.is_dir() {
                out.insert(rel, Entry::Directory);
                walk(root, &p, out);
            } else if p.file_name().unwrap() == "app.lock" {
                out.insert(rel, Entry::Lock(m.len()));
            } else {
                out.insert(rel, Entry::File(fs::read(p).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}
fn q(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}
fn progress(r: Option<&RootRef>, topic: &str) -> String {
    format!(
        r#"{{ "version":2,"audio_history":{},"settings":{{"topic":{}}},"memories":{{}},"reviews":[],"suspended":[],"ai_calls":{{}},"study_seconds":{{}} }}"#,
        serde_json::to_string(&r).unwrap(),
        q(topic)
    )
}
fn transaction(old: Option<&str>, next: &str, array: bool) -> String {
    let old = old.map(q).unwrap_or_else(|| "null".into());
    if array {
        format!(
            "[{}, {}, {}, {}]",
            q(OLD_DECK),
            old,
            q(model::BUILTIN_DECK),
            q(next)
        )
    } else {
        format!(
            "{{\"old_deck\":{},\"old_progress\":{},\"deck\":{},\"progress\":{}}}",
            q(OLD_DECK),
            old,
            q(model::BUILTIN_DECK),
            q(next)
        )
    }
}
fn special(
    tx: &str,
    base: Option<&RootRef>,
    incoming: Option<&RootRef>,
    next: Option<&RootRef>,
) -> Vec<u8> {
    format!(" {{\n\"version\":2,\"kind\":\"history_restore\",\"transaction\":{tx},\"history\":{{\"base\":{},\"incoming\":{},\"next\":{}}}\n}}\r\n",serde_json::to_string(&base).unwrap(),serde_json::to_string(&incoming).unwrap(),serde_json::to_string(&next).unwrap()).into_bytes()
}
struct F {
    storage: Storage,
    temp: Temp,
    a: RootRef,
    b: RootRef,
}
impl F {
    fn new() -> Self {
        let temp = Temp::new();
        let storage = Storage::at(temp.0.join("host")).unwrap();
        fs::write(temp.0.join("ink"), b"synthetic preserved neighbor").unwrap();
        fs::create_dir_all(storage.dir.join("audio-history/assets")).unwrap();
        fs::create_dir_all(storage.dir.join("audio-history/work/empty")).unwrap();
        let put = |revision: u64| {
            let bytes=format!(" {{\"schema_version\":1,\"revision\":{revision},\"next_save_sequence\":1,\"trials\":{{}},\"receipts\":{{}}}}\n").into_bytes();
            let r = RootRef::new(BlobRef {
                sha256: Sha256::parse(&assets::sha256(&bytes).unwrap()).unwrap(),
                bytes: bytes.len() as u64,
            });
            fs::write(
                storage
                    .dir
                    .join("audio-history/assets")
                    .join(format!("{}.bin", r.as_blob().sha256.as_str())),
                bytes,
            )
            .unwrap();
            HistoryReader::new(&storage)
                .verify_closure(&r)
                .expect("FIXTURE_FAILURE real empty root");
            r
        };
        let a = put(0);
        let b = put(3);
        Self {
            storage,
            temp,
            a,
            b,
        }
    }
    fn file(&self, s: &str) -> PathBuf {
        self.storage.dir.join(s)
    }
    fn seed(&self, old: Option<&str>, next: &str, state: usize, raw: &[u8]) {
        fs::write(
            self.file("custom.tsv"),
            if state & 1 == 0 {
                OLD_DECK
            } else {
                model::BUILTIN_DECK
            },
        )
        .unwrap();
        if let Some(value) = if state & 2 == 0 { old } else { Some(next) } {
            fs::write(self.file("progress.json"), value).unwrap();
        }
        fs::write(self.file(PENDING), raw).unwrap();
    }
    fn done(&self, mut expected: Ledger, old: Option<&str>, next: &str, raw: &[u8], migrate: bool) {
        expected.insert(
            "host/custom.tsv".into(),
            Entry::File(model::BUILTIN_DECK.as_bytes().to_vec()),
        );
        expected.insert(
            "host/progress.json".into(),
            Entry::File(next.as_bytes().to_vec()),
        );
        expected.remove(Path::new("host/pending-material-commit.json"));
        expected.insert("host/backups".into(), Entry::Directory);
        if migrate {
            let old = old.unwrap();
            expected.insert(
                format!(
                    "host/backups/progress-v1-{}.json",
                    assets::sha256(old.as_bytes()).unwrap()
                )
                .into(),
                Entry::File(old.as_bytes().to_vec()),
            );
        }
        let files: Vec<_> = fs::read_dir(self.file("backups"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("material-commit-")
            })
            .collect();
        assert_eq!(files.len(), 1);
        assert_eq!(fs::read(&files[0]).unwrap(), raw);
        expected.insert(
            files[0].strip_prefix(&self.temp.0).unwrap().into(),
            Entry::File(raw.to_vec()),
        );
        assert_eq!(ledger(&self.temp.0), expected);
        commit::recover(&self.storage.dir).unwrap();
        assert_eq!(ledger(&self.temp.0), expected);
    }
    fn reject(&self) {
        let before = ledger(&self.temp.0);
        for _ in 0..2 {
            assert!(commit::recover(&self.storage.dir).is_err());
            assert_eq!(ledger(&self.temp.0), before);
        }
    }
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn p01_special_adoption_four_states_preserves_old_v1_and_original_envelope() {
    isolated(
        "p01_special_adoption_four_states_preserves_old_v1_and_original_envelope",
        8,
        |mode| {
            let f = F::new();
            let old = if mode >= 4 { None } else { Some(V1) };
            let next = progress(Some(&f.a), "next");
            let raw = special(
                &transaction(old, &next, false),
                None,
                Some(&f.a),
                Some(&f.a),
            );
            f.seed(old, &next, mode % 4, &raw);
            let before = ledger(&f.temp.0);
            commit::recover(&f.storage.dir).expect("dedicated restore must replay");
            f.done(before, old, &next, &raw, old.is_some());
        },
    );
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn p02_special_none_and_keepcurrent_do_not_erase_existing_history() {
    isolated(
        "p02_special_none_and_keepcurrent_do_not_erase_existing_history",
        2,
        |mode| {
            let f = F::new();
            let base = if mode == 0 { None } else { Some(&f.a) };
            let old = progress(base, "old");
            let next = progress(base, "next");
            let raw = special(&transaction(Some(&old), &next, false), base, None, base);
            f.seed(Some(&old), &next, 0, &raw);
            let before = ledger(&f.temp.0);
            commit::recover(&f.storage.dir).unwrap();
            f.done(before, Some(&old), &next, &raw, false);
        },
    );
}

#[test]
fn p03_legacy_array_object_wire1_exact_replay_is_compatible() {
    isolated(
        "p03_legacy_array_object_wire1_exact_replay_is_compatible",
        8,
        |mode| {
            let f = F::new();
            let next = V1.replace("old", "next");
            let raw = format!(" {}\r\n", transaction(Some(V1), &next, mode >= 4)).into_bytes();
            f.seed(Some(V1), &next, mode % 4, &raw);
            let before = ledger(&f.temp.0);
            commit::recover(&f.storage.dir).unwrap();
            f.done(before, Some(V1), &next, &raw, false);
        },
    );
}

#[test]
fn p04_legacy_array_object_cannot_grant_root_change_authority() {
    isolated(
        "p04_legacy_array_object_cannot_grant_root_change_authority",
        8,
        |mode| {
            let f = F::new();
            let a = progress(Some(&f.a), "old");
            let b = progress(Some(&f.b), "next");
            let none = progress(None, "none");
            let (old, next) = match mode % 4 {
                0 => (None, a.as_str()),
                1 => (Some(a.as_str()), none.as_str()),
                2 => (Some(a.as_str()), b.as_str()),
                _ => (Some(V1), a.as_str()),
            };
            let raw = transaction(old, next, mode >= 4).into_bytes();
            f.seed(old, next, 3, &raw);
            f.reject();
        },
    );
}

#[test]
fn p05_reserved_mixed_duplicate_and_positional_special_wire_cannot_fall_back() {
    isolated(
        "p05_reserved_mixed_duplicate_and_positional_special_wire_cannot_fall_back",
        10,
        |mode| {
            let f = F::new();
            let old = progress(None, "old");
            let next = progress(None, "next");
            let tx = transaction(Some(&old), &next, false);
            let base = special(&tx, None, None, None);
            let raw=match mode{0..=3=>{let key=["version","kind","transaction","history"][mode];format!("{{\"{key}\":null,{}",&tx[1..]).into_bytes()},4=>String::from_utf8(base.clone()).unwrap().replace("\"version\":2","\"version\":2,\"version\":2").into_bytes(),5=>special(&transaction(Some(&old),&next,true),None,None,None),6=>format!("[2,\"history_restore\",{tx},{{\"base\":null,\"incoming\":null,\"next\":null}}]").into_bytes(),7=>String::from_utf8(base.clone()).unwrap().replace("\"incoming\":null,","").into_bytes(),8=>String::from_utf8(base.clone()).unwrap().replace("\"next\":null","\"next\":null,\"extra\":0").into_bytes(),_=>{let mut v=base;v.extend_from_slice(b"{}");v}};
            f.seed(Some(&old), &next, 0, &raw);
            f.reject();
        },
    );
}

#[test]
fn p06_legacy_bad_array_lengths_and_types_reject_without_changes() {
    isolated(
        "p06_legacy_bad_array_lengths_and_types_reject_without_changes",
        4,
        |mode| {
            let f = F::new();
            let raw = [
                r#"[null,null,"deck"]"#,
                r#"[null,null,"deck","progress",null]"#,
                r#"[null,null,1,"progress"]"#,
                r#"[{},null,"deck","progress"]"#,
            ][mode];
            f.seed(Some(V1), V1, 0, raw.as_bytes());
            f.reject();
        },
    );
}

#[cfg(feature = "early-trial")]
#[test]
fn p07_early_trial_direct_public_recover_rejects_dedicated_none_and_history() {
    isolated(
        "p07_early_trial_direct_public_recover_rejects_dedicated_none_and_history",
        2,
        |mode| {
            let f = F::new();
            let r = if mode == 0 { None } else { Some(&f.a) };
            let old = progress(None, "old");
            let next = progress(r, "next");
            let raw = special(&transaction(Some(&old), &next, false), None, r, r);
            f.seed(Some(&old), &next, 0, &raw);
            f.reject();
        },
    );
}

#[cfg(not(feature = "early-trial"))]
#[test]
fn p08_legacy_same_history_root_keeps_object_and_array_compatibility() {
    isolated(
        "p08_legacy_same_history_root_keeps_object_and_array_compatibility",
        2,
        |mode| {
            let f = F::new();
            let old = progress(Some(&f.a), "old");
            let next = progress(Some(&f.a), "next");
            let raw = transaction(Some(&old), &next, mode == 1).into_bytes();
            f.seed(Some(&old), &next, 0, &raw);
            let before = ledger(&f.temp.0);
            commit::recover(&f.storage.dir).unwrap();
            f.done(before, Some(&old), &next, &raw, false);
        },
    );
}

#[test]
fn p09_legacy_missing_or_null_old_fields_replay_from_verified_absence() {
    isolated(
        "p09_legacy_missing_or_null_old_fields_replay_from_verified_absence",
        3,
        |mode| {
            let f = F::new();
            let next = V1.replace("old", "next");
            let raw = match mode {
                0 => format!(
                    "{{\"deck\":{},\"progress\":{}}}",
                    q(model::BUILTIN_DECK),
                    q(&next)
                ),
                1 => format!(
                    "{{\"old_deck\":null,\"old_progress\":null,\"deck\":{},\"progress\":{}}}",
                    q(model::BUILTIN_DECK),
                    q(&next)
                ),
                _ => format!("[null,null,{},{}]", q(model::BUILTIN_DECK), q(&next)),
            }
            .into_bytes();
            f.seed(None, &next, 0, &raw);
            fs::remove_file(f.file("custom.tsv")).unwrap();
            assert!(!f.file("custom.tsv").exists() && !f.file("progress.json").exists());
            let before = ledger(&f.temp.0);
            commit::recover(&f.storage.dir).unwrap();
            f.done(before, None, &next, &raw, false);
        },
    );
}
