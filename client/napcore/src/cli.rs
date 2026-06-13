use alloc::string::String;
use alloc::vec::Vec;
use crate::sys::Sys;
use crate::db;
use crate::install::{install, remove, upgrade, list};

// ---------------------------------------------------------------------------
// Helper
// ---------------------------------------------------------------------------

/// Return the first positional (non-`--`) argument from a slice.
fn positional(args: &[String]) -> Option<&str> {
    args.iter()
        .find(|a| !a.starts_with("--"))
        .map(|s| s.as_str())
}

// ---------------------------------------------------------------------------
// run
// ---------------------------------------------------------------------------

pub fn run<S: Sys>(sys: &S, args: &[String]) -> i32 {
    if args.len() < 2 {
        sys.err(b"usage: nap <install|remove|list|upgrade> [name[@version]] [--force]\n");
        return 2;
    }

    let force = args.iter().any(|a| a == "--force");
    let cmd = args[1].as_str();
    let mut records = db::load(sys);
    let tail = &args[2..];

    let result: Result<(), &'static str> = match cmd {
        "install" => match positional(tail) {
            None => Err("usage: nap install <name[@version]>"),
            Some(pkg) => {
                let (name, version) = match pkg.split_once('@') {
                    Some((n, v)) => (n, Some(v)),
                    None => (pkg, None),
                };
                install(sys, name, version, force, &mut records, &mut Vec::new())
            }
        },

        "remove" => match positional(tail) {
            None => Err("usage: nap remove <name>"),
            Some(name) => remove(sys, name, force, &mut records),
        },

        "list" => {
            list(sys, &records);
            Ok(())
        }

        "upgrade" => {
            let name_opt = positional(tail);
            upgrade(sys, name_opt, &mut records)
        }

        _ => Err("nap: unknown command"),
    };

    match result {
        Ok(()) => 0,
        Err(msg) => {
            sys.err(msg.as_bytes());
            sys.err(b"\n");
            1
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsys::FakeSys;
    use crate::sha256::sha256_hex;
    use crate::db::{Record, save};

    // -----------------------------------------------------------------------
    // Test helpers (mirrored from install.rs tests)
    // -----------------------------------------------------------------------

    /// Build a STORE-only ZIP.
    fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf: Vec<u8> = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        let mut offsets: Vec<u32> = Vec::new();

        for (name, data) in files {
            offsets.push(buf.len() as u32);
            buf.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            buf.extend_from_slice(&0u32.to_le_bytes()); // crc
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
            buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
            buf.extend_from_slice(&[0, 0]); // extra len
            buf.extend_from_slice(name.as_bytes());
            buf.extend_from_slice(data);
        }

        for (i, (name, data)) in files.iter().enumerate() {
            central.extend_from_slice(&[
                0x50, 0x4b, 0x01, 0x02, 20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ]);
            central.extend_from_slice(&0u32.to_le_bytes()); // crc
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0, 0]);
            central.extend_from_slice(&[0, 0]);
            central.extend_from_slice(&[0, 0]);
            central.extend_from_slice(&[0, 0]);
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offsets[i].to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }

        let cd_off = buf.len() as u32;
        let cd_size = central.len() as u32;
        buf.extend_from_slice(&central);

        buf.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_off.to_le_bytes());
        buf.extend_from_slice(&[0, 0]);
        buf
    }

    fn http_resp(status: u16, reason: &str, body: &[u8]) -> Vec<u8> {
        let mut r = alloc::format!("HTTP/1.1 {} {}\r\n\r\n", status, reason).into_bytes();
        r.extend_from_slice(body);
        r
    }

    fn setup_pkg(sys: &FakeSys, name: &str, kind: &str, version: &str, files: &[(&str, &[u8])]) {
        let zip_data = make_zip(files);
        let hash = sha256_hex(&zip_data);
        let archive_path = alloc::format!("/media/{}-{}.zip", name, version);
        let archive_url = alloc::format!("http://10.0.2.2:8000{}", archive_path);

        let meta_json = alloc::format!(
            concat!(
                r#"{{"name":"{}","kind":"{}","summary":"test","latest":"{}","#,
                r#""releases":[{{"version":"{}","url":"{}","sha256":"{}","size":{},"deps":[]}}]}}"#
            ),
            name, kind, version, version, archive_url, hash, zip_data.len()
        );

        let meta_path = alloc::format!("/api/v1/packages/{}/", name);
        sys.with_response(&meta_path, &http_resp(200, "OK", meta_json.as_bytes()));
        sys.with_response(&archive_path, &http_resp(200, "OK", &zip_data));
    }

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| String::from(*s)).collect()
    }

    // -----------------------------------------------------------------------
    // no args → 2, usage on stderr
    // -----------------------------------------------------------------------

    #[test]
    fn no_args_returns_2_with_usage() {
        let sys = FakeSys::new();
        let code = run(&sys, &args(&["nap"]));
        assert_eq!(code, 2);
        assert!(
            sys.stderr_str().contains("usage: nap"),
            "stderr: {:?}", sys.stderr_str()
        );
    }

    #[test]
    fn zero_args_returns_2() {
        let sys = FakeSys::new();
        let code = run(&sys, &[]);
        assert_eq!(code, 2);
        assert!(sys.stderr_str().contains("usage: nap"));
    }

    // -----------------------------------------------------------------------
    // list — empty DB
    // -----------------------------------------------------------------------

    #[test]
    fn list_empty_db_returns_0() {
        let sys = FakeSys::new();
        let code = run(&sys, &args(&["nap", "list"]));
        assert_eq!(code, 0);
        assert!(
            sys.stdout_str().contains("no packages installed"),
            "stdout: {:?}", sys.stdout_str()
        );
    }

    // -----------------------------------------------------------------------
    // install happy path
    // -----------------------------------------------------------------------

    #[test]
    fn install_happy_returns_0_and_writes_file() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "hello", "app", "1.0.0", &[("hello.nxe", b"BINARY")]);

        let code = run(&sys, &args(&["nap", "install", "hello"]));
        assert_eq!(code, 0, "stderr: {:?}", sys.stderr_str());
        assert!(sys.written("/disks/main/apps/hello/hello.nxe").is_some());
        assert!(sys.stdout_str().contains("installed hello@1.0.0"));
    }

    // -----------------------------------------------------------------------
    // install — missing name
    // -----------------------------------------------------------------------

    #[test]
    fn install_missing_name_returns_1_with_usage() {
        let sys = FakeSys::new();
        let code = run(&sys, &args(&["nap", "install"]));
        assert_eq!(code, 1);
        assert!(
            sys.stderr_str().contains("usage: nap install"),
            "stderr: {:?}", sys.stderr_str()
        );
    }

    // -----------------------------------------------------------------------
    // install — only `--force` after install (no positional)
    // -----------------------------------------------------------------------

    #[test]
    fn install_only_flag_is_missing_name() {
        let sys = FakeSys::new();
        let code = run(&sys, &args(&["nap", "install", "--force"]));
        assert_eq!(code, 1);
        assert!(sys.stderr_str().contains("usage: nap install"));
    }

    // -----------------------------------------------------------------------
    // install — name@version parsed correctly
    // -----------------------------------------------------------------------

    #[test]
    fn install_name_at_version_parsed() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "doom", "app", "1.0.0", &[("doom.nxe", b"DOOMBIN")]);

        let code = run(&sys, &args(&["nap", "install", "doom@1.0.0"]));
        assert_eq!(code, 0, "stderr: {:?}", sys.stderr_str());
        assert!(sys.written("/disks/main/apps/doom/doom.nxe").is_some());
        assert!(sys.stdout_str().contains("installed doom@1.0.0"));
    }

    // -----------------------------------------------------------------------
    // install — --force reinstalls existing record
    // -----------------------------------------------------------------------

    #[test]
    fn install_force_reinstalls_existing() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "hello", "app", "1.0.0", &[("hello.nxe", b"NEWBIN")]);

        // Seed the DB with hello already installed at 1.0.0.
        let existing = alloc::vec![Record {
            name: String::from("hello"),
            version: String::from("1.0.0"),
            kind: String::from("app"),
            files: alloc::vec![String::from("/disks/main/apps/hello/hello.nxe")],
            deps: Vec::new(),
        }];
        save(&sys, &existing).unwrap();

        let code = run(&sys, &args(&["nap", "install", "hello", "--force"]));
        assert_eq!(code, 0, "stderr: {:?}", sys.stderr_str());
        assert!(sys.stdout_str().contains("installed hello@1.0.0"));
    }

    // -----------------------------------------------------------------------
    // remove — package not installed → 1, error on stderr
    // -----------------------------------------------------------------------

    #[test]
    fn remove_not_installed_returns_1() {
        let sys = FakeSys::new();
        let code = run(&sys, &args(&["nap", "remove", "x"]));
        assert_eq!(code, 1);
        assert!(
            sys.stderr_str().contains("not installed"),
            "stderr: {:?}", sys.stderr_str()
        );
    }

    // -----------------------------------------------------------------------
    // remove — after installing → 0
    // -----------------------------------------------------------------------

    #[test]
    fn remove_installed_returns_0() {
        let sys = FakeSys::new();

        // Seed the DB with hello installed.
        sys.seed_file("/disks/main/apps/hello/hello.nxe", b"BIN");
        let existing = alloc::vec![Record {
            name: String::from("hello"),
            version: String::from("1.0.0"),
            kind: String::from("app"),
            files: alloc::vec![String::from("/disks/main/apps/hello/hello.nxe")],
            deps: Vec::new(),
        }];
        save(&sys, &existing).unwrap();

        let code = run(&sys, &args(&["nap", "remove", "hello"]));
        assert_eq!(code, 0, "stderr: {:?}", sys.stderr_str());
        assert!(sys.stdout_str().contains("nap: removed hello"));
    }

    // -----------------------------------------------------------------------
    // remove — missing name → 1, usage-remove on stderr
    // -----------------------------------------------------------------------

    #[test]
    fn remove_missing_name_returns_1() {
        let sys = FakeSys::new();
        let code = run(&sys, &args(&["nap", "remove"]));
        assert_eq!(code, 1);
        assert!(
            sys.stderr_str().contains("usage: nap remove"),
            "stderr: {:?}", sys.stderr_str()
        );
    }

    // -----------------------------------------------------------------------
    // upgrade — no name (upgrade-all on empty DB) → 0
    // -----------------------------------------------------------------------

    #[test]
    fn upgrade_no_name_empty_db_returns_0() {
        let sys = FakeSys::new();
        let code = run(&sys, &args(&["nap", "upgrade"]));
        assert_eq!(code, 0, "stderr: {:?}", sys.stderr_str());
    }

    // -----------------------------------------------------------------------
    // upgrade — with name → 0 (up to date)
    // -----------------------------------------------------------------------

    #[test]
    fn upgrade_named_package_up_to_date_returns_0() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "hello", "app", "1.0.0", &[("hello.nxe", b"BIN")]);

        // Seed DB with hello at current latest.
        let existing = alloc::vec![Record {
            name: String::from("hello"),
            version: String::from("1.0.0"),
            kind: String::from("app"),
            files: alloc::vec![String::from("/disks/main/apps/hello/hello.nxe")],
            deps: Vec::new(),
        }];
        save(&sys, &existing).unwrap();

        let code = run(&sys, &args(&["nap", "upgrade", "hello"]));
        assert_eq!(code, 0, "stderr: {:?}", sys.stderr_str());
        assert!(sys.stdout_str().contains("nap: hello up to date"));
    }

    // -----------------------------------------------------------------------
    // upgrade — with name, stale → upgrades → 0
    // -----------------------------------------------------------------------

    #[test]
    fn upgrade_named_package_stale_upgrades() {
        let sys = FakeSys::new();

        // Set up hello with latest = 2.0.0.
        let zip = make_zip(&[("hello.nxe", b"V2")]);
        let hash = sha256_hex(&zip);
        let meta_json = alloc::format!(
            concat!(
                r#"{{"name":"hello","kind":"app","summary":"t","latest":"2.0.0","#,
                r#""releases":[{{"version":"2.0.0","url":"http://10.0.2.2:8000/media/hello-2.0.0.zip","sha256":"{}","size":0,"deps":[]}}]}}"#
            ),
            hash
        );
        sys.with_response("/api/v1/packages/hello/", &http_resp(200, "OK", meta_json.as_bytes()));
        sys.with_response("/media/hello-2.0.0.zip", &http_resp(200, "OK", &zip));

        // Seed DB with hello at 1.0.0 (stale).
        let existing = alloc::vec![Record {
            name: String::from("hello"),
            version: String::from("1.0.0"),
            kind: String::from("app"),
            files: alloc::vec![String::from("/disks/main/apps/hello/hello.nxe")],
            deps: Vec::new(),
        }];
        save(&sys, &existing).unwrap();

        let code = run(&sys, &args(&["nap", "upgrade", "hello"]));
        assert_eq!(code, 0, "stderr: {:?}", sys.stderr_str());
        assert!(sys.stdout_str().contains("installed hello@2.0.0"));
    }

    // -----------------------------------------------------------------------
    // unknown command → 1, "nap: unknown command" on stderr
    // -----------------------------------------------------------------------

    #[test]
    fn unknown_command_returns_1() {
        let sys = FakeSys::new();
        let code = run(&sys, &args(&["nap", "frob"]));
        assert_eq!(code, 1);
        assert!(
            sys.stderr_str().contains("nap: unknown command"),
            "stderr: {:?}", sys.stderr_str()
        );
    }

    // -----------------------------------------------------------------------
    // install error propagation: 404 → 1, error on stderr
    // -----------------------------------------------------------------------

    #[test]
    fn install_404_propagates_to_exit_1() {
        let sys = FakeSys::new();
        // No response registered → FakeSys returns 404.
        let code = run(&sys, &args(&["nap", "install", "ghost"]));
        assert_eq!(code, 1);
        assert!(
            sys.stderr_str().contains("package not found"),
            "stderr: {:?}", sys.stderr_str()
        );
    }
}
