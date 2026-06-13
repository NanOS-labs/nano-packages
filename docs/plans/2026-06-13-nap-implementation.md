# nap Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build `nap` — a brew-style package manager for NanOS: a Rust `no_std` client (`nap.nxe`) that installs ZIP packages over HTTP from a Django+sqlite registry, persisting to the read-write ext disk.

**Architecture:** Two subsystems in one repo. (1) `server/` — Django + DRF + sqlite registry serving package metadata (JSON) + STORE zips. (2) `client/` — a Cargo workspace: `napcore` (pure `no_std`, holds **all** logic generic over a `Sys` trait — sha256, ZIP-STORE, JSON, HTTP, install/deps/db/cli; 100% host-tested) and `nap` (a thin `no_std` staticlib: `RealSys` libc FFI + allocator + panic + `main`, cross-built to `nap.nxe`). NanOS's Makefile builds the client via a `NAP_CLIENT` hook, mirroring the existing `rustform` rule.

**Tech Stack:** Django 5.2 + djangorestframework + coverage; Rust (`no_std`, `core`+`alloc`, target `i686-nanos.json`, `cargo -Z build-std`, `cargo-llvm-cov`); NanOS libc.ndl (BSD sockets + POSIX file I/O); `mknx` → `.nxe`.

**Spec:** `docs/specs/2026-06-13-nap-design.md`. Read it first.

**TEST COVERAGE MANDATE (hard requirement):** 100% line coverage on all host-testable code.
- **Server:** `coverage run --source=registry manage.py test` then `coverage report --fail-under=100`.
- **Client:** all logic lives in `napcore` and is measured with `cargo llvm-cov --fail-under-lines 100`.
- **"Mock the syscalls":** `napcore` is generic over a **`Sys` trait** (filesystem + sockets + env +
  stdout). Tests inject a fake in-memory `Sys`, so install/deps/db/cli/http logic is 100% covered on
  the host. The device crate `nap` is reduced to a thin `RealSys` (real NanOS libc FFI) + `main`
  glue — the ONLY code not unit-covered, verified instead by the QEMU E2E (Phase D).

**The `Sys` trait (the seam where syscalls are mocked):**

```rust
// napcore/src/sys.rs
use alloc::string::String;
use alloc::vec::Vec;

pub trait Sys {
    fn read_file(&self, path: &str) -> Option<Vec<u8>>;
    fn write_file(&self, path: &str, data: &[u8]) -> Result<(), &'static str>;
    fn mkdir(&self, path: &str);                 // single dir; ignore EEXIST
    fn unlink(&self, path: &str);
    fn symlink(&self, target: &str, linkpath: &str) -> Result<(), &'static str>;
    fn rename(&self, from: &str, to: &str) -> Result<(), &'static str>;
    fn tcp_connect(&self, ip: &str, port: u16) -> Result<i32, &'static str>;
    fn sock_send(&self, fd: i32, buf: &[u8]) -> isize;
    fn sock_recv(&self, fd: i32, buf: &mut [u8]) -> isize;
    fn sock_close(&self, fd: i32);
    fn getenv(&self, name: &str) -> Option<String>;
    fn out(&self, s: &[u8]);
    fn err(&self, s: &[u8]);
}
```

All higher-level loops live in `napcore` and are tested against a `FakeSys`. `RealSys` (in `nap`)
implements each leaf with one libc call — trivial passthroughs, excluded from coverage, exercised
by E2E.

**Conventions discovered (do not deviate):**
- Real runtime paths are under **`/disks/main`** (synthetic root). Install targets:
  `app`→`/disks/main/apps/<name>/` + symlink `/disks/main/bin/<name>.nxe`;
  `sys`→`/disks/main/nanos/bin/`; `lib`→`/disks/main/nanos/lib/`.
- The link-farm symlink's **target string is partition-root-relative**: `/apps/<name>/<name>.nxe`
  (NOT `/disks/main/...`) — matches `Makefile:414` (`symlink /bin/$$p.nxe /apps/$$p/$$p.nxe`).
- HTTP-only (no TLS yet). Default repo `http://10.0.2.2:8000` (QEMU host = `10.0.2.2`).
- Socket constants: `AF_INET=2`, `SOCK_STREAM=1`. `struct sockaddr_in` = `{u16 sin_family; u16 sin_port; u32 sin_addr; u8 sin_zero[8]}` (16 bytes, port+addr in network order).
- Client links `libc.ndl` dynamically → uses `DYN_GLUE` (`crt0.o nxhdr.o`), `--need libc.ndl`.

---

## File Structure

```
server/                              Django project
├── manage.py
├── napserver/{settings.py,urls.py,...}
├── .coveragerc
├── registry/
│   ├── models.py serializers.py views.py urls.py admin.py
│   ├── management/commands/pack_bundle.py
│   └── tests/{test_models,test_api,test_pack,test_admin}.py
└── requirements.txt

client/
├── Cargo.toml                       [workspace] members = napcore, nap
├── i686-nanos.json
├── rust-toolchain.toml
├── napcore/                         ALL logic, pure no_std, host-tested to 100%
│   └── src/{lib.rs, sha256.rs, zip.rs, json.rs, http.rs,
│            sys.rs, testsys.rs, net.rs, db.rs, install.rs, cli.rs}
└── nap/                             thin device crate (E2E-only)
    ├── Cargo.toml                   crate-type = ["staticlib"]
    └── src/{lib.rs (main), nanos.rs (RealSys + FFI + allocator + panic)}

(NanOS repo, modified):
~/Projects/NanOS/Makefile            NAP_CLIENT hook + nap.nxe rule; `nap` in USER_PROGS+SYS_PROGS
```

---

# PHASE A — Server (Django + DRF + sqlite)

The server is independently testable (Django test runner + curl). Built first. **A1 is already done**
(Django 5.2.15 + DRF 3.17.1 scaffolded, `manage.py check` clean, `.venv`/`media` git-ignored).

### Task A1: Scaffold the Django project — DONE

Created `server/` with `napserver` project + `registry` app, `requirements.txt`, settings
(`rest_framework`+`registry` apps, `MEDIA_URL/ROOT`, `ALLOWED_HOSTS=["*"]`). Committed.

### Task A2: Models (Package, Release) with auto sha256/size — TDD

**Files:** Modify `server/registry/models.py`; create `server/registry/tests/__init__.py`,
`server/registry/tests/test_models.py`; delete the default `server/registry/tests.py`.

- [ ] **Step 1: Write the failing test** — `server/registry/tests/test_models.py`:

```python
import hashlib
from django.core.files.uploadedfile import SimpleUploadedFile
from django.test import TestCase
from registry.models import Package, Release


class ReleaseModelTest(TestCase):
    def test_save_computes_sha256_and_size(self):
        pkg = Package.objects.create(name="doom", kind="app", summary="the game")
        blob = b"PK\x03\x04 fake-store-zip"
        rel = Release.objects.create(
            package=pkg, version="1.0.0",
            archive=SimpleUploadedFile("doom-1.0.0.zip", blob), deps=["libnw"])
        rel.refresh_from_db()
        self.assertEqual(rel.size, len(blob))
        self.assertEqual(rel.sha256, hashlib.sha256(blob).hexdigest())
        self.assertEqual(rel.deps, ["libnw"])

    def test_latest_returns_most_recent_version(self):
        pkg = Package.objects.create(name="doom", kind="app")
        for v in ("1.0.0", "1.2.0"):
            Release.objects.create(package=pkg, version=v,
                                   archive=SimpleUploadedFile(f"d-{v}.zip", b"x"))
        self.assertEqual(pkg.latest().version, "1.2.0")

    def test_str(self):
        pkg = Package.objects.create(name="doom", kind="app")
        rel = Release.objects.create(package=pkg, version="1.0.0",
                                     archive=SimpleUploadedFile("d.zip", b"x"))
        self.assertEqual(str(pkg), "doom")
        self.assertEqual(str(rel), "doom@1.0.0")

    def test_latest_none_when_empty(self):
        self.assertIsNone(Package.objects.create(name="empty").latest())
```

- [ ] **Step 2: Run to verify it fails** — `cd server && python manage.py test registry.tests.test_models -v2` → FAIL (import error). Delete `server/registry/tests.py` first so the package form takes over.

- [ ] **Step 3: Implement** — `server/registry/models.py`:

```python
import hashlib
from django.db import models

KINDS = [("app", "app"), ("sys", "sys"), ("lib", "lib")]


class Package(models.Model):
    name = models.SlugField(unique=True)
    kind = models.CharField(max_length=8, choices=KINDS, default="app")
    summary = models.CharField(max_length=200, blank=True)

    def latest(self):
        return self.releases.order_by("-created_at", "-id").first()

    def __str__(self):
        return self.name


class Release(models.Model):
    package = models.ForeignKey(Package, related_name="releases", on_delete=models.CASCADE)
    version = models.CharField(max_length=40)
    archive = models.FileField(upload_to="packages/")
    sha256 = models.CharField(max_length=64, blank=True)
    size = models.PositiveIntegerField(default=0)
    deps = models.JSONField(default=list, blank=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        unique_together = [("package", "version")]

    def save(self, *args, **kwargs):
        self.archive.open("rb")
        data = self.archive.read()
        self.sha256 = hashlib.sha256(data).hexdigest()
        self.size = len(data)
        self.archive.seek(0)
        super().save(*args, **kwargs)

    def __str__(self):
        return f"{self.package.name}@{self.version}"
```

- [ ] **Step 4: Migrate + test** — `cd server && python manage.py makemigrations registry && python manage.py test registry.tests.test_models -v2` → PASS (4 tests).

- [ ] **Step 5: Commit** — `git add server && git commit -m "feat(server): Package/Release models with auto sha256+size"`

### Task A3: REST API (package + release detail) — TDD

**Files:** Create `server/registry/serializers.py`, `views.py`, `urls.py`, `tests/test_api.py`;
modify `server/napserver/urls.py`.

- [ ] **Step 1: Write the failing test** — `server/registry/tests/test_api.py`:

```python
from django.core.files.uploadedfile import SimpleUploadedFile
from rest_framework.test import APITestCase
from registry.models import Package, Release
from registry.serializers import ReleaseSerializer


class ApiTest(APITestCase):
    def setUp(self):
        self.pkg = Package.objects.create(name="doom", kind="app", summary="game")
        self.r1 = Release.objects.create(package=self.pkg, version="1.0.0",
            archive=SimpleUploadedFile("doom-1.0.0.zip", b"aaa"), deps=["libnw"])
        self.r2 = Release.objects.create(package=self.pkg, version="1.2.0",
            archive=SimpleUploadedFile("doom-1.2.0.zip", b"bbbb"))

    def test_package_detail_shape(self):
        j = self.client.get("/api/v1/packages/doom/").json()
        self.assertEqual(j["name"], "doom"); self.assertEqual(j["kind"], "app")
        self.assertEqual(j["latest"], "1.2.0"); self.assertEqual(len(j["releases"]), 2)
        rel = next(r for r in j["releases"] if r["version"] == "1.0.0")
        self.assertEqual(rel["deps"], ["libnw"]); self.assertEqual(rel["size"], 3)
        self.assertTrue(rel["url"].endswith(".zip")); self.assertEqual(len(rel["sha256"]), 64)

    def test_release_detail(self):
        self.assertEqual(self.client.get("/api/v1/packages/doom/1.0.0/").json()["version"], "1.0.0")

    def test_unknown_package_404(self):
        self.assertEqual(self.client.get("/api/v1/packages/nope/").status_code, 404)

    def test_unknown_version_404(self):
        self.assertEqual(self.client.get("/api/v1/packages/doom/9.9.9/").status_code, 404)

    def test_serializer_url_without_request_context(self):
        # get_url's no-request branch
        data = ReleaseSerializer(self.r1).data
        self.assertTrue(data["url"].endswith(".zip"))
```

- [ ] **Step 2: Run to verify it fails** — `cd server && python manage.py test registry.tests.test_api -v2` → FAIL (404 everywhere; import error for serializer).

- [ ] **Step 3: serializers** — `server/registry/serializers.py`:

```python
from rest_framework import serializers
from .models import Package, Release


class ReleaseSerializer(serializers.ModelSerializer):
    url = serializers.SerializerMethodField()

    class Meta:
        model = Release
        fields = ["version", "url", "sha256", "size", "deps"]

    def get_url(self, obj):
        request = self.context.get("request")
        url = obj.archive.url
        return request.build_absolute_uri(url) if request else url


class PackageSerializer(serializers.ModelSerializer):
    latest = serializers.SerializerMethodField()
    releases = ReleaseSerializer(many=True)

    class Meta:
        model = Package
        fields = ["name", "kind", "summary", "latest", "releases"]

    def get_latest(self, obj):
        latest = obj.latest()
        return latest.version if latest else None
```

- [ ] **Step 4: views** — `server/registry/views.py`:

```python
from rest_framework.generics import RetrieveAPIView
from rest_framework.exceptions import NotFound
from .models import Package
from .serializers import PackageSerializer, ReleaseSerializer


class PackageDetail(RetrieveAPIView):
    serializer_class = PackageSerializer
    lookup_field = "name"
    queryset = Package.objects.all()


class ReleaseDetail(RetrieveAPIView):
    serializer_class = ReleaseSerializer

    def get_object(self):
        try:
            pkg = Package.objects.get(name=self.kwargs["name"])
            return pkg.releases.get(version=self.kwargs["version"])
        except (Package.DoesNotExist, Package.releases.rel.related_model.DoesNotExist):
            raise NotFound()
```

(If the `except` tuple is awkward, use `except Exception: raise NotFound()` — but a test must still
exercise the 404 branch, which `test_unknown_version_404` does.)

- [ ] **Step 5: urls** — `server/registry/urls.py`:

```python
from django.urls import path
from .views import PackageDetail, ReleaseDetail

urlpatterns = [
    path("packages/<slug:name>/", PackageDetail.as_view()),
    path("packages/<slug:name>/<str:version>/", ReleaseDetail.as_view()),
]
```

`server/napserver/urls.py`:

```python
from django.contrib import admin
from django.urls import path, include
from django.conf import settings
from django.conf.urls.static import static

urlpatterns = [
    path("admin/", admin.site.urls),
    path("api/v1/", include("registry.urls")),
] + static(settings.MEDIA_URL, document_root=settings.MEDIA_ROOT)
```

- [ ] **Step 6: test** — `cd server && python manage.py test registry.tests.test_api -v2` → PASS (5 tests).

- [ ] **Step 7: Commit** — `git add server && git commit -m "feat(server): REST package + release detail endpoints"`

### Task A4: Admin + `pack_bundle` command — TDD

**Files:** Modify `server/registry/admin.py`; create `management/__init__.py`,
`management/commands/__init__.py`, `management/commands/pack_bundle.py`, `tests/test_pack.py`.

- [ ] **Step 1: Write the failing test** — `server/registry/tests/test_pack.py`:

```python
import os, tempfile, zipfile
from django.test import TestCase
from django.core.management import call_command
from registry.models import Release


class PackBundleTest(TestCase):
    def test_pack_dir_creates_store_zip_release(self):
        d = tempfile.mkdtemp()
        with open(os.path.join(d, "hello.nxe"), "wb") as f:
            f.write(b"\x4eXE0fake")
        call_command("pack_bundle", d, "--name", "hello", "--version", "1.0.0",
                     "--kind", "app", "--deps", "")
        rel = Release.objects.get(package__name="hello", version="1.0.0")
        self.assertEqual(rel.package.kind, "app")
        rel.archive.open("rb")
        with zipfile.ZipFile(rel.archive) as z:
            self.assertEqual(z.namelist(), ["hello.nxe"])
            for info in z.infolist():
                self.assertEqual(info.compress_type, zipfile.ZIP_STORED)

    def test_pack_with_deps(self):
        d = tempfile.mkdtemp()
        open(os.path.join(d, "x.nxe"), "wb").close()
        call_command("pack_bundle", d, "--name", "x", "--version", "1.0.0",
                     "--kind", "app", "--deps", "libnw,libc")
        self.assertEqual(Release.objects.get(package__name="x").deps, ["libnw", "libc"])
```

- [ ] **Step 2: Run to verify it fails** — FAIL: Unknown command 'pack_bundle'.

- [ ] **Step 3: command** — create the two empty `__init__.py`, then
`server/registry/management/commands/pack_bundle.py`:

```python
import io, os, zipfile
from django.core.files.base import ContentFile
from django.core.management.base import BaseCommand
from registry.models import Package, Release


class Command(BaseCommand):
    help = "Pack a directory into a STORE zip and create a Release."

    def add_arguments(self, p):
        p.add_argument("directory")
        p.add_argument("--name", required=True)
        p.add_argument("--version", required=True)
        p.add_argument("--kind", default="app", choices=["app", "sys", "lib"])
        p.add_argument("--summary", default="")
        p.add_argument("--deps", default="", help="comma-separated package names")

    def handle(self, *a, **o):
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as z:
            root = o["directory"]
            for dirpath, _, files in os.walk(root):
                for fn in sorted(files):
                    full = os.path.join(dirpath, fn)
                    z.write(full, os.path.relpath(full, root))
        deps = [d for d in o["deps"].split(",") if d]
        pkg, _ = Package.objects.update_or_create(
            name=o["name"], defaults={"kind": o["kind"], "summary": o["summary"]})
        rel, _ = Release.objects.get_or_create(package=pkg, version=o["version"])
        rel.deps = deps
        rel.archive.save(f"{o['name']}-{o['version']}.zip", ContentFile(buf.getvalue()))
        self.stdout.write(self.style.SUCCESS(
            f"packed {pkg.name}@{rel.version} ({rel.size} bytes, sha256={rel.sha256[:12]})"))
```

- [ ] **Step 4: admin** — `server/registry/admin.py`:

```python
from django.contrib import admin
from .models import Package, Release


class ReleaseInline(admin.TabularInline):
    model = Release
    extra = 1
    readonly_fields = ("sha256", "size", "created_at")


@admin.register(Package)
class PackageAdmin(admin.ModelAdmin):
    list_display = ("name", "kind", "summary")
    inlines = [ReleaseInline]


@admin.register(Release)
class ReleaseAdmin(admin.ModelAdmin):
    list_display = ("package", "version", "size", "sha256", "created_at")
    readonly_fields = ("sha256", "size", "created_at")
```

- [ ] **Step 5: test** — `cd server && python manage.py test registry -v2` → PASS (all).

- [ ] **Step 6: Commit** — `git add server && git commit -m "feat(server): admin + pack_bundle STORE-zip command"`

### Task A5: Server 100% coverage gate

**Files:** Modify `server/requirements.txt`; create `server/.coveragerc`, `server/registry/tests/test_admin.py` (+ any tests needed to close gaps).

- [ ] **Step 1: Add coverage + config** — append `coverage>=7.0` to requirements, `pip install -r requirements.txt`. `server/.coveragerc`:

```ini
[run]
source = registry
omit = registry/migrations/*, registry/tests/*, registry/apps.py, registry/__init__.py

[report]
show_missing = True
fail_under = 100
```

- [ ] **Step 2: Measure** — `cd server && coverage run --rcfile=.coveragerc manage.py test registry && coverage report --rcfile=.coveragerc` → read missing lines.

- [ ] **Step 3: Close gaps** — likely `admin.py` registration. Add `server/registry/tests/test_admin.py`:

```python
from django.contrib import admin
from django.test import TestCase
from registry.models import Package, Release


class AdminTest(TestCase):
    def test_models_registered(self):
        self.assertIn(Package, admin.site._registry)
        self.assertIn(Release, admin.site._registry)

    def test_release_inline_present(self):
        pa = admin.site._registry[Package]
        self.assertTrue(any(i.model is Release for i in pa.inlines))
```

If `coverage` still flags lines (e.g. an unused branch), add a focused test asserting that behavior.
Do not add `# pragma: no cover` to dodge real logic.

- [ ] **Step 4: Verify gate** — rerun Step 2 command → `TOTAL ... 100%`, exit 0.

- [ ] **Step 5: Commit** — `git add server && git commit -m "test(server): 100% coverage gate"`

---

# PHASE B — `napcore` (pure `no_std`, host-tested to 100%)

`napcore` is `#![cfg_attr(not(test), no_std)]`: `no_std` for the device, `std` under `cargo test`.
Uses only `core`+`alloc`. Holds ALL logic. B2–B5 are pure codecs (no `Sys`). B6–B10 build the `Sys`
seam + install/db/cli/net logic, each tested with `FakeSys`. B11 enforces the coverage gate.

**Coverage tool:** `cargo install cargo-llvm-cov` + `rustup component add llvm-tools-preview`.
Gate: `cargo llvm-cov -p napcore --fail-under-lines 100`.

### Task B1: Workspace + napcore skeleton

**Files:** Create `client/Cargo.toml`, `client/rust-toolchain.toml`, `client/i686-nanos.json`,
`client/napcore/Cargo.toml`, `client/napcore/src/lib.rs`.

- [ ] **Step 1:** `client/Cargo.toml`:

```toml
[workspace]
resolver = "2"
members = ["napcore", "nap"]
```

`client/rust-toolchain.toml`:

```toml
[toolchain]
channel = "nightly"
components = ["rust-src", "llvm-tools-preview"]
```

Copy target spec: `cp ~/Projects/NanOS/user/rust/i686-nanos.json ~/Projects/nano-packages/client/i686-nanos.json`

`client/napcore/Cargo.toml`:

```toml
[package]
name = "napcore"
version = "0.1.0"
edition = "2021"

[lib]
path = "src/lib.rs"
```

`client/napcore/src/lib.rs`:

```rust
#![cfg_attr(not(test), no_std)]
extern crate alloc;

pub mod sha256;
pub mod zip;
pub mod json;
pub mod http;
pub mod sys;
pub mod net;
pub mod db;
pub mod install;
pub mod cli;
#[cfg(test)]
pub mod testsys;
```

- [ ] **Step 2:** create each `src/*.rs` with a `// placeholder` so `mod` resolves; `cd client && cargo build -p napcore` → PASS.

- [ ] **Step 3: Commit** — `git add client && git commit -m "feat(client): workspace + napcore skeleton"`

### Task B2: sha256 — TDD

(unchanged — pure function) `client/napcore/src/sha256.rs`. Test vectors: `sha256_hex(b"")` =
`e3b0c442…b855`, `sha256_hex(b"abc")` = `ba7816bf…15ad`. Implement standard FIPS 180-4 SHA-256
returning `[u8;32]` + a hex helper. Add a third test (`b"abc"` repeated >64 bytes to exercise the
multi-block path).

- [ ] Steps: write tests → `cargo test -p napcore sha256` FAIL → implement (see spec/reference
  implementation) → PASS → commit `feat(client): napcore sha256`.

```rust
//! SHA-256 (FIPS 180-4).
pub fn sha256(data: &[u8]) -> [u8; 32] { /* standard impl; see plan history / any reference */ unimplemented!() }
pub fn sha256_hex(data: &[u8]) -> alloc::string::String {
    let d = sha256(data); let mut s = alloc::string::String::with_capacity(64);
    for b in d.iter() {
        s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        s.push(char::from_digit((b & 0xf) as u32, 16).unwrap());
    }
    s
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn empty(){assert_eq!(sha256_hex(b""),"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");}
    #[test] fn abc(){assert_eq!(sha256_hex(b"abc"),"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");}
    #[test] fn multiblock(){ let v=alloc::vec![b'a';100]; assert_eq!(sha256_hex(&v).len(),64);}
}
```

The implementer MUST write the full FIPS algorithm (K constants, message schedule, compression) —
it is deterministic and the two NIST vectors prove correctness.

### Task B3: ZIP-STORE reader — TDD

`client/napcore/src/zip.rs` — `pub struct Entry { pub name: String, pub data: Vec<u8> }` and
`pub fn read_store_zip(buf: &[u8]) -> Result<Vec<Entry>, &'static str>`. Parse EOCD (sig
`0x06054b50`, scan backwards), walk the central directory (sig `0x02014b50`), reject any entry with
method ≠ 0, follow each entry's local header (sig `0x04034b50`, 30-byte fixed + name + extra) to the
stored bytes, copy them out. Errors as `&'static str` on truncation/bad-sig/non-store.

Tests (build real STORE zips on the host with `std` under cfg(test)): two-file zip round-trips name
+ bytes; a DEFLATE entry (method=8) → `Err`; truncated buffer → `Err`; empty/too-small → `Err`. Aim
every error branch is hit (needed for 100%).

- [ ] Steps: tests FAIL → implement → PASS → commit `feat(client): napcore ZIP-STORE reader`.

### Task B4: JSON parser — TDD

`client/napcore/src/json.rs` — `pub enum Json { Null, Bool(bool), Num(i64), Str(String),
Arr(Vec<Json>), Obj(Vec<(String,Json)>) }` with `get(&self,&str)`, `as_str`, `as_arr`; and
`pub fn parse(&str) -> Result<Json,&'static str>` (recursive descent: objects, arrays, strings with
escapes, integers, true/false/null). Tests: parse the registry response shape; every error branch
(`{bad`, trailing data, bad escape, unterminated string, bad array/object separator, eof) for 100%.

- [ ] Steps: tests FAIL → implement → PASS → commit `feat(client): napcore JSON parser`.

### Task B5: HTTP request/response codec — TDD

`client/napcore/src/http.rs` — `pub struct Response { pub status: u16, pub body: Vec<u8> }`;
`pub fn build_get(path,host)->String` (GET … HTTP/1.0, Host, User-Agent, Connection: close, CRLFCRLF);
`pub fn parse_response(&[u8])->Result<Response,&'static str>` (split at first CRLFCRLF, read status
code from the first line). Tests: build_get shape; 200 with body; 404; and error branches
(no header end; bad status token; non-utf8 header) for 100%.

- [ ] Steps: tests FAIL → implement → PASS → commit `feat(client): napcore HTTP codec`.

### Task B6: `Sys` trait + `FakeSys` test double

**Files:** `client/napcore/src/sys.rs` (the trait, as defined in the header), `client/napcore/src/testsys.rs` (`#[cfg(test)]`).

- [ ] **Step 1:** put the `Sys` trait verbatim from the header into `sys.rs`.

- [ ] **Step 2:** implement `FakeSys` in `testsys.rs` — an in-memory filesystem + a scriptable socket.
  It must let tests: seed files, assert files written, queue HTTP responses keyed by request path,
  capture stdout/stderr. Suggested shape:

```rust
//! In-memory Sys for host tests. Files live in a RefCell<BTreeMap<String,Vec<u8>>>; the "network"
//! is a scripted map from request path -> raw HTTP response bytes; each connect()/send() records
//! the path so recv() can replay the matching canned response.
use core::cell::RefCell;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use crate::sys::Sys;

pub struct FakeSys {
    pub files: RefCell<BTreeMap<String, Vec<u8>>>,
    pub dirs: RefCell<Vec<String>>,
    pub links: RefCell<Vec<(String, String)>>,   // (target, linkpath)
    pub env: RefCell<BTreeMap<String, String>>,
    pub responses: RefCell<BTreeMap<String, Vec<u8>>>, // path -> raw HTTP response
    pub sockets: RefCell<BTreeMap<i32, SockState>>,    // fd -> state
    pub next_fd: RefCell<i32>,
    pub stdout: RefCell<Vec<u8>>,
    pub stderr: RefCell<Vec<u8>>,
    pub fail_connect: RefCell<bool>,
}
pub struct SockState { pub req: Vec<u8>, pub resp: Vec<u8>, pub rpos: usize }

impl FakeSys {
    pub fn new() -> Self { /* all empty, next_fd = 3 */ }
    pub fn with_response(&self, path: &str, raw: &[u8]) { self.responses.borrow_mut().insert(path.to_string(), raw.to_vec()); }
    // helper: build a canned "200 OK" + json/body
}

impl Sys for FakeSys {
    // read_file/write_file/mkdir/unlink/symlink/rename operate on the maps.
    // tcp_connect: if fail_connect -> Err; else alloc fd, store empty SockState, return fd.
    // sock_send: append to that fd's req; when the request contains a full "...\r\n\r\n",
    //   parse the path from the GET line and load self.responses[path] into resp.
    // sock_recv: copy next chunk from resp[rpos..]; return 0 at EOF.
    // getenv/out/err read the maps/buffers.
}
```

- [ ] **Step 3:** unit tests for `FakeSys` itself (write→read round trip; connect/send/recv replay; a
  scripted GET returns the canned bytes). These also push `testsys.rs` toward coverage — but since
  `testsys` is `#[cfg(test)]` it is excluded from the gate's `source`; still, test it so install/net
  tests build on a trusted fake.

- [ ] **Step 4: Commit** — `feat(client): Sys trait + FakeSys test double`.

### Task B7: `net::http_get<S: Sys>` — TDD

**Files:** `client/napcore/src/net.rs`.

- [ ] **Step 1: tests** (using FakeSys): a scripted 200 returns parsed `Response{status:200,body}`;
  connect failure → `Err`; `split_base("http://10.0.2.2:8000")` → `("10.0.2.2",8000)`;
  `split_base("http://h")` → `("h",80)`; `split_base("https://x")` → `Err`; bad port → `Err`.

- [ ] **Step 2: implement**:

```rust
//! HTTP/1.0 GET over a Sys socket: connect, send the whole request, drain to EOF, parse.
use alloc::string::String;
use alloc::vec::Vec;
use crate::sys::Sys;
use crate::http::{build_get, parse_response, Response};

pub fn http_get<S: Sys>(sys: &S, ip: &str, port: u16, path: &str, host: &str)
    -> Result<Response, &'static str> {
    let fd = sys.tcp_connect(ip, port)?;
    let req = build_get(path, host);
    let rb = req.as_bytes();
    let mut sent = 0;
    while sent < rb.len() {
        let n = sys.sock_send(fd, &rb[sent..]);
        if n <= 0 { sys.sock_close(fd); return Err("net: send failed"); }
        sent += n as usize;
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = sys.sock_recv(fd, &mut tmp);
        if n < 0 { sys.sock_close(fd); return Err("net: recv failed"); }
        if n == 0 { break; }
        buf.extend_from_slice(&tmp[..n as usize]);
    }
    sys.sock_close(fd);
    parse_response(&buf)
}

pub fn split_base(base: &str) -> Result<(String, u16), &'static str> {
    let rest = base.strip_prefix("http://").ok_or("net: only http://")?;
    let hostport = rest.split('/').next().unwrap_or(rest);
    if let Some((h, p)) = hostport.split_once(':') {
        Ok((String::from(h), p.parse::<u16>().map_err(|_| "net: bad port")?))
    } else { Ok((String::from(hostport), 80)) }
}
```

  Make FakeSys exercise the send-loop short-write and a recv error branch so every line is covered.

- [ ] **Step 3: PASS → Commit** — `feat(client): napcore net::http_get over Sys`.

### Task B8: `db` (installed-DB + path helpers)<S: Sys> — TDD

**Files:** `client/napcore/src/db.rs`. Paths: `DB_DIR="/disks/main/nanos/var/nap"`,
`DB_PATH="…/installed.json"`.

- [ ] **Step 1: tests** (FakeSys): `serialize`→`load` round-trips records (name/version/kind/files/deps);
  `mkdirs("/a/b/c")` calls `mkdir` for `/a`,`/a/b`,`/a/b/c`; `load` on absent/garbage/non-utf8 file → `[]`;
  `save` writes `installed.json.tmp` then renames to `installed.json` (assert tmp gone, real present);
  `write_file`/`read_file` round trip; `find` hit/miss.

- [ ] **Step 2: implement** `pub struct Record { name, version, kind, files: Vec<String>, deps: Vec<String> }`
  (all `String`), plus:
  - `mkdirs<S: Sys>(sys,&str)` — split on `/`, `sys.mkdir` each prefix.
  - `write_file`/`read_file` — delegate to `sys` (thin; the loops are in RealSys, so these are just
    `sys.write_file`/`sys.read_file` calls — keep them as small wrappers OR call sys directly from
    install; simplest: install calls `sys.write_file` directly and db owns only mkdirs + (de)serialize + load/save).
  - `serialize(&[Record]) -> String` (hand-rolled JSON with an `esc`/`arr` helper).
  - `load<S: Sys>(sys) -> Vec<Record>` (read DB_PATH, `json::parse`, tolerate errors → `[]`).
  - `save<S: Sys>(sys, &[Record]) -> Result<(),&'static str>` (mkdirs DB_DIR, write tmp, rename).
  - `find<'a>(&'a [Record], &str) -> Option<&'a Record>`.

- [ ] **Step 3: PASS → Commit** — `feat(client): napcore db (installed-DB + mkdirs/save) over Sys`.

### Task B9: `install`/`remove`/`upgrade`/`list`<S: Sys> — TDD

**Files:** `client/napcore/src/install.rs`. This is the orchestration core; cover every branch.

- [ ] **Step 1: tests** (FakeSys with scripted metadata + STORE zips built in-test):
  - happy path: `install(sys,"hello",None,false,…)` GETs `/api/v1/packages/hello/`, downloads the zip
    from the release `url` path, verifies sha256, writes `/disks/main/apps/hello/hello.nxe`, creates
    symlink `/disks/main/bin/hello.nxe` → target `/apps/hello/hello.nxe`, records in DB.
  - `kind:"sys"` → file at `/disks/main/nanos/bin/…`, no symlink. `kind:"lib"` → `/disks/main/nanos/lib/…`.
  - dependency: package `a` deps `["b"]`; installing `a` installs `b` first; DB has both.
  - cycle: `a`→`b`→`a` → `Err("install: dependency cycle")`.
  - already installed same version, no `--force` → no-op (DB unchanged, message on stdout).
  - sha256 mismatch → `Err`, nothing written (assert FakeSys.files unchanged).
  - 404 → `Err("install: package not found")`; non-200 → `Err`.
  - `@version` selects a specific release; unknown version → `Err`.
  - `remove`: removes files+symlink+record; refuses if a dependent exists (no `--force`); `--force`
    removes anyway; removing absent → `Err`.
  - `upgrade(None)`: bumps a package whose `latest` differs; reports "up to date" otherwise.
  - `list`: empty → "no packages installed"; non-empty → one line per record (assert stdout bytes).

- [ ] **Step 2: implement** — port the orchestration to take `sys: &S` and call `sys.*`/`net::http_get(sys,…)`/
  `db::*` instead of raw FFI. Key helpers (all pure, fully testable):
  - `repo_base<S>(sys)` — `sys.getenv("NAP_REPO")` else read `/disks/main/nanos/config/nap.conf`
    (via `sys.read_file`) else `"http://10.0.2.2:8000"`.
  - `fetch_meta<S>(sys,name) -> Result<Meta,…>` — GET, parse JSON into `Meta{kind,latest,releases}`.
  - `pick(&Meta, Option<&str>) -> Option<&Release>`.
  - `target(kind,name,fname) -> (String, Option<(String,String)>)` — the path map + optional
    `(symlink_vfs_path, partition-relative target)`; symlink only for the entry `"<name>.nxe"`.
  - `install/remove/upgrade/list` as in the spec, with download-verify-then-write ordering and
    rollback (unlink written files on a mid-write error).

- [ ] **Step 3: PASS → Commit** — `feat(client): napcore install/remove/upgrade/list over Sys`.

### Task B10: `cli`<S: Sys> — TDD

**Files:** `client/napcore/src/cli.rs`. `pub fn run<S: Sys>(sys:&S, args:&[String]) -> i32`.
(arg parsing from a `&[String]` so it is host-testable; the `nap` crate converts argv → `Vec<String>`.)

- [ ] **Step 1: tests** (FakeSys): no args → usage on stderr, returns 2; `["nap","list"]` → 0;
  `["nap","install","hello"]` happy → 0 and DB has hello; `["nap","install"]` (missing name) →
  message + 1; `["nap","remove","x"]` not installed → 1; unknown command → 1;
  `["nap","install","doom@1.0.0"]` parses name+version; `--force` flag recognized;
  `["nap","upgrade"]` and `["nap","upgrade","hello"]` dispatch correctly.

- [ ] **Step 2: implement** dispatch (split `name@version`, detect `--force`, `db::load`, match
  command, map `Result<(),&str>` → exit code, printing errors via `sys.err`).

- [ ] **Step 3: PASS → Commit** — `feat(client): napcore cli dispatch over Sys`.

### Task B11: 100% coverage gate for napcore

- [ ] **Step 1:** `cd client && cargo llvm-cov -p napcore --summary-only` → read uncovered lines.
- [ ] **Step 2:** add focused tests until every line in `sha256/zip/json/http/sys/net/db/install/cli`
  is covered. `sys.rs` is just a trait (no bodies). `testsys.rs` is `#[cfg(test)]` (not counted).
- [ ] **Step 3:** `cargo llvm-cov -p napcore --fail-under-lines 100` → exit 0.
- [ ] **Step 4: Commit** — `test(client): napcore 100% line coverage gate`.

---

# PHASE C — Device crate `nap` (thin) + NanOS build integration

`nap` contains NO logic — only `RealSys` (FFI passthroughs), the allocator/panic handler, and `main`
wiring argv → `napcore::cli::run`. Not unit-tested; verified by Phase D. Needs nightly Rust +
`rust-src` (`rustup toolchain install nightly && rustup component add rust-src --toolchain nightly`).

### Task C1: `nap` crate — RealSys + main

**Files:** `client/nap/Cargo.toml`, `client/nap/src/lib.rs`, `client/nap/src/nanos.rs`.

- [ ] **Step 1:** `client/nap/Cargo.toml`:

```toml
[package]
name = "nap"
version = "0.1.0"
edition = "2021"

[lib]
path = "src/lib.rs"
crate-type = ["staticlib"]

[dependencies]
napcore = { path = "../napcore" }

[profile.release]
panic = "abort"
opt-level = "z"
[profile.dev]
panic = "abort"
```

- [ ] **Step 2:** `client/nap/src/nanos.rs` — allocator over `malloc`, panic=abort, the libc `extern`
  block (open/close/read/write/mkdir/unlink/rename/symlink, socket/connect/send/recv/close,
  inet_addr/htons, getenv), and `pub struct RealSys;` implementing `napcore::sys::Sys`. Each method is
  one FFI call (the read/write byte loops and the sockaddr_in build live here — the only untested
  code). Constants `AF_INET=2, SOCK_STREAM=1, O_*`. `#[repr(C)] struct SockAddrIn{...}` as in the
  header. `RealSys::out/err` = `write(1/2,…)`. Pattern reference: `~/Projects/NanOS/user/rust/rustform/src/nanos.rs`.

- [ ] **Step 3:** `client/nap/src/lib.rs`:

```rust
#![no_std]
#![no_main]
extern crate alloc;
mod nanos;

use alloc::string::String;
use alloc::vec::Vec;

#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    let sys = nanos::RealSys;
    let mut args: Vec<String> = Vec::new();
    unsafe {
        for i in 0..argc as isize {
            let p = *argv.offset(i);
            let mut len = 0isize; while *p.offset(len) != 0 { len += 1; }
            let slice = core::slice::from_raw_parts(p, len as usize);
            args.push(String::from(core::str::from_utf8(slice).unwrap_or("")));
        }
    }
    napcore::cli::run(&sys, &args)
}
```

- [ ] **Step 4: cross-build**:

```bash
rustup toolchain install nightly && rustup component add rust-src llvm-tools-preview --toolchain nightly
cd ~/Projects/nano-packages/client/nap
cargo +nightly build -Z build-std=core,alloc -Z json-target-spec --target ../i686-nanos.json --release
```
Expected: PASS → `client/nap/target/i686-nanos/release/libnap.a`.

- [ ] **Step 5: Commit** — `feat(client): thin nap device crate (RealSys + main)`.

### Task C2: NanOS Makefile integration

**Files:** Modify `~/Projects/NanOS/Makefile` (work on a NanOS feature branch).

- [ ] **Step 1:** append ` nap` to `USER_PROGS=` (line ~525) and `SYS_PROGS=` (line ~550).
- [ ] **Step 2:** after the `rustform.nxe` rule (~687) add:

```makefile
# nap: NanOS package manager (Rust). Cross-built no_std staticlib from the nano-packages repo
# (NAP_CLIENT), linked dynamically against libc.ndl like rustform. CLI-only (no GUI libs).
NAP_CLIENT ?= $(HOME)/Projects/nano-packages/client
NAP_LIB    := $(NAP_CLIENT)/nap/target/i686-nanos/release/libnap.a
.PHONY: nap-lib
nap-lib:
	cd $(NAP_CLIENT)/nap && cargo +nightly build -Z build-std=core,alloc -Z json-target-spec \
	  --target ../i686-nanos.json --release
$(NAP_LIB): nap-lib
$(BINFOLDER)nap.nxe: $(DYN_GLUE) $(NAP_LIB) $(BINFOLDER)libc.ndl.a $(BINFOLDER)libc.ndl $(MKNX)
	$(LD) -nostdlib -Wl,--emit-relocs -T user/nx.ld -o $(BINFOLDER)nap.elf \
	  $(DYN_GLUE) $(NAP_LIB) $(BINFOLDER)libc.ndl.a -lgcc
	$(MKNX) $(BINFOLDER)nap.elf $@ --need libc.ndl
```

- [ ] **Step 3:** `cd ~/Projects/NanOS && make image && make run`; in shell `nap` → prints the usage
  banner on stderr and exits 2 (proves toolchain → link → mknx → load → `napcore::cli::run` all work).
- [ ] **Step 4: Commit (NanOS repo)** — `build: nap.nxe (Rust pkg manager) via NAP_CLIENT hook`.

---

# PHASE D — End-to-end integration & persistence proof

### Task D1: Publish a real test package

- [ ] **Step 1:** `mkdir -p /tmp/hellopkg && cp ~/Projects/NanOS/bin/free.nxe /tmp/hellopkg/hello.nxe`
- [ ] **Step 2:** `cd server && python manage.py migrate && python manage.py pack_bundle /tmp/hellopkg hello 1.0.0 --kind app --deps "" && python manage.py runserver 0.0.0.0:8000` (name and version are positional)
- [ ] **Step 3:** `curl -s http://127.0.0.1:8000/api/v1/packages/hello/ | python -m json.tool` → name=hello, one release, url, 64-char sha256, size>0.

### Task D2: E2E install on NanOS (QEMU) + persistence

- [ ] **Step 1:** with the server running, `cd ~/Projects/NanOS && make image && make run`.
- [ ] **Step 2:** in NanOS: `nap install hello` → "installed hello@1.0.0"; `nap list` → `hello 1.0.0 (app)`; `hello` runs.
- [ ] **Step 3:** reboot QEMU → `nap list` still lists hello; `hello` still runs (persistence proof).
- [ ] **Step 4:** `nap install hello` → "already installed"; `nap remove hello` → "removed"; `nap list` → empty.
- [ ] **Step 5:** capture serial/QEMU output → `docs/e2e-2026-06-13.txt`; commit.

### Task D3: README

- [ ] **Step 1:** `README.md` — overview, `server/` quickstart (venv, migrate, pack_bundle, runserver),
  `client/` build note (built by NanOS Makefile via `NAP_CLIENT`; `cargo llvm-cov` for coverage),
  command reference, links to spec + this plan.
- [ ] **Step 2: Commit** — `docs: top-level README`.

---

## Self-Review notes (addressed)

- **Spec coverage:** install/remove/list/upgrade (B9/B10/D2), versions (`@version`, `pick`), deps
  recursion + cycle guard (B9), STORE zip (B3 + pack_bundle A4), server-side metadata (A3), sha256
  verify (B9 + B2), download-then-write + rollback (B9), `/disks/main` paths + symlink target
  convention (B9 `target`), config/env repo (B9 `repo_base`), HTTP-only (B7). All mapped.
- **Coverage mandate:** server gate (A5), napcore gate (B11). Device shim (C1) excluded — E2E (D2).
- **Out of scope (spec §7):** no TLS, no search/update/index, no DEFLATE, no signatures, no version
  constraints. None planned.
- **Type consistency:** `Sys` trait methods identical across sys.rs/testsys.rs/net/db/install/cli +
  RealSys. `db::Record{name,version,kind,files,deps}`, `http::Response{status,body}`,
  `zip::Entry{name,data}`, `cli::run(&S,&[String])->i32` used consistently.
- **Known follow-ups:** `getenv`/DNS deferred (numeric IP only); `latest` ordered by `created_at`
  (server decides), matching the spec's "upgrade compares to server latest".
