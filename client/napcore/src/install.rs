use alloc::string::{String, ToString};
use alloc::vec::Vec;
use crate::sys::Sys;
use crate::net::{http_get, split_base};
use crate::json::parse;
use crate::sha256::sha256_hex;
use crate::zip::read_store_zip;
use crate::db::{Record, find, save, mkdirs};

// ---------------------------------------------------------------------------
// Internal types
// ---------------------------------------------------------------------------

struct Meta {
    kind: String,
    latest: String,
    releases: Vec<Rel>,
}

struct Rel {
    version: String,
    url: String,
    sha256: String,
    deps: Vec<String>,
}

// ---------------------------------------------------------------------------
// repo_base
// ---------------------------------------------------------------------------

pub(crate) fn repo_base<S: Sys>(sys: &S) -> String {
    if let Some(v) = sys.getenv("NAP_REPO") {
        let trimmed = v.trim().to_string();
        if trimmed.starts_with("http://") {
            return trimmed;
        }
    }
    if let Some(bytes) = sys.read_file("/disks/main/nanos/config/nap.conf") {
        if let Ok(s) = core::str::from_utf8(&bytes) {
            let trimmed = s.trim().to_string();
            if trimmed.starts_with("http://") {
                return trimmed;
            }
        }
    }
    String::from("http://10.0.2.2:8000")
}

// ---------------------------------------------------------------------------
// fetch_meta
// ---------------------------------------------------------------------------

fn fetch_meta<S: Sys>(sys: &S, name: &str) -> Result<Meta, &'static str> {
    let base = repo_base(sys);
    let (host, port) = split_base(&base)?;
    let path = alloc::format!("/api/v1/packages/{}/", name);
    let resp = http_get(sys, &host, port, &path, &host)?;
    if resp.status == 404 {
        return Err("install: package not found");
    }
    if resp.status != 200 {
        return Err("install: server error");
    }
    let s = core::str::from_utf8(&resp.body).map_err(|_| "install: server error")?;
    let json = parse(s).map_err(|_| "install: server error")?;

    let kind = json.get("kind")
        .and_then(|v| v.as_str())
        .ok_or("install: server error")?
        .to_string();
    let latest = json.get("latest")
        .and_then(|v| v.as_str())
        .ok_or("install: server error")?
        .to_string();
    let rels_arr = json.get("releases")
        .and_then(|v| v.as_arr())
        .ok_or("install: server error")?;

    let mut releases = Vec::new();
    for rel in rels_arr {
        let version = rel.get("version")
            .and_then(|v| v.as_str())
            .ok_or("install: server error")?
            .to_string();
        let url = rel.get("url")
            .and_then(|v| v.as_str())
            .ok_or("install: server error")?
            .to_string();
        let sha256 = rel.get("sha256")
            .and_then(|v| v.as_str())
            .ok_or("install: server error")?
            .to_string();
        let deps = rel.get("deps")
            .and_then(|v| v.as_arr())
            .unwrap_or(&[])
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        releases.push(Rel { version, url, sha256, deps });
    }

    Ok(Meta { kind, latest, releases })
}

// ---------------------------------------------------------------------------
// pick
// ---------------------------------------------------------------------------

fn pick<'a>(meta: &'a Meta, version: Option<&str>) -> Option<&'a Rel> {
    match version {
        Some(v) => meta.releases.iter().find(|r| r.version == v),
        None => meta.releases.iter().find(|r| r.version == meta.latest),
    }
}

// ---------------------------------------------------------------------------
// target
// ---------------------------------------------------------------------------

/// Returns `(write_path, Option<(symlink_linkpath, symlink_target_string)>)`.
///
/// For `app` kind the binary `<name>.nxe` also gets a link-farm entry:
///   linkpath  = `/disks/main/bin/<name>.nxe`
///   target    = `/apps/<name>/<name>.nxe`  (partition-root-relative)
fn target(kind: &str, name: &str, fname: &str) -> (String, Option<(String, String)>) {
    match kind {
        "app" => {
            let write_path = alloc::format!("/disks/main/apps/{}/{}", name, fname);
            let expected_bin = alloc::format!("{}.nxe", name);
            let link = if fname == expected_bin {
                let linkpath = alloc::format!("/disks/main/bin/{}.nxe", name);
                let link_target = alloc::format!("/apps/{}/{}.nxe", name, name);
                Some((linkpath, link_target))
            } else {
                None
            };
            (write_path, link)
        }
        "sys" => (alloc::format!("/disks/main/nanos/bin/{}", fname), None),
        "lib" => (alloc::format!("/disks/main/nanos/lib/{}", fname), None),
        _ => (alloc::format!("/disks/main/apps/{}/{}", name, fname), None),
    }
}

// ---------------------------------------------------------------------------
// parent_dir
// ---------------------------------------------------------------------------

fn parent_dir(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(i) => &path[..i],
        None => ".",
    }
}

// ---------------------------------------------------------------------------
// install
// ---------------------------------------------------------------------------

pub fn install<S: Sys>(
    sys: &S,
    name: &str,
    version: Option<&str>,
    force: bool,
    records: &mut Vec<Record>,
    inflight: &mut Vec<String>,
) -> Result<(), &'static str> {
    // 1. Cycle detection
    if inflight.iter().any(|n| n == name) {
        return Err("install: dependency cycle");
    }

    // 2. Fetch metadata and pick release
    let meta = fetch_meta(sys, name)?;
    let rel = pick(&meta, version).ok_or("install: version not found")?;

    // Clone everything we need before rel's lifetime ends
    let rel_version = rel.version.clone();
    let rel_url = rel.url.clone();
    let rel_sha256 = rel.sha256.clone();
    let rel_deps = rel.deps.clone();
    let meta_kind = meta.kind.clone();

    // 3. Already installed at this version?
    if let Some(rec) = find(records, name) {
        if rec.version == rel_version && !force {
            let msg = alloc::format!("nap: {} already installed\n", name);
            sys.out(msg.as_bytes());
            return Ok(());
        }
    }

    // 4. Install missing dependencies
    inflight.push(name.to_string());
    for dep in &rel_deps {
        if find(records, dep).is_none() {
            install(sys, dep, None, false, records, inflight)?;
        }
    }
    inflight.retain(|n| n != name);

    // 5. Download archive and verify sha256 (nothing written until verified)
    let (host, port) = split_base(&rel_url)?;
    let url_path: String = {
        let rest = rel_url.strip_prefix("http://").unwrap_or(&rel_url);
        match rest.find('/') {
            Some(i) => rest[i..].to_string(),
            None => String::from("/"),
        }
    };
    let arch_resp = http_get(sys, &host, port, &url_path, &host)?;
    if arch_resp.status != 200 {
        return Err("install: archive download failed");
    }
    if sha256_hex(&arch_resp.body) != rel_sha256 {
        return Err("install: sha256 mismatch");
    }

    // 6. Extract and write — rollback on any write failure
    let entries = read_store_zip(&arch_resp.body)?;
    let mut written: Vec<String> = Vec::new();

    for entry in &entries {
        let (write_path, link_opt) = target(&meta_kind, name, &entry.name);
        mkdirs(sys, parent_dir(&write_path));

        if let Err(e) = sys.write_file(&write_path, &entry.data) {
            for p in &written {
                sys.unlink(p);
            }
            return Err(e);
        }
        written.push(write_path.clone());

        if let Some((linkpath, link_target)) = link_opt {
            mkdirs(sys, "/disks/main/bin");
            sys.unlink(&linkpath); // clear stale symlink
            if let Err(e) = sys.symlink(&link_target, &linkpath) {
                for p in &written { sys.unlink(p); }
                return Err(e);
            }
            written.push(linkpath);
        }
    }

    // 7. Update records and persist
    records.retain(|r| r.name != name);
    records.push(Record {
        name: name.to_string(),
        version: rel_version.clone(),
        kind: meta_kind,
        files: written,
        deps: rel_deps,
    });
    save(sys, records)?;

    let msg = alloc::format!("nap: installed {}@{}\n", name, rel_version);
    sys.out(msg.as_bytes());
    Ok(())
}

// ---------------------------------------------------------------------------
// remove
// ---------------------------------------------------------------------------

pub fn remove<S: Sys>(
    sys: &S,
    name: &str,
    force: bool,
    records: &mut Vec<Record>,
) -> Result<(), &'static str> {
    if find(records, name).is_none() {
        return Err("nap: not installed");
    }

    if !force {
        let has_dep = records.iter().any(|r| {
            r.name != name && r.deps.iter().any(|d| d == name)
        });
        if has_dep {
            return Err("nap: other packages depend on this (use --force)");
        }
    }

    let files: Vec<String> = find(records, name)
        .map(|r| r.files.clone())
        .unwrap_or_default();

    for f in &files {
        sys.unlink(f);
    }

    records.retain(|r| r.name != name);
    save(sys, records)?;

    let msg = alloc::format!("nap: removed {}\n", name);
    sys.out(msg.as_bytes());
    Ok(())
}

// ---------------------------------------------------------------------------
// upgrade
// ---------------------------------------------------------------------------

pub fn upgrade<S: Sys>(
    sys: &S,
    name: Option<&str>,
    records: &mut Vec<Record>,
) -> Result<(), &'static str> {
    let names: Vec<String> = match name {
        Some(n) => alloc::vec![n.to_string()],
        None => records.iter().map(|r| r.name.clone()).collect(),
    };

    for n in &names {
        let meta = fetch_meta(sys, n)?;
        let current = find(records, n)
            .map(|r| r.version.clone())
            .unwrap_or_default();
        if meta.latest != current {
            install(sys, n, Some(&meta.latest), true, records, &mut alloc::vec::Vec::new())?;
        } else {
            let msg = alloc::format!("nap: {} up to date\n", n);
            sys.out(msg.as_bytes());
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// list
// ---------------------------------------------------------------------------

pub fn list<S: Sys>(sys: &S, records: &[Record]) {
    if records.is_empty() {
        sys.out(b"no packages installed\n");
        return;
    }
    for r in records {
        let line = alloc::format!("{}  {}  ({})\n", r.name, r.version, r.kind);
        sys.out(line.as_bytes());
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

    // -----------------------------------------------------------------------
    // Test helpers
    // -----------------------------------------------------------------------

    /// Build a STORE-only ZIP (same algorithm as zip.rs tests).
    fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf: Vec<u8> = Vec::new();
        let mut central: Vec<u8> = Vec::new();
        let mut offsets: Vec<u32> = Vec::new();

        for (name, data) in files {
            offsets.push(buf.len() as u32);
            // local file header sig + fixed fields (method=0)
            buf.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            buf.extend_from_slice(&0u32.to_le_bytes()); // crc
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes()); // comp size
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes()); // uncomp size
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
            central.extend_from_slice(&[0, 0]); // extra len
            central.extend_from_slice(&[0, 0]); // comment len
            central.extend_from_slice(&[0, 0]); // disk start
            central.extend_from_slice(&[0, 0]); // internal attrs
            central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            central.extend_from_slice(&offsets[i].to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }

        let cd_off = buf.len() as u32;
        let cd_size = central.len() as u32;
        buf.extend_from_slice(&central);

        // EOCD
        buf.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_off.to_le_bytes());
        buf.extend_from_slice(&[0, 0]);
        buf
    }

    /// Build a raw HTTP response byte string.
    fn http_resp(status: u16, reason: &str, body: &[u8]) -> Vec<u8> {
        let mut r = alloc::format!("HTTP/1.1 {} {}\r\n\r\n", status, reason).into_bytes();
        r.extend_from_slice(body);
        r
    }

    /// Register a package's metadata + archive with FakeSys.
    ///
    /// `files` is the list of (filename, content) pairs to put in the ZIP.
    /// `deps` is the list of dependency names.
    fn setup_pkg(
        sys: &FakeSys,
        name: &str,
        kind: &str,
        version: &str,
        files: &[(&str, &[u8])],
        deps: &[&str],
    ) {
        let zip_data = make_zip(files);
        let hash = sha256_hex(&zip_data);
        let archive_path = alloc::format!("/media/{}-{}.zip", name, version);
        let archive_url = alloc::format!("http://10.0.2.2:8000{}", archive_path);

        // Build deps JSON array
        let mut deps_str = String::from("[");
        for (i, d) in deps.iter().enumerate() {
            if i > 0 {
                deps_str.push(',');
            }
            deps_str.push('"');
            deps_str.push_str(d);
            deps_str.push('"');
        }
        deps_str.push(']');

        let meta_json = alloc::format!(
            concat!(
                r#"{{"name":"{}","kind":"{}","summary":"test","latest":"{}","#,
                r#""releases":[{{"version":"{}","url":"{}","sha256":"{}","size":{},"deps":{}}}]}}"#
            ),
            name, kind, version,
            version, archive_url, hash, zip_data.len(), deps_str
        );

        let meta_path = alloc::format!("/api/v1/packages/{}/", name);
        sys.with_response(&meta_path, &http_resp(200, "OK", meta_json.as_bytes()));
        sys.with_response(&archive_path, &http_resp(200, "OK", &zip_data));
    }

    // -----------------------------------------------------------------------
    // repo_base
    // -----------------------------------------------------------------------

    #[test]
    fn repo_base_default() {
        let sys = FakeSys::new();
        assert_eq!(repo_base(&sys), "http://10.0.2.2:8000");
    }

    #[test]
    fn repo_base_env_override() {
        let sys = FakeSys::new();
        sys.set_env("NAP_REPO", "http://my.repo:9999");
        assert_eq!(repo_base(&sys), "http://my.repo:9999");
    }

    #[test]
    fn repo_base_conf_file_override() {
        let sys = FakeSys::new();
        sys.seed_file("/disks/main/nanos/config/nap.conf", b"http://conf.repo:1234\n");
        assert_eq!(repo_base(&sys), "http://conf.repo:1234");
    }

    #[test]
    fn repo_base_env_takes_precedence_over_conf() {
        let sys = FakeSys::new();
        sys.set_env("NAP_REPO", "http://env.repo");
        sys.seed_file("/disks/main/nanos/config/nap.conf", b"http://conf.repo");
        assert_eq!(repo_base(&sys), "http://env.repo");
    }

    #[test]
    fn repo_base_invalid_env_falls_through_to_conf() {
        let sys = FakeSys::new();
        sys.set_env("NAP_REPO", "ftp://invalid");
        sys.seed_file("/disks/main/nanos/config/nap.conf", b"http://conf.repo");
        assert_eq!(repo_base(&sys), "http://conf.repo");
    }

    #[test]
    fn repo_base_invalid_conf_falls_through_to_default() {
        let sys = FakeSys::new();
        sys.seed_file("/disks/main/nanos/config/nap.conf", b"ftp://nope");
        assert_eq!(repo_base(&sys), "http://10.0.2.2:8000");
    }

    // -----------------------------------------------------------------------
    // install: happy path — app kind, single file
    // -----------------------------------------------------------------------

    #[test]
    fn install_app_writes_file_and_symlink() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "hello", "app", "1.0.0", &[("hello.nxe", b"BINARY")], &[]);

        let mut records = Vec::new();
        install(&sys, "hello", None, false, &mut records, &mut Vec::new()).unwrap();

        assert!(sys.written("/disks/main/apps/hello/hello.nxe").is_some());

        let links = sys.links.borrow();
        // Pre-format the debug string so the Deref is NOT inside the assert's panic arm.
        let links_dbg = alloc::format!("{:?}", &*links);
        assert!(links.iter().any(|(tgt, lp)| {
            tgt == "/apps/hello/hello.nxe" && lp == "/disks/main/bin/hello.nxe"
        }), "expected symlink not found; links = {}", links_dbg);
        drop(links);

        assert_eq!(records.len(), 1);
        assert_eq!(records[0].name, "hello");
        assert_eq!(records[0].version, "1.0.0");
        assert_eq!(records[0].kind, "app");
        assert!(sys.stdout_str().contains("installed hello@1.0.0"));
    }

    // -----------------------------------------------------------------------
    // install: sys kind — written to nanos/bin, no symlink
    // -----------------------------------------------------------------------

    #[test]
    fn install_sys_kind_no_symlink() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "mydrv", "sys", "1.0.0", &[("mydrv.bin", b"DRIVER")], &[]);

        let mut records = Vec::new();
        install(&sys, "mydrv", None, false, &mut records, &mut Vec::new()).unwrap();

        assert!(sys.written("/disks/main/nanos/bin/mydrv.bin").is_some());
        assert!(sys.links.borrow().is_empty(), "sys kind must not create symlinks");
    }

    // -----------------------------------------------------------------------
    // install: lib kind — written to nanos/lib, no symlink
    // -----------------------------------------------------------------------

    #[test]
    fn install_lib_kind_no_symlink() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "libfoo", "lib", "2.0.0", &[("libfoo.so", b"LIBDATA")], &[]);

        let mut records = Vec::new();
        install(&sys, "libfoo", None, false, &mut records, &mut Vec::new()).unwrap();

        assert!(sys.written("/disks/main/nanos/lib/libfoo.so").is_some());
        assert!(sys.links.borrow().is_empty(), "lib kind must not create symlinks");
    }

    // -----------------------------------------------------------------------
    // install: multi-file app — only <name>.nxe gets a symlink
    // -----------------------------------------------------------------------

    #[test]
    fn install_multifile_app_only_binary_gets_symlink() {
        let sys = FakeSys::new();
        setup_pkg(
            &sys, "doom", "app", "1.0.0",
            &[("doom.nxe", b"BINARY"), ("doom1.wad", b"WADDATA")],
            &[],
        );

        let mut records = Vec::new();
        install(&sys, "doom", None, false, &mut records, &mut Vec::new()).unwrap();

        assert!(sys.written("/disks/main/apps/doom/doom.nxe").is_some());
        assert!(sys.written("/disks/main/apps/doom/doom1.wad").is_some());

        let links = sys.links.borrow();
        assert_eq!(links.len(), 1, "expected exactly one symlink");
        assert_eq!(links[0].0, "/apps/doom/doom.nxe");
        assert_eq!(links[0].1, "/disks/main/bin/doom.nxe");
    }

    // -----------------------------------------------------------------------
    // install: dependency — "a" deps ["b"]; b installed first
    // -----------------------------------------------------------------------

    #[test]
    fn install_dep_installed_first() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "b", "lib", "1.0.0", &[("b.so", b"BDATA")], &[]);
        setup_pkg(&sys, "a", "app", "1.0.0", &[("a.nxe", b"ABINARY")], &["b"]);

        let mut records = Vec::new();
        install(&sys, "a", None, false, &mut records, &mut Vec::new()).unwrap();

        assert!(find(&records, "a").is_some(), "a not in records");
        assert!(find(&records, "b").is_some(), "b not in records");

        let b_pos = records.iter().position(|r| r.name == "b").unwrap();
        let a_pos = records.iter().position(|r| r.name == "a").unwrap();
        assert!(b_pos < a_pos, "b must be inserted before a");
    }

    // -----------------------------------------------------------------------
    // install: dep already installed — skipped (no re-fetch)
    // -----------------------------------------------------------------------

    #[test]
    fn install_dep_already_installed_skipped() {
        let sys = FakeSys::new();
        // "a" depends on "b"; only "a" has a registered response — if "b" is
        // fetched it would return 404 → error.  Install must skip it.
        setup_pkg(&sys, "a", "app", "1.0.0", &[("a.nxe", b"A")], &["b"]);

        let mut records = alloc::vec![Record {
            name: "b".to_string(),
            version: "1.0.0".to_string(),
            kind: "lib".to_string(),
            files: Vec::new(),
            deps: Vec::new(),
        }];

        install(&sys, "a", None, false, &mut records, &mut Vec::new()).unwrap();
        assert!(find(&records, "a").is_some());
        assert!(find(&records, "b").is_some());
    }

    // -----------------------------------------------------------------------
    // install: dependency cycle → Err
    // -----------------------------------------------------------------------

    #[test]
    fn install_cycle_detected() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "a", "app", "1.0.0", &[("a.nxe", b"A")], &["b"]);
        setup_pkg(&sys, "b", "app", "1.0.0", &[("b.nxe", b"B")], &["a"]);

        let mut records = Vec::new();
        let err = install(&sys, "a", None, false, &mut records, &mut Vec::new())
            .unwrap_err();
        assert_eq!(err, "install: dependency cycle");
    }

    // -----------------------------------------------------------------------
    // install: already installed same version, !force → no-op
    // -----------------------------------------------------------------------

    #[test]
    fn install_already_installed_no_force_is_noop() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "hello", "app", "1.0.0", &[("hello.nxe", b"BIN")], &[]);

        let mut records = alloc::vec![Record {
            name: "hello".to_string(),
            version: "1.0.0".to_string(),
            kind: "app".to_string(),
            files: alloc::vec!["/disks/main/apps/hello/hello.nxe".to_string()],
            deps: Vec::new(),
        }];

        install(&sys, "hello", None, false, &mut records, &mut Vec::new()).unwrap();
        assert!(sys.stdout_str().contains("nap: hello already installed"));
        assert_eq!(records.len(), 1);
    }

    // -----------------------------------------------------------------------
    // install: already installed same version, force → reinstalls
    // -----------------------------------------------------------------------

    #[test]
    fn install_already_installed_force_reinstalls() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "hello", "app", "1.0.0", &[("hello.nxe", b"NEWBIN")], &[]);

        let mut records = alloc::vec![Record {
            name: "hello".to_string(),
            version: "1.0.0".to_string(),
            kind: "app".to_string(),
            files: alloc::vec!["/disks/main/apps/hello/hello.nxe".to_string()],
            deps: Vec::new(),
        }];

        install(&sys, "hello", None, true, &mut records, &mut Vec::new()).unwrap();
        assert!(sys.stdout_str().contains("installed hello@1.0.0"));
        assert_eq!(
            sys.written("/disks/main/apps/hello/hello.nxe").unwrap(),
            b"NEWBIN"
        );
    }

    // -----------------------------------------------------------------------
    // install: sha256 mismatch → Err, NO files written
    // -----------------------------------------------------------------------

    #[test]
    fn install_sha256_mismatch_no_files_written() {
        let sys = FakeSys::new();
        let zip_data = make_zip(&[("bad.nxe", b"DATA")]);
        let archive_path = "/media/bad-1.0.0.zip";

        // Metadata carries a wrong sha256
        let meta_json = alloc::format!(
            concat!(
                r#"{{"name":"bad","kind":"app","summary":"t","latest":"1.0.0","#,
                r#""releases":[{{"version":"1.0.0","url":"http://10.0.2.2:8000{}","#,
                r#""sha256":"{}","size":0,"deps":[]}}]}}"#
            ),
            archive_path,
            "deadbeef00000000000000000000000000000000000000000000000000000000"
        );
        sys.with_response(
            "/api/v1/packages/bad/",
            &http_resp(200, "OK", meta_json.as_bytes()),
        );
        sys.with_response(archive_path, &http_resp(200, "OK", &zip_data));

        let mut records = Vec::new();
        let err = install(&sys, "bad", None, false, &mut records, &mut Vec::new())
            .unwrap_err();
        assert_eq!(err, "install: sha256 mismatch");
        // files map must be empty — nothing was written
        assert!(sys.files.borrow().is_empty());
    }

    // -----------------------------------------------------------------------
    // install: 404 metadata → Err("install: package not found")
    // -----------------------------------------------------------------------

    #[test]
    fn install_404_package_not_found() {
        let sys = FakeSys::new();
        // No registered response → FakeSys returns 404
        let mut records = Vec::new();
        let err = install(&sys, "ghost", None, false, &mut records, &mut Vec::new())
            .unwrap_err();
        assert_eq!(err, "install: package not found");
    }

    // -----------------------------------------------------------------------
    // install: non-200 metadata → Err("install: server error")
    // -----------------------------------------------------------------------

    #[test]
    fn install_500_server_error() {
        let sys = FakeSys::new();
        sys.with_response(
            "/api/v1/packages/boom/",
            &http_resp(500, "Internal Server Error", b"oops"),
        );

        let mut records = Vec::new();
        let err = install(&sys, "boom", None, false, &mut records, &mut Vec::new())
            .unwrap_err();
        assert_eq!(err, "install: server error");
    }

    // -----------------------------------------------------------------------
    // install: archive 404 → Err("install: archive download failed")
    // -----------------------------------------------------------------------

    #[test]
    fn install_archive_download_failed() {
        let sys = FakeSys::new();
        // Meta is fine but archive URL returns 404
        let meta_json = concat!(
            r#"{"name":"pkg","kind":"app","summary":"t","latest":"1.0.0","#,
            r#""releases":[{"version":"1.0.0","url":"http://10.0.2.2:8000/media/pkg-1.0.0.zip","#,
            r#""sha256":"aabbcc","size":0,"deps":[]}]}"#
        );
        sys.with_response(
            "/api/v1/packages/pkg/",
            &http_resp(200, "OK", meta_json.as_bytes()),
        );
        // /media/pkg-1.0.0.zip not registered → 404

        let mut records = Vec::new();
        let err = install(&sys, "pkg", None, false, &mut records, &mut Vec::new())
            .unwrap_err();
        assert_eq!(err, "install: archive download failed");
    }

    // -----------------------------------------------------------------------
    // install: specific version selected
    // -----------------------------------------------------------------------

    #[test]
    fn install_specific_version() {
        let sys = FakeSys::new();

        let zip1 = make_zip(&[("hello.nxe", b"V1")]);
        let hash1 = sha256_hex(&zip1);
        let zip2 = make_zip(&[("hello.nxe", b"V2")]);
        let hash2 = sha256_hex(&zip2);

        let meta_json = alloc::format!(
            concat!(
                r#"{{"name":"hello","kind":"app","summary":"t","latest":"2.0.0","#,
                r#""releases":["#,
                r#"{{"version":"1.0.0","url":"http://10.0.2.2:8000/media/hello-1.0.0.zip","sha256":"{}","size":0,"deps":[]}},"#,
                r#"{{"version":"2.0.0","url":"http://10.0.2.2:8000/media/hello-2.0.0.zip","sha256":"{}","size":0,"deps":[]}}"#,
                r#"]}}"#
            ),
            hash1, hash2
        );
        sys.with_response(
            "/api/v1/packages/hello/",
            &http_resp(200, "OK", meta_json.as_bytes()),
        );
        sys.with_response("/media/hello-1.0.0.zip", &http_resp(200, "OK", &zip1));
        sys.with_response("/media/hello-2.0.0.zip", &http_resp(200, "OK", &zip2));

        let mut records = Vec::new();
        install(&sys, "hello", Some("1.0.0"), false, &mut records, &mut Vec::new()).unwrap();
        assert_eq!(records[0].version, "1.0.0");
        assert_eq!(
            sys.written("/disks/main/apps/hello/hello.nxe").unwrap(),
            b"V1"
        );
    }

    // -----------------------------------------------------------------------
    // install: unknown version → Err("install: version not found")
    // -----------------------------------------------------------------------

    #[test]
    fn install_unknown_version() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "hello", "app", "1.0.0", &[("hello.nxe", b"BIN")], &[]);

        let mut records = Vec::new();
        let err = install(&sys, "hello", Some("99.0.0"), false, &mut records, &mut Vec::new())
            .unwrap_err();
        assert_eq!(err, "install: version not found");
    }

    // -----------------------------------------------------------------------
    // install: write failure mid-install → Err + rollback of prior writes
    // -----------------------------------------------------------------------

    #[test]
    fn install_write_failure_rolls_back() {
        let sys = FakeSys::new();
        // Two-file package: first file succeeds, second fails
        setup_pkg(
            &sys, "pkg", "app", "1.0.0",
            &[("pkg.nxe", b"BIN"), ("data.dat", b"DATA")],
            &[],
        );

        // Make the second file fail
        sys.fail_write_paths
            .borrow_mut()
            .push("/disks/main/apps/pkg/data.dat".to_string());

        let mut records = Vec::new();
        let err = install(&sys, "pkg", None, false, &mut records, &mut Vec::new())
            .unwrap_err();
        assert_eq!(err, "write failed: ENOSPC");

        // First file must have been rolled back (unlinked)
        assert!(
            sys.written("/disks/main/apps/pkg/pkg.nxe").is_none(),
            "rolled-back file must be gone"
        );
        // No records persisted
        assert!(records.is_empty());
        // Symlink for the first file must also have been rolled back
        assert!(sys.links.borrow().is_empty());
    }

    // -----------------------------------------------------------------------
    // install: symlink failure mid-install → Err + rollback of written file
    // -----------------------------------------------------------------------

    #[test]
    fn install_symlink_failure_rolls_back() {
        let sys = FakeSys::new();
        // A simple app package: write_file will succeed, but symlink will fail.
        setup_pkg(
            &sys, "hello", "app", "1.0.0",
            &[("hello.nxe", b"BINARY")],
            &[],
        );

        // Arm the symlink failure BEFORE calling install.
        *sys.fail_symlink.borrow_mut() = true;

        let mut records = Vec::new();
        let err = install(&sys, "hello", None, false, &mut records, &mut Vec::new())
            .unwrap_err();
        assert_eq!(err, "symlink failed");

        // The file must have been written and then rolled back (unlinked).
        assert!(
            sys.written("/disks/main/apps/hello/hello.nxe").is_none(),
            "rolled-back file must not be present"
        );
        // No record persisted.
        assert!(records.is_empty(), "no record should be saved after rollback");
    }

    // -----------------------------------------------------------------------
    // remove: success
    // -----------------------------------------------------------------------

    #[test]
    fn remove_success() {
        let sys = FakeSys::new();
        sys.seed_file("/disks/main/apps/hello/hello.nxe", b"BIN");

        let mut records = alloc::vec![Record {
            name: "hello".to_string(),
            version: "1.0.0".to_string(),
            kind: "app".to_string(),
            files: alloc::vec!["/disks/main/apps/hello/hello.nxe".to_string()],
            deps: Vec::new(),
        }];

        remove(&sys, "hello", false, &mut records).unwrap();

        assert!(sys.written("/disks/main/apps/hello/hello.nxe").is_none());
        assert!(records.is_empty());
        assert!(sys.stdout_str().contains("nap: removed hello"));
    }

    // -----------------------------------------------------------------------
    // remove: not installed → Err
    // -----------------------------------------------------------------------

    #[test]
    fn remove_not_installed() {
        let sys = FakeSys::new();
        let mut records: Vec<Record> = Vec::new();
        let err = remove(&sys, "ghost", false, &mut records).unwrap_err();
        assert_eq!(err, "nap: not installed");
    }

    // -----------------------------------------------------------------------
    // remove: has dependent, !force → Err
    // -----------------------------------------------------------------------

    #[test]
    fn remove_refused_when_dependent_exists() {
        let sys = FakeSys::new();
        let mut records = alloc::vec![
            Record {
                name: "lib".to_string(),
                version: "1.0.0".to_string(),
                kind: "lib".to_string(),
                files: Vec::new(),
                deps: Vec::new(),
            },
            Record {
                name: "app".to_string(),
                version: "1.0.0".to_string(),
                kind: "app".to_string(),
                files: Vec::new(),
                deps: alloc::vec!["lib".to_string()],
            },
        ];

        let err = remove(&sys, "lib", false, &mut records).unwrap_err();
        assert_eq!(err, "nap: other packages depend on this (use --force)");
    }

    // -----------------------------------------------------------------------
    // remove: has dependent, force → removes despite dependent
    // -----------------------------------------------------------------------

    #[test]
    fn remove_force_with_dependent() {
        let sys = FakeSys::new();
        let mut records = alloc::vec![
            Record {
                name: "lib".to_string(),
                version: "1.0.0".to_string(),
                kind: "lib".to_string(),
                files: Vec::new(),
                deps: Vec::new(),
            },
            Record {
                name: "app".to_string(),
                version: "1.0.0".to_string(),
                kind: "app".to_string(),
                files: Vec::new(),
                deps: alloc::vec!["lib".to_string()],
            },
        ];

        remove(&sys, "lib", true, &mut records).unwrap();
        assert!(find(&records, "lib").is_none());
        assert!(find(&records, "app").is_some()); // "app" untouched
    }

    // -----------------------------------------------------------------------
    // upgrade: single stale package → installs latest
    // -----------------------------------------------------------------------

    #[test]
    fn upgrade_single_stale() {
        let sys = FakeSys::new();

        let zip = make_zip(&[("hello.nxe", b"V2")]);
        let hash = sha256_hex(&zip);
        let meta_json = alloc::format!(
            concat!(
                r#"{{"name":"hello","kind":"app","summary":"t","latest":"2.0.0","#,
                r#""releases":[{{"version":"2.0.0","url":"http://10.0.2.2:8000/media/hello-2.0.0.zip","sha256":"{}","size":0,"deps":[]}}]}}"#
            ),
            hash
        );
        sys.with_response(
            "/api/v1/packages/hello/",
            &http_resp(200, "OK", meta_json.as_bytes()),
        );
        sys.with_response("/media/hello-2.0.0.zip", &http_resp(200, "OK", &zip));

        let mut records = alloc::vec![Record {
            name: "hello".to_string(),
            version: "1.0.0".to_string(),
            kind: "app".to_string(),
            files: alloc::vec!["/disks/main/apps/hello/hello.nxe".to_string()],
            deps: Vec::new(),
        }];

        upgrade(&sys, Some("hello"), &mut records).unwrap();
        assert_eq!(find(&records, "hello").unwrap().version, "2.0.0");
        assert!(sys.stdout_str().contains("installed hello@2.0.0"));
    }

    // -----------------------------------------------------------------------
    // upgrade: up to date → prints message
    // -----------------------------------------------------------------------

    #[test]
    fn upgrade_up_to_date() {
        let sys = FakeSys::new();
        setup_pkg(&sys, "hello", "app", "1.0.0", &[("hello.nxe", b"BIN")], &[]);

        let mut records = alloc::vec![Record {
            name: "hello".to_string(),
            version: "1.0.0".to_string(),
            kind: "app".to_string(),
            files: alloc::vec!["/disks/main/apps/hello/hello.nxe".to_string()],
            deps: Vec::new(),
        }];

        upgrade(&sys, Some("hello"), &mut records).unwrap();
        assert!(sys.stdout_str().contains("nap: hello up to date"));
        // Still at 1.0.0 — not re-installed
        assert_eq!(find(&records, "hello").unwrap().version, "1.0.0");
    }

    // -----------------------------------------------------------------------
    // upgrade(None): stale upgraded, up-to-date printed
    // -----------------------------------------------------------------------

    #[test]
    fn upgrade_all_mixed() {
        let sys = FakeSys::new();

        // "a": installed 1.0.0, latest 2.0.0 → stale
        let zip_a2 = make_zip(&[("a.nxe", b"A2")]);
        let hash_a2 = sha256_hex(&zip_a2);
        let meta_a = alloc::format!(
            concat!(
                r#"{{"name":"a","kind":"app","summary":"t","latest":"2.0.0","#,
                r#""releases":[{{"version":"2.0.0","url":"http://10.0.2.2:8000/media/a-2.0.0.zip","sha256":"{}","size":0,"deps":[]}}]}}"#
            ),
            hash_a2
        );
        sys.with_response("/api/v1/packages/a/", &http_resp(200, "OK", meta_a.as_bytes()));
        sys.with_response("/media/a-2.0.0.zip", &http_resp(200, "OK", &zip_a2));

        // "b": installed 1.0.0, latest 1.0.0 → up to date
        setup_pkg(&sys, "b", "lib", "1.0.0", &[("b.so", b"B")], &[]);

        let mut records = alloc::vec![
            Record {
                name: "a".to_string(),
                version: "1.0.0".to_string(),
                kind: "app".to_string(),
                files: Vec::new(),
                deps: Vec::new(),
            },
            Record {
                name: "b".to_string(),
                version: "1.0.0".to_string(),
                kind: "lib".to_string(),
                files: Vec::new(),
                deps: Vec::new(),
            },
        ];

        upgrade(&sys, None, &mut records).unwrap();

        assert_eq!(find(&records, "a").unwrap().version, "2.0.0");
        assert_eq!(find(&records, "b").unwrap().version, "1.0.0");
        let out = sys.stdout_str();
        assert!(out.contains("installed a@2.0.0"), "stdout: {:?}", out);
        assert!(out.contains("nap: b up to date"), "stdout: {:?}", out);
    }

    // -----------------------------------------------------------------------
    // list: empty
    // -----------------------------------------------------------------------

    #[test]
    fn list_empty() {
        let sys = FakeSys::new();
        list(&sys, &[]);
        assert_eq!(sys.stdout_str(), "no packages installed\n");
    }

    // -----------------------------------------------------------------------
    // list: non-empty
    // -----------------------------------------------------------------------

    #[test]
    fn list_non_empty() {
        let sys = FakeSys::new();
        let records = alloc::vec![
            Record {
                name: "doom".to_string(),
                version: "1.2.0".to_string(),
                kind: "app".to_string(),
                files: Vec::new(),
                deps: Vec::new(),
            },
            Record {
                name: "libz".to_string(),
                version: "1.0.0".to_string(),
                kind: "lib".to_string(),
                files: Vec::new(),
                deps: Vec::new(),
            },
        ];
        list(&sys, &records);
        let out = sys.stdout_str();
        assert!(out.contains("doom  1.2.0  (app)"), "stdout: {:?}", out);
        assert!(out.contains("libz  1.0.0  (lib)"), "stdout: {:?}", out);
    }

    // -----------------------------------------------------------------------
    // target: unknown kind falls through to catch-all (line 141)
    // -----------------------------------------------------------------------

    #[test]
    fn target_unknown_kind_falls_through() {
        // The `_` arm in target(): any kind that isn't "app", "sys", or "lib"
        let (path, link) = target("data", "mypkg", "mypkg.dat");
        assert_eq!(path, "/disks/main/apps/mypkg/mypkg.dat");
        assert!(link.is_none(), "unknown kind must not produce a symlink");
    }

    // -----------------------------------------------------------------------
    // parent_dir: root-only path and no-slash path (lines 151, 153)
    // -----------------------------------------------------------------------

    #[test]
    fn parent_dir_single_component() {
        // rfind('/') returns Some(0) → return "/"
        assert_eq!(parent_dir("/foo"), "/");
        assert_eq!(parent_dir("/f"), "/");
    }

    #[test]
    fn parent_dir_no_slash() {
        // rfind('/') returns None → return "."
        assert_eq!(parent_dir("noslash"), ".");
        assert_eq!(parent_dir("file.txt"), ".");
    }

    // -----------------------------------------------------------------------
    // repo_base: conf file with non-UTF-8 bytes falls through (line 44)
    // -----------------------------------------------------------------------

    #[test]
    fn repo_base_conf_non_utf8_falls_through() {
        // from_utf8 fails → skip the if-let-Ok block → reach default
        let sys = FakeSys::new();
        sys.seed_file("/disks/main/nanos/config/nap.conf", &[0xFF, 0xFE]);
        assert_eq!(repo_base(&sys), "http://10.0.2.2:8000");
    }

    // -----------------------------------------------------------------------
    // install: archive URL without path component (line 209)
    // -----------------------------------------------------------------------

    #[test]
    fn install_archive_url_no_path_component() {
        // When the archive URL has no '/' after the host, url_path defaults to "/"
        // (line 209: None => String::from("/")).
        // FakeSys returns 404 for "/" → "install: archive download failed".
        let sys = FakeSys::new();
        let meta_json = concat!(
            r#"{"name":"pkg","kind":"app","summary":"t","latest":"1.0.0","#,
            r#""releases":[{"version":"1.0.0","url":"http://10.0.2.2:8000","#,
            r#""sha256":"aabbcc","size":0,"deps":[]}]}"#
        );
        sys.with_response(
            "/api/v1/packages/pkg/",
            &http_resp(200, "OK", meta_json.as_bytes()),
        );
        // "/" is not registered → FakeSys returns 404

        let mut records = Vec::new();
        let err = install(&sys, "pkg", None, false, &mut records, &mut Vec::new())
            .unwrap_err();
        assert_eq!(err, "install: archive download failed");
    }

    // -----------------------------------------------------------------------
    // setup_pkg with multiple deps — exercises deps_str.push(',') (line 439)
    // -----------------------------------------------------------------------

    #[test]
    fn install_pkg_with_two_deps() {
        // Exercises the `if i > 0 { deps_str.push(','); }` branch in setup_pkg.
        let sys = FakeSys::new();
        setup_pkg(&sys, "libfoo", "lib", "1.0.0", &[("libfoo.so", b"FOO")], &[]);
        setup_pkg(&sys, "libbar", "lib", "1.0.0", &[("libbar.so", b"BAR")], &[]);
        setup_pkg(
            &sys, "app", "app", "1.0.0", &[("app.nxe", b"APP")],
            &["libfoo", "libbar"],  // two deps → second dep uses the comma branch
        );

        let mut records = Vec::new();
        install(&sys, "app", None, false, &mut records, &mut Vec::new()).unwrap();
        assert!(find(&records, "app").is_some());
        assert!(find(&records, "libfoo").is_some());
        assert!(find(&records, "libbar").is_some());
    }
}
