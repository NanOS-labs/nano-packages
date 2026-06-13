use alloc::string::{String, ToString};
use alloc::vec::Vec;
use crate::sys::Sys;
use crate::json::parse;

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

pub const DB_DIR: &str = "/disks/main/nanos/var/nap";
pub const DB_PATH: &str = "/disks/main/nanos/var/nap/installed.json";

// ---------------------------------------------------------------------------
// Record
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Clone)]
pub struct Record {
    pub name: String,
    pub version: String,
    pub kind: String,
    pub files: Vec<String>,
    pub deps: Vec<String>,
}

// ---------------------------------------------------------------------------
// mkdirs
// ---------------------------------------------------------------------------

/// For an absolute path like `/a/b/c`, call `sys.mkdir` on each prefix:
/// `/a`, `/a/b`, `/a/b/c`.
pub fn mkdirs<S: Sys>(sys: &S, path: &str) {
    let bytes = path.as_bytes();
    let mut i = 1; // skip leading '/'
    while i <= bytes.len() {
        if i == bytes.len() || bytes[i] == b'/' {
            // `path[..i]` is the current prefix
            let prefix = &path[..i];
            if !prefix.is_empty() {
                sys.mkdir(prefix);
            }
        }
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// serialize
// ---------------------------------------------------------------------------

fn escape_str(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        match ch {
            '"' => { out.push('\\'); out.push('"'); }
            '\\' => { out.push('\\'); out.push('\\'); }
            '\n' => { out.push('\\'); out.push('n'); }
            '\r' => { out.push('\\'); out.push('r'); }
            '\t' => { out.push('\\'); out.push('t'); }
            other => out.push(other),
        }
    }
    out
}

fn serialize_str_arr(arr: &[String]) -> String {
    let mut out = String::from("[");
    for (i, s) in arr.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&escape_str(s));
        out.push('"');
    }
    out.push(']');
    out
}

pub fn serialize(records: &[Record]) -> String {
    let mut out = String::from("[");
    for (i, r) in records.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"name\":\"");
        out.push_str(&escape_str(&r.name));
        out.push_str("\",\"version\":\"");
        out.push_str(&escape_str(&r.version));
        out.push_str("\",\"kind\":\"");
        out.push_str(&escape_str(&r.kind));
        out.push_str("\",\"files\":");
        out.push_str(&serialize_str_arr(&r.files));
        out.push_str(",\"deps\":");
        out.push_str(&serialize_str_arr(&r.deps));
        out.push('}');
    }
    out.push(']');
    out
}

// ---------------------------------------------------------------------------
// load
// ---------------------------------------------------------------------------

pub fn load<S: Sys>(sys: &S) -> Vec<Record> {
    let bytes = match sys.read_file(DB_PATH) {
        Some(b) => b,
        None => return Vec::new(),
    };
    let s = match core::str::from_utf8(&bytes) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let json = match parse(s) {
        Ok(j) => j,
        Err(_) => return Vec::new(),
    };
    let arr = match json.as_arr() {
        Some(a) => a,
        None => return Vec::new(),
    };

    let mut records = Vec::new();
    for item in arr {
        let name = item.get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let version = item.get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let kind = item.get("kind")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let files = item.get("files")
            .and_then(|v| v.as_arr())
            .unwrap_or(&[])
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        let deps = item.get("deps")
            .and_then(|v| v.as_arr())
            .unwrap_or(&[])
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        records.push(Record { name, version, kind, files, deps });
    }
    records
}

// ---------------------------------------------------------------------------
// save
// ---------------------------------------------------------------------------

pub fn save<S: Sys>(sys: &S, records: &[Record]) -> Result<(), &'static str> {
    mkdirs(sys, DB_DIR);
    let tmp = {
        let mut t = String::from(DB_PATH);
        t.push_str(".tmp");
        t
    };
    let data = serialize(records);
    sys.write_file(&tmp, data.as_bytes())?;
    sys.rename(&tmp, DB_PATH)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// find
// ---------------------------------------------------------------------------

pub fn find<'a>(records: &'a [Record], name: &str) -> Option<&'a Record> {
    records.iter().find(|r| r.name == name)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsys::FakeSys;

    fn make_records() -> Vec<Record> {
        alloc::vec![
            Record {
                name: "doom".to_string(),
                version: "1.2.0".to_string(),
                kind: "app".to_string(),
                files: alloc::vec![
                    "/disks/main/nanos/apps/doom/doom".to_string(),
                    "/disks/main/nanos/bin/doom".to_string(),
                ],
                deps: alloc::vec!["libnw".to_string(), "libz".to_string()],
            },
            Record {
                name: "libz".to_string(),
                version: "1.0.0".to_string(),
                kind: "lib".to_string(),
                files: alloc::vec!["/disks/main/nanos/lib/libz.so".to_string()],
                deps: alloc::vec![],
            },
        ]
    }

    // -----------------------------------------------------------------------
    // serialize / load round-trip
    // -----------------------------------------------------------------------

    #[test]
    fn roundtrip_via_save_and_load() {
        let sys = FakeSys::new();
        let records = make_records();
        save(&sys, &records).unwrap();

        // DB file must exist at DB_PATH
        assert!(sys.read_file(DB_PATH).is_some(), "DB_PATH should exist after save");
        // Tmp file must be gone (renamed away)
        let tmp = alloc::format!("{}.tmp", DB_PATH);
        assert!(sys.read_file(&tmp).is_none(), ".tmp should be gone after save");

        let loaded = load(&sys);
        assert_eq!(loaded, records);
    }

    // -----------------------------------------------------------------------
    // mkdirs
    // -----------------------------------------------------------------------

    #[test]
    fn mkdirs_creates_all_prefixes() {
        let sys = FakeSys::new();
        mkdirs(&sys, "/a/b/c");
        let dirs = sys.dirs.borrow();
        assert!(dirs.contains(&"/a".to_string()));
        assert!(dirs.contains(&"/a/b".to_string()));
        assert!(dirs.contains(&"/a/b/c".to_string()));
    }

    #[test]
    fn mkdirs_single_segment() {
        let sys = FakeSys::new();
        mkdirs(&sys, "/only");
        let dirs = sys.dirs.borrow();
        assert!(dirs.contains(&"/only".to_string()));
    }

    // -----------------------------------------------------------------------
    // load — absent file
    // -----------------------------------------------------------------------

    #[test]
    fn load_absent_returns_empty() {
        let sys = FakeSys::new();
        assert_eq!(load(&sys), alloc::vec![]);
    }

    // -----------------------------------------------------------------------
    // load — garbage file
    // -----------------------------------------------------------------------

    #[test]
    fn load_garbage_returns_empty() {
        let sys = FakeSys::new();
        sys.seed_file(DB_PATH, b"not json");
        assert_eq!(load(&sys), alloc::vec![]);
    }

    // -----------------------------------------------------------------------
    // load — valid JSON but not an array
    // -----------------------------------------------------------------------

    #[test]
    fn load_non_array_returns_empty() {
        let sys = FakeSys::new();
        sys.seed_file(DB_PATH, b"{}");
        assert_eq!(load(&sys), alloc::vec![]);
    }

    // -----------------------------------------------------------------------
    // load — record with missing fields defaults gracefully
    // -----------------------------------------------------------------------

    #[test]
    fn load_missing_fields_defaults_to_empty() {
        let sys = FakeSys::new();
        // Only provide "name"; all other fields absent
        sys.seed_file(DB_PATH, br#"[{"name":"partial"}]"#);
        let loaded = load(&sys);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "partial");
        assert_eq!(loaded[0].version, "");
        assert_eq!(loaded[0].kind, "");
        assert!(loaded[0].files.is_empty());
        assert!(loaded[0].deps.is_empty());
    }

    // -----------------------------------------------------------------------
    // save — read back equals serialize(records); tmp gone
    // -----------------------------------------------------------------------

    #[test]
    fn save_write_content_matches_serialize() {
        let sys = FakeSys::new();
        let records = make_records();
        save(&sys, &records).unwrap();

        let written = sys.read_file(DB_PATH).expect("DB_PATH must exist");
        let expected = serialize(&records);
        assert_eq!(
            core::str::from_utf8(&written).unwrap(),
            expected.as_str()
        );
    }

    // -----------------------------------------------------------------------
    // save — propagates write error
    // -----------------------------------------------------------------------

    #[test]
    fn save_write_error_propagates() {
        let sys = FakeSys::new();
        let tmp = alloc::format!("{}.tmp", DB_PATH);
        sys.fail_write_paths.borrow_mut().push(tmp);
        let result = save(&sys, &make_records());
        assert!(result.is_err());
    }

    // -----------------------------------------------------------------------
    // find — hit and miss
    // -----------------------------------------------------------------------

    #[test]
    fn find_hit() {
        let records = make_records();
        let r = find(&records, "doom");
        assert!(r.is_some());
        assert_eq!(r.unwrap().name, "doom");
    }

    #[test]
    fn find_miss() {
        let records = make_records();
        assert!(find(&records, "nonexistent").is_none());
    }

    // -----------------------------------------------------------------------
    // escaping — name with `"` and `\` round-trips
    // -----------------------------------------------------------------------

    #[test]
    fn escaping_roundtrip() {
        let sys = FakeSys::new();
        let records = alloc::vec![Record {
            name: r#"weird"name\path"#.to_string(),
            version: "1.0.0".to_string(),
            kind: "app".to_string(),
            files: alloc::vec![],
            deps: alloc::vec![],
        }];
        save(&sys, &records).unwrap();
        let loaded = load(&sys);
        assert_eq!(loaded[0].name, r#"weird"name\path"#);
    }

    // -----------------------------------------------------------------------
    // load — non-utf8 bytes returns empty
    // -----------------------------------------------------------------------

    #[test]
    fn load_non_utf8_returns_empty() {
        let sys = FakeSys::new();
        // Invalid UTF-8 sequence
        sys.seed_file(DB_PATH, &[0xFF, 0xFE, 0x00]);
        assert_eq!(load(&sys), alloc::vec![]);
    }

    // -----------------------------------------------------------------------
    // escape_str — \n, \r, \t characters round-trip (lines 57-59)
    // -----------------------------------------------------------------------

    #[test]
    fn escaping_control_chars_roundtrip() {
        let sys = FakeSys::new();
        // Name contains newline, carriage-return, and tab — all must round-trip.
        let records = alloc::vec![Record {
            name: "line\nnewline\rtab\t".to_string(),
            version: "1.0.0".to_string(),
            kind: "app".to_string(),
            files: alloc::vec![],
            deps: alloc::vec![],
        }];
        save(&sys, &records).unwrap();
        let loaded = load(&sys);
        assert_eq!(loaded[0].name, "line\nnewline\rtab\t");
    }
}
