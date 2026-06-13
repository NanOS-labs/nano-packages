# nap Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build `nap` — a brew-style package manager for NanOS: a Rust `no_std` client (`nap.nxe`) that installs ZIP packages over HTTP from a Django+sqlite registry, persisting to the read-write ext disk.

**Architecture:** Two subsystems in one repo. (1) `server/` — Django + DRF + sqlite registry serving package metadata (JSON) + STORE zips. (2) `client/` — a Cargo workspace: `napcore` (pure `no_std` logic — sha256, ZIP-STORE reader, JSON parser, HTTP response parser — host-testable) and `nap` (the `no_std` staticlib with the libc FFI, networking, install DB and orchestration, cross-built to `nap.nxe`). NanOS's Makefile builds the client via a `NAP_CLIENT` hook, mirroring the existing `rustform` rule.

**Tech Stack:** Django 5 + djangorestframework + sqlite; Rust (`no_std`, `core`+`alloc`, target `i686-nanos.json`, `cargo -Z build-std`); NanOS libc.ndl (BSD sockets + POSIX file I/O); `mknx` → `.nxe`.

**Spec:** `docs/specs/2026-06-13-nap-design.md`. Read it first.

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
├── napserver/{settings.py,urls.py,wsgi.py,__init__.py}
├── registry/
│   ├── models.py                    Package, Release (sha256/size auto in save())
│   ├── serializers.py               DRF serializers (release url/sha256/size/deps)
│   ├── views.py                     package detail + release detail (read-only)
│   ├── urls.py
│   ├── admin.py                     upload zips + metadata
│   ├── management/commands/pack_bundle.py   dir -> STORE zip -> Release
│   └── tests/{test_models.py,test_api.py,test_pack.py}
└── requirements.txt

client/
├── Cargo.toml                       [workspace] members = napcore, nap
├── i686-nanos.json                  copied from NanOS user/rust/i686-nanos.json
├── rust-toolchain.toml              nightly (build-std needs it)
├── napcore/
│   ├── Cargo.toml
│   └── src/{lib.rs,sha256.rs,zip.rs,json.rs,http.rs}    pure no_std, host-testable
└── nap/
    ├── Cargo.toml                   crate-type = ["staticlib"]
    └── src/{lib.rs,nanos.rs,net.rs,db.rs,install.rs,cli.rs}

(NanOS repo, modified):
~/Projects/NanOS/Makefile            add NAP_CLIENT hook + nap.nxe rule; add `nap` to USER_PROGS+SYS_PROGS
```

---

# PHASE A — Server (Django + DRF + sqlite)

The server is independently testable (pytest/Django runner + curl). Build it first.

### Task A1: Scaffold the Django project

**Files:**
- Create: `server/requirements.txt`, `server/manage.py`, `server/napserver/*`, `server/registry/*`

- [ ] **Step 1: Create requirements and project**

```bash
cd ~/Projects/nano-packages/server
python3 -m venv .venv && . .venv/bin/activate
cat > requirements.txt <<'EOF'
Django>=5.0,<6.0
djangorestframework>=3.15
EOF
pip install -r requirements.txt
django-admin startproject napserver .
python manage.py startapp registry
```

- [ ] **Step 2: Register apps + media in `server/napserver/settings.py`**

Add to `INSTALLED_APPS`: `"rest_framework"`, `"registry"`. Append at end of file:

```python
import os
MEDIA_URL = "/media/"
MEDIA_ROOT = os.path.join(BASE_DIR, "media")
ALLOWED_HOSTS = ["*"]   # dev only; reachable from QEMU guest at 10.0.2.2
```

- [ ] **Step 3: Commit**

```bash
cd ~/Projects/nano-packages
git add server && git commit -m "feat(server): scaffold Django + DRF project"
```

### Task A2: Models (Package, Release) with auto sha256/size — TDD

**Files:**
- Modify: `server/registry/models.py`
- Test: `server/registry/tests/test_models.py`

- [ ] **Step 1: Write the failing test**

Create `server/registry/tests/__init__.py` (empty) and `server/registry/tests/test_models.py`:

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
            archive=SimpleUploadedFile("doom-1.0.0.zip", blob),
            deps=["libnw"],
        )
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
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd server && python manage.py test registry.tests.test_models -v2`
Expected: FAIL — `ImportError` / `Package`/`Release` not defined.

- [ ] **Step 3: Implement models**

`server/registry/models.py`:

```python
import hashlib
from django.db import models

KINDS = [("app", "app"), ("sys", "sys"), ("lib", "lib")]


class Package(models.Model):
    name = models.SlugField(unique=True)
    kind = models.CharField(max_length=8, choices=KINDS, default="app")
    summary = models.CharField(max_length=200, blank=True)

    def latest(self):
        # newest by created_at; ties broken by id
        return self.releases.order_by("-created_at", "-id").first()

    def __str__(self):
        return self.name


class Release(models.Model):
    package = models.ForeignKey(Package, related_name="releases", on_delete=models.CASCADE)
    version = models.CharField(max_length=40)
    archive = models.FileField(upload_to="packages/")
    sha256 = models.CharField(max_length=64, blank=True)
    size = models.PositiveIntegerField(default=0)
    deps = models.JSONField(default=list, blank=True)   # list of package names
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

- [ ] **Step 4: Migrate and run tests**

Run: `cd server && python manage.py makemigrations registry && python manage.py test registry.tests.test_models -v2`
Expected: PASS (2 tests).

- [ ] **Step 5: Commit**

```bash
cd ~/Projects/nano-packages
git add server && git commit -m "feat(server): Package/Release models with auto sha256+size"
```

### Task A3: REST API (package detail + release detail) — TDD

**Files:**
- Create: `server/registry/serializers.py`, `server/registry/views.py`, `server/registry/urls.py`
- Modify: `server/napserver/urls.py`
- Test: `server/registry/tests/test_api.py`

- [ ] **Step 1: Write the failing test**

`server/registry/tests/test_api.py`:

```python
from django.core.files.uploadedfile import SimpleUploadedFile
from rest_framework.test import APITestCase
from registry.models import Package, Release


class ApiTest(APITestCase):
    def setUp(self):
        self.pkg = Package.objects.create(name="doom", kind="app", summary="game")
        self.r1 = Release.objects.create(package=self.pkg, version="1.0.0",
            archive=SimpleUploadedFile("doom-1.0.0.zip", b"aaa"), deps=["libnw"])
        self.r2 = Release.objects.create(package=self.pkg, version="1.2.0",
            archive=SimpleUploadedFile("doom-1.2.0.zip", b"bbbb"))

    def test_package_detail_shape(self):
        resp = self.client.get("/api/v1/packages/doom/")
        self.assertEqual(resp.status_code, 200)
        j = resp.json()
        self.assertEqual(j["name"], "doom")
        self.assertEqual(j["kind"], "app")
        self.assertEqual(j["latest"], "1.2.0")
        self.assertEqual(len(j["releases"]), 2)
        rel = next(r for r in j["releases"] if r["version"] == "1.0.0")
        self.assertEqual(rel["deps"], ["libnw"])
        self.assertEqual(rel["size"], 3)
        self.assertTrue(rel["url"].endswith(".zip"))
        self.assertEqual(len(rel["sha256"]), 64)

    def test_release_detail(self):
        resp = self.client.get("/api/v1/packages/doom/1.0.0/")
        self.assertEqual(resp.status_code, 200)
        self.assertEqual(resp.json()["version"], "1.0.0")

    def test_unknown_package_404(self):
        self.assertEqual(self.client.get("/api/v1/packages/nope/").status_code, 404)
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd server && python manage.py test registry.tests.test_api -v2`
Expected: FAIL — 404 for all (urls not wired).

- [ ] **Step 3: Implement serializers**

`server/registry/serializers.py`:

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

- [ ] **Step 4: Implement views**

`server/registry/views.py`:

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
        except Exception:
            raise NotFound()
```

- [ ] **Step 5: Wire URLs**

`server/registry/urls.py`:

```python
from django.urls import path
from .views import PackageDetail, ReleaseDetail

urlpatterns = [
    path("packages/<slug:name>/", PackageDetail.as_view()),
    path("packages/<slug:name>/<str:version>/", ReleaseDetail.as_view()),
]
```

`server/napserver/urls.py` — replace body with:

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

- [ ] **Step 6: Run tests**

Run: `cd server && python manage.py test registry.tests.test_api -v2`
Expected: PASS (3 tests).

- [ ] **Step 7: Commit**

```bash
cd ~/Projects/nano-packages
git add server && git commit -m "feat(server): REST package + release detail endpoints"
```

### Task A4: Admin + `pack_bundle` management command — TDD

**Files:**
- Modify: `server/registry/admin.py`
- Create: `server/registry/management/__init__.py`, `server/registry/management/commands/__init__.py`, `server/registry/management/commands/pack_bundle.py`
- Test: `server/registry/tests/test_pack.py`

- [ ] **Step 1: Write the failing test**

`server/registry/tests/test_pack.py`:

```python
import os, tempfile, zipfile
from django.test import TestCase
from django.core.management import call_command
from registry.models import Package, Release


class PackBundleTest(TestCase):
    def test_pack_dir_creates_store_zip_release(self):
        d = tempfile.mkdtemp()
        with open(os.path.join(d, "hello.nxe"), "wb") as f:
            f.write(b"\x4eXE0fake")
        call_command("pack_bundle", d, "--name", "hello", "--version", "1.0.0",
                     "--kind", "app", "--deps", "")
        rel = Release.objects.get(package__name="hello", version="1.0.0")
        self.assertEqual(rel.package.kind, "app")
        # every entry must be STORED (method 0), not deflated
        rel.archive.open("rb")
        with zipfile.ZipFile(rel.archive) as z:
            self.assertEqual(z.namelist(), ["hello.nxe"])
            for info in z.infolist():
                self.assertEqual(info.compress_type, zipfile.ZIP_STORED)
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd server && python manage.py test registry.tests.test_pack -v2`
Expected: FAIL — Unknown command 'pack_bundle'.

- [ ] **Step 3: Implement the command**

Create the two `__init__.py` files (empty), then `server/registry/management/commands/pack_bundle.py`:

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
        # ZIP_STORED => no compression, so the no_std client unpacks by byte copy.
        with zipfile.ZipFile(buf, "w", zipfile.ZIP_STORED) as z:
            root = o["directory"]
            for dirpath, _, files in os.walk(root):
                for fn in sorted(files):
                    full = os.path.join(dirpath, fn)
                    arc = os.path.relpath(full, root)
                    z.write(full, arc)
        deps = [d for d in o["deps"].split(",") if d]
        pkg, _ = Package.objects.update_or_create(
            name=o["name"], defaults={"kind": o["kind"], "summary": o["summary"]})
        rel, created = Release.objects.get_or_create(package=pkg, version=o["version"])
        rel.deps = deps
        rel.archive.save(f"{o['name']}-{o['version']}.zip", ContentFile(buf.getvalue()))
        self.stdout.write(self.style.SUCCESS(
            f"packed {pkg.name}@{rel.version} ({rel.size} bytes, sha256={rel.sha256[:12]}…)"))
```

- [ ] **Step 4: Implement admin**

`server/registry/admin.py`:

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

- [ ] **Step 5: Run tests**

Run: `cd server && python manage.py test registry -v2`
Expected: PASS (all server tests).

- [ ] **Step 6: Commit**

```bash
cd ~/Projects/nano-packages
git add server && git commit -m "feat(server): admin + pack_bundle STORE-zip command"
```

---

# PHASE B — Client core (`napcore`, pure `no_std`, host-tested)

`napcore` is `#![cfg_attr(not(test), no_std)]` — it compiles `no_std` for the device but `std`
under `cargo test`, so the standard test harness works. It uses only `core` + `alloc` (no FFI,
no `#[panic_handler]`, no `#[global_allocator]` — those live in the device crate `nap`).

### Task B1: Workspace + napcore skeleton

**Files:**
- Create: `client/Cargo.toml`, `client/rust-toolchain.toml`, `client/i686-nanos.json`, `client/napcore/Cargo.toml`, `client/napcore/src/lib.rs`

- [ ] **Step 1: Create workspace files**

`client/Cargo.toml`:

```toml
[workspace]
resolver = "2"
members = ["napcore", "nap"]
```

`client/rust-toolchain.toml`:

```toml
[toolchain]
channel = "nightly"
components = ["rust-src"]
```

Copy the target spec:

```bash
cp ~/Projects/NanOS/user/rust/i686-nanos.json ~/Projects/nano-packages/client/i686-nanos.json
```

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
```

- [ ] **Step 2: Verify it builds for host**

Run: `cd client && cargo build -p napcore`
Expected: PASS (empty modules — create empty files `sha256.rs`, `zip.rs`, `json.rs`, `http.rs` with `// placeholder` so `mod` resolves; they get filled in the next tasks).

- [ ] **Step 3: Commit**

```bash
cd ~/Projects/nano-packages
git add client && git commit -m "feat(client): cargo workspace + napcore skeleton"
```

### Task B2: sha256 — TDD

**Files:**
- Modify: `client/napcore/src/sha256.rs`
- Test: inline `#[cfg(test)]` in the same file.

- [ ] **Step 1: Write the failing test**

`client/napcore/src/sha256.rs`:

```rust
//! SHA-256 (FIPS 180-4) over a byte slice. Pure, no_std, alloc-free.

pub fn sha256_hex(data: &[u8]) -> alloc::string::String {
    let d = sha256(data);
    let mut s = alloc::string::String::with_capacity(64);
    for b in d.iter() {
        s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        s.push(char::from_digit((b & 0xf) as u32, 16).unwrap());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty() {
        assert_eq!(sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }
    #[test]
    fn abc() {
        assert_eq!(sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd client && cargo test -p napcore sha256`
Expected: FAIL — `sha256` function not found.

- [ ] **Step 3: Implement sha256**

Prepend to `client/napcore/src/sha256.rs` (above `sha256_hex`):

```rust
const K: [u32; 64] = [
    0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,
    0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
    0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,
    0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
    0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,
    0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
    0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,
    0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2,
];

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19];
    // padded message length
    let bitlen = (data.len() as u64).wrapping_mul(8);
    let mut msg = alloc::vec::Vec::from(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 { msg.push(0); }
    msg.extend_from_slice(&bitlen.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i*4],chunk[i*4+1],chunk[i*4+2],chunk[i*4+3]]);
        }
        for i in 16..64 {
            let s0 = w[i-15].rotate_right(7) ^ w[i-15].rotate_right(18) ^ (w[i-15] >> 3);
            let s1 = w[i-2].rotate_right(17) ^ w[i-2].rotate_right(19) ^ (w[i-2] >> 10);
            w[i] = w[i-16].wrapping_add(s0).wrapping_add(w[i-7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ ((!v[4]) & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v[7]=v[6]; v[6]=v[5]; v[5]=v[4]; v[4]=v[3].wrapping_add(t1);
            v[3]=v[2]; v[2]=v[1]; v[1]=v[0]; v[0]=t1.wrapping_add(t2);
        }
        for i in 0..8 { h[i] = h[i].wrapping_add(v[i]); }
    }
    let mut out = [0u8; 32];
    for i in 0..8 { out[i*4..i*4+4].copy_from_slice(&h[i].to_be_bytes()); }
    out
}
```

- [ ] **Step 4: Run tests**

Run: `cd client && cargo test -p napcore sha256`
Expected: PASS (2 tests).

- [ ] **Step 5: Commit**

```bash
cd ~/Projects/nano-packages
git add client && git commit -m "feat(client): napcore sha256 (FIPS test vectors)"
```

### Task B3: ZIP-STORE reader — TDD

**Files:**
- Modify: `client/napcore/src/zip.rs`

- [ ] **Step 1: Write the failing test**

`client/napcore/src/zip.rs`:

```rust
//! Minimal ZIP reader for STORED (method 0) entries only. Parses the End-Of-Central-Directory
//! record, walks the central directory, and exposes each entry's name + stored bytes.

use alloc::string::String;
use alloc::vec::Vec;

pub struct Entry {
    pub name: String,
    pub data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Build a real STORE zip on the host (std available under cfg(test)).
    fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut buf = Vec::new();
        let mut central = Vec::new();
        let mut offsets = Vec::new();
        for (name, data) in files {
            offsets.push(buf.len() as u32);
            // local file header
            buf.extend_from_slice(&[0x50,0x4b,0x03,0x04]);
            buf.extend_from_slice(&[20,0]);          // version
            buf.extend_from_slice(&[0,0]);           // flags
            buf.extend_from_slice(&[0,0]);           // method = 0 (store)
            buf.extend_from_slice(&[0,0,0,0]);       // time/date
            let crc = 0u32;                          // not validated by reader
            buf.extend_from_slice(&crc.to_le_bytes());
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes()); // comp size
            buf.extend_from_slice(&(data.len() as u32).to_le_bytes()); // uncomp size
            buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
            buf.extend_from_slice(&[0,0]);           // extra len
            buf.write_all(name.as_bytes()).unwrap();
            buf.write_all(data).unwrap();
        }
        for (i,(name,data)) in files.iter().enumerate() {
            let off = central.len();
            let _ = off;
            central.extend_from_slice(&[0x50,0x4b,0x01,0x02]);
            central.extend_from_slice(&[20,0,20,0,0,0,0,0,0,0,0,0,0,0]); // ver/flags/method/time/date
            central.extend_from_slice(&0u32.to_le_bytes());             // crc
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0,0,0,0,0,0,0,0,0,0]); // extra/comment/disk/attrs
            central.extend_from_slice(&0u32.to_le_bytes());    // ext attrs
            central.extend_from_slice(&offsets[i].to_le_bytes()); // local header offset
            central.extend_from_slice(name.as_bytes());
        }
        let cd_off = buf.len() as u32;
        let cd_size = central.len() as u32;
        buf.extend_from_slice(&central);
        // EOCD
        buf.extend_from_slice(&[0x50,0x4b,0x05,0x06]);
        buf.extend_from_slice(&[0,0,0,0]);                      // disk numbers
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
        buf.extend_from_slice(&(files.len() as u16).to_le_bytes());
        buf.extend_from_slice(&cd_size.to_le_bytes());
        buf.extend_from_slice(&cd_off.to_le_bytes());
        buf.extend_from_slice(&[0,0]);                          // comment len
        buf
    }

    #[test]
    fn reads_two_stored_files() {
        let z = make_zip(&[("doom.nxe", b"BINARY"), ("doom1.wad", b"WADDATA")]);
        let entries = read_store_zip(&z).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "doom.nxe");
        assert_eq!(entries[0].data, b"BINARY");
        assert_eq!(entries[1].name, "doom1.wad");
        assert_eq!(entries[1].data, b"WADDATA");
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd client && cargo test -p napcore zip`
Expected: FAIL — `read_store_zip` not found.

- [ ] **Step 3: Implement the reader**

Append to `client/napcore/src/zip.rs`:

```rust
fn rd_u16(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o+1]]) }
fn rd_u32(b: &[u8], o: usize) -> u32 { u32::from_le_bytes([b[o],b[o+1],b[o+2],b[o+3]]) }

/// Parse a ZIP whose entries are all STORED (method 0). Returns one `Entry` per file with the
/// raw bytes copied out. Errors (as `&'static str`) on truncation, bad signatures, or any
/// non-stored entry.
pub fn read_store_zip(buf: &[u8]) -> Result<Vec<Entry>, &'static str> {
    // find EOCD signature 0x06054b50 scanning backwards (no zip comment in our packages, but
    // scan anyway to be safe).
    if buf.len() < 22 { return Err("zip: too small"); }
    let mut eocd = None;
    let mut i = buf.len() - 22;
    loop {
        if rd_u32(buf, i) == 0x0605_4b50 { eocd = Some(i); break; }
        if i == 0 { break; }
        i -= 1;
    }
    let e = eocd.ok_or("zip: no EOCD")?;
    let count = rd_u16(buf, e + 10) as usize;
    let cd_off = rd_u32(buf, e + 16) as usize;

    let mut entries = Vec::with_capacity(count);
    let mut p = cd_off;
    for _ in 0..count {
        if p + 46 > buf.len() || rd_u32(buf, p) != 0x0201_4b50 { return Err("zip: bad central dir"); }
        let method = rd_u16(buf, p + 10);
        if method != 0 { return Err("zip: only STORE supported"); }
        let comp_size = rd_u32(buf, p + 20) as usize;
        let name_len = rd_u16(buf, p + 28) as usize;
        let extra_len = rd_u16(buf, p + 30) as usize;
        let comment_len = rd_u16(buf, p + 32) as usize;
        let lho = rd_u32(buf, p + 42) as usize;
        let name = core::str::from_utf8(&buf[p+46 .. p+46+name_len]).map_err(|_| "zip: bad name")?;
        // local header: 30 bytes fixed + name + extra; data follows.
        if lho + 30 > buf.len() || rd_u32(buf, lho) != 0x0403_4b50 { return Err("zip: bad local hdr"); }
        let l_name = rd_u16(buf, lho + 26) as usize;
        let l_extra = rd_u16(buf, lho + 28) as usize;
        let data_off = lho + 30 + l_name + l_extra;
        if data_off + comp_size > buf.len() { return Err("zip: truncated data"); }
        entries.push(Entry {
            name: String::from(name),
            data: Vec::from(&buf[data_off .. data_off + comp_size]),
        });
        p += 46 + name_len + extra_len + comment_len;
    }
    Ok(entries)
}
```

- [ ] **Step 4: Run tests**

Run: `cd client && cargo test -p napcore zip`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
cd ~/Projects/nano-packages
git add client && git commit -m "feat(client): napcore ZIP-STORE reader"
```

### Task B4: JSON parser (server response shape) — TDD

**Files:**
- Modify: `client/napcore/src/json.rs`

- [ ] **Step 1: Write the failing test**

`client/napcore/src/json.rs`:

```rust
//! A tiny recursive-descent JSON parser — enough for the registry's responses. Supports
//! objects, arrays, strings (with \" \\ \n \t \/ escapes), numbers (parsed as i64/f64-free
//! integer or kept as text), booleans, null. No float math (none needed).

use alloc::string::String;
use alloc::vec::Vec;
use alloc::boxed::Box;

#[derive(Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn get<'a>(&'a self, key: &str) -> Option<&'a Json> {
        if let Json::Obj(m) = self { m.iter().find(|(k,_)| k == key).map(|(_,v)| v) } else { None }
    }
    pub fn as_str(&self) -> Option<&str> { if let Json::Str(s) = self { Some(s) } else { None } }
    pub fn as_arr(&self) -> Option<&[Json]> { if let Json::Arr(a) = self { Some(a) } else { None } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_package_response() {
        let s = r#"{"name":"doom","kind":"app","latest":"1.2.0",
                    "releases":[{"version":"1.0.0","url":"http://h/d.zip",
                    "sha256":"ab","size":3,"deps":["libnw"]}]}"#;
        let j = parse(s).unwrap();
        assert_eq!(j.get("name").unwrap().as_str(), Some("doom"));
        assert_eq!(j.get("latest").unwrap().as_str(), Some("1.2.0"));
        let rels = j.get("releases").unwrap().as_arr().unwrap();
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].get("size").unwrap(), &Json::Num(3));
        assert_eq!(rels[0].get("deps").unwrap().as_arr().unwrap()[0].as_str(), Some("libnw"));
    }
    #[test]
    fn rejects_garbage() { assert!(parse("{bad").is_err()); }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd client && cargo test -p napcore json`
Expected: FAIL — `parse` not found.

- [ ] **Step 3: Implement the parser**

Append to `client/napcore/src/json.rs`:

```rust
struct P<'a> { b: &'a [u8], i: usize }

pub fn parse(s: &str) -> Result<Json, &'static str> {
    let mut p = P { b: s.as_bytes(), i: 0 };
    p.ws();
    let v = p.value()?;
    p.ws();
    if p.i != p.b.len() { return Err("json: trailing data"); }
    Ok(v)
}

impl<'a> P<'a> {
    fn ws(&mut self) { while self.i < self.b.len() && matches!(self.b[self.i], b' '|b'\t'|b'\n'|b'\r') { self.i += 1; } }
    fn peek(&self) -> Result<u8, &'static str> { self.b.get(self.i).copied().ok_or("json: eof") }

    fn value(&mut self) -> Result<Json, &'static str> {
        self.ws();
        match self.peek()? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => Ok(Json::Str(self.string()?)),
            b't' => { self.lit("true")?; Ok(Json::Bool(true)) }
            b'f' => { self.lit("false")?; Ok(Json::Bool(false)) }
            b'n' => { self.lit("null")?; Ok(Json::Null) }
            c if c == b'-' || c.is_ascii_digit() => self.number(),
            _ => Err("json: unexpected token"),
        }
    }

    fn lit(&mut self, kw: &str) -> Result<(), &'static str> {
        if self.b[self.i..].starts_with(kw.as_bytes()) { self.i += kw.len(); Ok(()) }
        else { Err("json: bad literal") }
    }

    fn number(&mut self) -> Result<Json, &'static str> {
        let start = self.i;
        if self.peek()? == b'-' { self.i += 1; }
        while self.i < self.b.len() && self.b[self.i].is_ascii_digit() { self.i += 1; }
        // tolerate but ignore a fractional part (we never need floats)
        if self.i < self.b.len() && self.b[self.i] == b'.' {
            self.i += 1;
            while self.i < self.b.len() && self.b[self.i].is_ascii_digit() { self.i += 1; }
        }
        let txt = core::str::from_utf8(&self.b[start..self.i]).map_err(|_| "json: num")?;
        let int_part = txt.split('.').next().unwrap();
        int_part.parse::<i64>().map(Json::Num).map_err(|_| "json: num parse")
    }

    fn string(&mut self) -> Result<String, &'static str> {
        if self.peek()? != b'"' { return Err("json: expected string"); }
        self.i += 1;
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            self.i += 1;
            match c {
                b'"' => return Ok(out),
                b'\\' => {
                    let e = self.peek()?; self.i += 1;
                    match e {
                        b'"' => out.push('"'), b'\\' => out.push('\\'), b'/' => out.push('/'),
                        b'n' => out.push('\n'), b't' => out.push('\t'), b'r' => out.push('\r'),
                        b'u' => { // skip \uXXXX -> push replacement; registry data is ASCII
                            self.i += 4; out.push('?');
                        }
                        _ => return Err("json: bad escape"),
                    }
                }
                _ => out.push(c as char),
            }
        }
    }

    fn array(&mut self) -> Result<Json, &'static str> {
        self.i += 1; // [
        let mut v = Vec::new();
        self.ws();
        if self.peek()? == b']' { self.i += 1; return Ok(Json::Arr(v)); }
        loop {
            v.push(self.value()?);
            self.ws();
            match self.peek()? { b',' => { self.i += 1; } b']' => { self.i += 1; break; } _ => return Err("json: bad array") }
        }
        Ok(Json::Arr(v))
    }

    fn object(&mut self) -> Result<Json, &'static str> {
        self.i += 1; // {
        let mut m = Vec::new();
        self.ws();
        if self.peek()? == b'}' { self.i += 1; return Ok(Json::Obj(m)); }
        loop {
            self.ws();
            let k = self.string()?;
            self.ws();
            if self.peek()? != b':' { return Err("json: expected colon"); }
            self.i += 1;
            let val = self.value()?;
            m.push((k, val));
            self.ws();
            match self.peek()? { b',' => { self.i += 1; } b'}' => { self.i += 1; break; } _ => return Err("json: bad object") }
        }
        Ok(Json::Obj(m))
    }
}
```

- [ ] **Step 4: Run tests**

Run: `cd client && cargo test -p napcore json`
Expected: PASS (2 tests).

- [ ] **Step 5: Commit**

```bash
cd ~/Projects/nano-packages
git add client && git commit -m "feat(client): napcore JSON parser"
```

### Task B5: HTTP response parser — TDD

**Files:**
- Modify: `client/napcore/src/http.rs`

- [ ] **Step 1: Write the failing test**

`client/napcore/src/http.rs`:

```rust
//! HTTP/1.0 helpers: build a GET request line and parse a raw response buffer into
//! (status_code, body). The socket send/recv lives in the device crate; this is pure parsing
//! so it is host-testable.

use alloc::string::String;
use alloc::vec::Vec;

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn builds_get() {
        let req = build_get("/api/v1/packages/doom/", "10.0.2.2");
        assert!(req.starts_with("GET /api/v1/packages/doom/ HTTP/1.0\r\n"));
        assert!(req.contains("Host: 10.0.2.2\r\n"));
        assert!(req.ends_with("\r\n\r\n"));
    }
    #[test]
    fn parses_response() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
        let r = parse_response(raw).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"{}");
    }
    #[test]
    fn non_200_status() {
        let raw = b"HTTP/1.1 404 Not Found\r\n\r\nnope";
        assert_eq!(parse_response(raw).unwrap().status, 404);
    }
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd client && cargo test -p napcore http`
Expected: FAIL — `build_get`/`parse_response` not found.

- [ ] **Step 3: Implement**

Append to `client/napcore/src/http.rs`:

```rust
pub fn build_get(path: &str, host: &str) -> String {
    let mut s = String::new();
    s.push_str("GET "); s.push_str(path); s.push_str(" HTTP/1.0\r\n");
    s.push_str("Host: "); s.push_str(host); s.push_str("\r\n");
    s.push_str("User-Agent: nap/0.1\r\n");
    s.push_str("Connection: close\r\n\r\n");
    s
}

/// Split headers from body at the first CRLFCRLF and read the status code from the status line.
pub fn parse_response(raw: &[u8]) -> Result<Response, &'static str> {
    // find \r\n\r\n
    let mut sep = None;
    let mut i = 0;
    while i + 4 <= raw.len() {
        if &raw[i..i+4] == b"\r\n\r\n" { sep = Some(i); break; }
        i += 1;
    }
    let h_end = sep.ok_or("http: no header end")?;
    let head = core::str::from_utf8(&raw[..h_end]).map_err(|_| "http: bad header utf8")?;
    let status_line = head.lines().next().ok_or("http: empty")?;
    // "HTTP/1.1 200 OK"
    let code = status_line.split_whitespace().nth(1).ok_or("http: no status")?;
    let status: u16 = code.parse().map_err(|_| "http: bad status")?;
    Ok(Response { status, body: Vec::from(&raw[h_end + 4..]) })
}
```

- [ ] **Step 4: Run tests**

Run: `cd client && cargo test -p napcore`
Expected: PASS (all napcore tests across modules).

- [ ] **Step 5: Commit**

```bash
cd ~/Projects/nano-packages
git add client && git commit -m "feat(client): napcore HTTP request build + response parse"
```

---

# PHASE C — Device crate (`nap`) + NanOS build integration

`nap` is the cross-only `no_std` staticlib: runtime (allocator over libc `malloc`, panic=abort),
FFI to libc (sockets + file I/O), the install DB, install/remove/upgrade orchestration, and CLI
dispatch. It depends on `napcore`. It is **not** host-tested (FFI to NanOS libc); it is verified by
the QEMU E2E in Phase D. Keep logic thin here — push pure logic into `napcore`.

### Task C1: nap crate skeleton + runtime (`nanos.rs`)

**Files:**
- Create: `client/nap/Cargo.toml`, `client/nap/src/lib.rs`, `client/nap/src/nanos.rs`

- [ ] **Step 1: Create the crate**

`client/nap/Cargo.toml`:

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

`client/nap/src/nanos.rs` (runtime + FFI; pattern from `~/Projects/NanOS/user/rust/rustform/src/nanos.rs`):

```rust
//! NanOS runtime for nap: a heap over the C library's malloc/free, abort-on-panic, and the raw
//! libc FFI (sockets + POSIX file I/O) resolved from libc.ndl at load time.

use core::alloc::{GlobalAlloc, Layout};
use core::panic::PanicInfo;

extern "C" {
    pub fn malloc(n: usize) -> *mut u8;
    pub fn free(p: *mut u8);
    pub fn exit(code: i32) -> !;
    // file I/O
    pub fn open(path: *const u8, flags: i32, mode: i32) -> i32;
    pub fn close(fd: i32) -> i32;
    pub fn read(fd: i32, buf: *mut u8, n: usize) -> isize;
    pub fn write(fd: i32, buf: *const u8, n: usize) -> isize;
    pub fn mkdir(path: *const u8, mode: i32) -> i32;
    pub fn unlink(path: *const u8) -> i32;
    pub fn rename(from: *const u8, to: *const u8) -> i32;
    pub fn symlink(target: *const u8, linkpath: *const u8) -> i32;
    // sockets
    pub fn socket(domain: i32, ty: i32, proto: i32) -> i32;
    pub fn connect(fd: i32, addr: *const u8, len: u32) -> i32;
    pub fn send(fd: i32, buf: *const u8, n: usize, flags: i32) -> isize;
    pub fn recv(fd: i32, buf: *mut u8, n: usize, flags: i32) -> isize;
    pub fn inet_addr(cp: *const u8) -> u32;   // dotted-quad -> network-order u32
    pub fn htons(x: u16) -> u16;
    pub fn getenv(name: *const u8) -> *const u8;
}

pub const O_RDONLY: i32 = 0;
pub const O_WRONLY: i32 = 1;
pub const O_CREAT:  i32 = 0o100;
pub const O_TRUNC:  i32 = 0o1000;
pub const AF_INET:   i32 = 2;
pub const SOCK_STREAM: i32 = 1;

struct Libc;
unsafe impl GlobalAlloc for Libc {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 { malloc(l.size().max(1)) }
    unsafe fn dealloc(&self, p: *mut u8, _l: Layout) { free(p) }
}
#[global_allocator]
static ALLOC: Libc = Libc;

#[panic_handler]
fn on_panic(_: &PanicInfo) -> ! {
    let m = b"nap: panic\n";
    unsafe { write(2, m.as_ptr(), m.len()); exit(101) }
}

/// Print a byte string to stdout (fd 1).
pub fn out(s: &[u8]) { unsafe { write(1, s.as_ptr(), s.len()); } }
/// Print a byte string to stderr (fd 2).
pub fn err(s: &[u8]) { unsafe { write(2, s.as_ptr(), s.len()); } }

/// NUL-terminate a path for a C call.
pub fn cstr(s: &str) -> alloc::vec::Vec<u8> {
    let mut v = alloc::vec::Vec::with_capacity(s.len() + 1);
    v.extend_from_slice(s.as_bytes());
    v.push(0);
    v
}
```

`client/nap/src/lib.rs`:

```rust
#![no_std]
#![no_main]
extern crate alloc;

mod nanos;
mod net;
mod db;
mod install;
mod cli;

/// Entry point. crt0 calls `main(argc, argv, envp)`.
#[no_mangle]
pub extern "C" fn main(argc: i32, argv: *const *const u8) -> i32 {
    cli::run(argc, argv)
}
```

- [ ] **Step 2: Create stubs so it compiles**

Create empty-ish `client/nap/src/{net,db,install,cli}.rs`:

```rust
// net.rs
pub fn placeholder() {}
```
(repeat a trivial line in each; they are filled in C2–C5). In `cli.rs`:
```rust
pub fn run(_argc: i32, _argv: *const *const u8) -> i32 { crate::nanos::out(b"nap 0.1\n"); 0 }
```
Add `use crate::nanos;` where needed later.

- [ ] **Step 3: Cross-build the staticlib**

Run:
```bash
cd ~/Projects/nano-packages/client/nap
cargo build -Z build-std=core,alloc -Z json-target-spec --target ../i686-nanos.json --release
```
Expected: PASS — produces `client/nap/target/i686-nanos/release/libnap.a`.

- [ ] **Step 4: Commit**

```bash
cd ~/Projects/nano-packages
git add client && git commit -m "feat(client): nap device crate skeleton + nanos runtime/FFI"
```

### Task C2: NanOS Makefile integration — `nap.nxe` builds & boots

**Files:**
- Modify: `~/Projects/NanOS/Makefile` (USER_PROGS line 525, SYS_PROGS line 550, add a `nap` build block near the `rustform` rule ~683)

- [ ] **Step 1: Add `nap` to the program lists**

In `~/Projects/NanOS/Makefile`, append ` nap` to the end of the `USER_PROGS=` line (525) and the `SYS_PROGS=` line (550).

- [ ] **Step 2: Add the build rule**

After the `rustform.nxe` rule (~line 687), add:

```makefile
# nap: NanOS package manager (Rust). Cross-built no_std staticlib from the nano-packages repo
# (NAP_CLIENT), linked dynamically against libc.ndl like rustform. CLI-only (no GUI libs).
NAP_CLIENT ?= $(HOME)/Projects/nano-packages/client
NAP_LIB    := $(NAP_CLIENT)/nap/target/i686-nanos/release/libnap.a
.PHONY: nap-lib
nap-lib:
	cd $(NAP_CLIENT)/nap && cargo build -Z build-std=core,alloc -Z json-target-spec \
	  --target ../i686-nanos.json --release
$(NAP_LIB): nap-lib
$(BINFOLDER)nap.nxe: $(DYN_GLUE) $(NAP_LIB) $(BINFOLDER)libc.ndl.a $(BINFOLDER)libc.ndl $(MKNX)
	$(LD) -nostdlib -Wl,--emit-relocs -T user/nx.ld -o $(BINFOLDER)nap.elf \
	  $(DYN_GLUE) $(NAP_LIB) $(BINFOLDER)libc.ndl.a -lgcc
	$(MKNX) $(BINFOLDER)nap.elf $@ --need libc.ndl
```

- [ ] **Step 3: Build the image and boot headless**

Run:
```bash
cd ~/Projects/NanOS && make image && make run
```
In NanOS shell: `nap`
Expected: prints `nap 0.1` (from the C1 stub `cli::run`). This proves the toolchain, link, mknx, and load path all work.

- [ ] **Step 4: Commit (NanOS repo)**

```bash
cd ~/Projects/NanOS
git add Makefile && git commit -m "build: nap.nxe (Rust pkg manager) via NAP_CLIENT hook"
```

### Task C3: Networking (`net.rs`) — HTTP GET over BSD sockets

**Files:**
- Modify: `client/nap/src/net.rs`

- [ ] **Step 1: Implement `http_get`**

`client/nap/src/net.rs`:

```rust
//! Blocking HTTP/1.0 GET over a BSD socket. Connects to (ip_dotted, port), sends the request
//! built by napcore::http, drains the socket to EOF, and returns the parsed response.

use alloc::vec::Vec;
use alloc::string::String;
use crate::nanos::*;
use napcore::http::{build_get, parse_response, Response};

#[repr(C)]
struct SockAddrIn { sin_family: u16, sin_port: u16, sin_addr: u32, sin_zero: [u8; 8] }

/// GET http://{ip}:{port}{path}. `host_header` is what to put in the Host: line.
pub fn http_get(ip: &str, port: u16, path: &str, host_header: &str) -> Result<Response, &'static str> {
    unsafe {
        let fd = socket(AF_INET, SOCK_STREAM, 0);
        if fd < 0 { return Err("net: socket failed"); }
        let ipc = cstr(ip);
        let addr = SockAddrIn {
            sin_family: AF_INET as u16,
            sin_port: htons(port),
            sin_addr: inet_addr(ipc.as_ptr()),
            sin_zero: [0; 8],
        };
        if connect(fd, &addr as *const _ as *const u8, 16) < 0 {
            close(fd); return Err("net: connect failed");
        }
        let req = build_get(path, host_header);
        let rb = req.as_bytes();
        let mut sent = 0;
        while sent < rb.len() {
            let n = send(fd, rb[sent..].as_ptr(), rb.len() - sent, 0);
            if n <= 0 { close(fd); return Err("net: send failed"); }
            sent += n as usize;
        }
        let mut buf: Vec<u8> = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = recv(fd, tmp.as_mut_ptr(), tmp.len(), 0);
            if n < 0 { close(fd); return Err("net: recv failed"); }
            if n == 0 { break; }
            buf.extend_from_slice(&tmp[..n as usize]);
        }
        close(fd);
        parse_response(&buf)
    }
}

/// Parse a "http://ip:port" base + a path into (ip, port). MVP: numeric IP only.
pub fn split_base(base: &str) -> Result<(String, u16), &'static str> {
    let rest = base.strip_prefix("http://").ok_or("net: only http://")?;
    let hostport = rest.split('/').next().unwrap_or(rest);
    if let Some((h, p)) = hostport.split_once(':') {
        let port = p.parse::<u16>().map_err(|_| "net: bad port")?;
        Ok((String::from(h), port))
    } else {
        Ok((String::from(hostport), 80))
    }
}
```

- [ ] **Step 2: Cross-build to check it compiles**

Run:
```bash
cd ~/Projects/nano-packages/client/nap
cargo build -Z build-std=core,alloc -Z json-target-spec --target ../i686-nanos.json --release
```
Expected: PASS.

- [ ] **Step 3: Commit**

```bash
cd ~/Projects/nano-packages
git add client && git commit -m "feat(client): net.rs HTTP GET over BSD sockets"
```

### Task C4: Install DB (`db.rs`) + filesystem helpers

**Files:**
- Modify: `client/nap/src/db.rs`

- [ ] **Step 1: Implement record model, read/write, and FS helpers**

`client/nap/src/db.rs`:

```rust
//! The local installed-package database at /disks/main/nanos/var/nap/installed.json and the
//! filesystem primitives install/remove use. The DB is a JSON array of records; we serialize by
//! hand (small, fixed shape) and parse with napcore::json.

use alloc::string::String;
use alloc::vec::Vec;
use crate::nanos::*;
use napcore::json::{parse, Json};

pub const DB_DIR: &str = "/disks/main/nanos/var/nap";
pub const DB_PATH: &str = "/disks/main/nanos/var/nap/installed.json";

pub struct Record {
    pub name: String,
    pub version: String,
    pub kind: String,
    pub files: Vec<String>,   // absolute VFS paths written (incl. the link-farm symlink)
    pub deps: Vec<String>,
}

/// mkdir -p for an absolute path's directories (ignores EEXIST).
pub fn mkdirs(path: &str) {
    let bytes = path.as_bytes();
    let mut i = 1;
    while i <= bytes.len() {
        if i == bytes.len() || bytes[i] == b'/' {
            let part = &path[..i];
            let c = cstr(part);
            unsafe { mkdir(c.as_ptr(), 0o755); }   // ignore failure (already exists)
        }
        i += 1;
    }
}

/// Write a whole file (create/trunc), returning Err on any short write.
pub fn write_file(path: &str, data: &[u8]) -> Result<(), &'static str> {
    let c = cstr(path);
    unsafe {
        let fd = open(c.as_ptr(), O_WRONLY | O_CREAT | O_TRUNC, 0o755);
        if fd < 0 { return Err("db: open for write failed"); }
        let mut off = 0;
        while off < data.len() {
            let n = write(fd, data[off..].as_ptr(), data.len() - off);
            if n <= 0 { close(fd); return Err("db: write failed"); }
            off += n as usize;
        }
        close(fd);
    }
    Ok(())
}

pub fn read_file(path: &str) -> Option<Vec<u8>> {
    let c = cstr(path);
    unsafe {
        let fd = open(c.as_ptr(), O_RDONLY, 0);
        if fd < 0 { return None; }
        let mut out = Vec::new();
        let mut tmp = [0u8; 4096];
        loop {
            let n = read(fd, tmp.as_mut_ptr(), tmp.len());
            if n <= 0 { break; }
            out.extend_from_slice(&tmp[..n as usize]);
        }
        close(fd);
        Some(out)
    }
}

fn esc(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch { '"' => out.push_str("\\\""), '\\' => out.push_str("\\\\"), _ => out.push(ch) }
    }
    out.push('"');
}

fn arr(items: &[String], out: &mut String) {
    out.push('[');
    for (i, it) in items.iter().enumerate() { if i>0 { out.push(','); } esc(it, out); }
    out.push(']');
}

pub fn serialize(records: &[Record]) -> String {
    let mut s = String::from("[");
    for (i, r) in records.iter().enumerate() {
        if i > 0 { s.push(','); }
        s.push_str("{\"name\":"); esc(&r.name, &mut s);
        s.push_str(",\"version\":"); esc(&r.version, &mut s);
        s.push_str(",\"kind\":"); esc(&r.kind, &mut s);
        s.push_str(",\"files\":"); arr(&r.files, &mut s);
        s.push_str(",\"deps\":"); arr(&r.deps, &mut s);
        s.push('}');
    }
    s.push(']');
    s
}

pub fn load() -> Vec<Record> {
    let data = match read_file(DB_PATH) { Some(d) => d, None => return Vec::new() };
    let txt = match core::str::from_utf8(&data) { Ok(t) => t, Err(_) => return Vec::new() };
    let j = match parse(txt) { Ok(j) => j, Err(_) => return Vec::new() };
    let mut out = Vec::new();
    if let Some(items) = j.as_arr() {
        for it in items {
            let g = |k: &str| it.get(k).and_then(|v| v.as_str()).unwrap_or("");
            let getarr = |k: &str| it.get(k).and_then(|v| v.as_arr()).map(|a|
                a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>()
            ).unwrap_or_default();
            out.push(Record {
                name: String::from(g("name")), version: String::from(g("version")),
                kind: String::from(g("kind")), files: getarr("files"), deps: getarr("deps"),
            });
        }
    }
    out
}

/// Atomic save: write to a temp file, then rename over the real DB.
pub fn save(records: &[Record]) -> Result<(), &'static str> {
    mkdirs(DB_DIR);
    let tmp = "/disks/main/nanos/var/nap/installed.json.tmp";
    write_file(tmp, serialize(records).as_bytes())?;
    let from = cstr(tmp); let to = cstr(DB_PATH);
    if unsafe { rename(from.as_ptr(), to.as_ptr()) } < 0 { return Err("db: rename failed"); }
    Ok(())
}

pub fn find<'a>(records: &'a [Record], name: &str) -> Option<&'a Record> {
    records.iter().find(|r| r.name == name)
}
```

- [ ] **Step 2: Cross-build**

Run:
```bash
cd ~/Projects/nano-packages/client/nap
cargo build -Z build-std=core,alloc -Z json-target-spec --target ../i686-nanos.json --release
```
Expected: PASS.

- [ ] **Step 3: Commit**

```bash
cd ~/Projects/nano-packages
git add client && git commit -m "feat(client): db.rs installed-DB + fs helpers (mkdirs/write/read/save)"
```

### Task C5: Install/remove/upgrade orchestration (`install.rs`) + CLI (`cli.rs`)

**Files:**
- Modify: `client/nap/src/install.rs`, `client/nap/src/cli.rs`

- [ ] **Step 1: Implement `install.rs`**

`client/nap/src/install.rs`:

```rust
//! Orchestration: fetch metadata, resolve deps depth-first, download+verify+unpack, record in DB.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use crate::nanos::{out, err};
use crate::{db, net};
use napcore::json::{parse, Json};
use napcore::sha256::sha256_hex;
use napcore::zip::read_store_zip;

const DEFAULT_REPO: &str = "http://10.0.2.2:8000";

fn repo_base() -> String {
    let key = db::read_file("/disks/main/nanos/config/nap.conf");
    if let Some(bytes) = key {
        if let Ok(t) = core::str::from_utf8(&bytes) {
            let t = t.trim();
            if t.starts_with("http://") { return t.to_string(); }
        }
    }
    String::from(DEFAULT_REPO)
}

struct Release { version: String, url: String, sha256: String, deps: Vec<String> }
struct Meta { kind: String, latest: String, releases: Vec<Release> }

fn fetch_meta(name: &str) -> Result<Meta, &'static str> {
    let base = repo_base();
    let (ip, port) = net::split_base(&base)?;
    let mut path = String::from("/api/v1/packages/");
    path.push_str(name); path.push('/');
    let resp = net::http_get(&ip, port, &path, &ip)?;
    if resp.status == 404 { return Err("install: package not found"); }
    if resp.status != 200 { return Err("install: server error"); }
    let txt = core::str::from_utf8(&resp.body).map_err(|_| "install: bad json utf8")?;
    let j = parse(txt)?;
    let kind = j.get("kind").and_then(|v| v.as_str()).unwrap_or("app").to_string();
    let latest = j.get("latest").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut releases = Vec::new();
    if let Some(arr) = j.get("releases").and_then(|v| v.as_arr()) {
        for r in arr {
            let g = |k: &str| r.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
            let deps = r.get("deps").and_then(|v| v.as_arr()).map(|a|
                a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
            releases.push(Release { version: g("version"), url: g("url"), sha256: g("sha256"), deps });
        }
    }
    Ok(Meta { kind, latest, releases })
}

fn pick<'a>(meta: &'a Meta, want: Option<&str>) -> Option<&'a Release> {
    let v = want.unwrap_or(&meta.latest);
    meta.releases.iter().find(|r| r.version == v)
}

/// Targets for a file `fname` of a package `name` of the given kind. Returns (vfs_write_path,
/// optional (symlink_vfs_path, symlink_target_string)).
fn target(kind: &str, name: &str, fname: &str) -> (String, Option<(String, String)>) {
    match kind {
        "sys" => (alloc::format!("/disks/main/nanos/bin/{}", fname), None),
        "lib" => (alloc::format!("/disks/main/nanos/lib/{}", fname), None),
        _ => {
            let path = alloc::format!("/disks/main/apps/{}/{}", name, fname);
            // create the link-farm symlink only for the entry binary <name>.nxe
            let link = if fname == alloc::format!("{}.nxe", name) {
                Some((alloc::format!("/disks/main/bin/{}.nxe", name),
                      alloc::format!("/apps/{}/{}.nxe", name, name)))
            } else { None };
            (path, link)
        }
    }
}

/// Install `name` (optionally @version), recursing into deps. `inflight` guards cycles.
pub fn install(name: &str, version: Option<&str>, force: bool,
               records: &mut Vec<db::Record>, inflight: &mut Vec<String>) -> Result<(), &'static str> {
    if inflight.iter().any(|n| n == name) { return Err("install: dependency cycle"); }
    let meta = fetch_meta(name)?;
    let rel = pick(&meta, version).ok_or("install: version not found")?;

    if let Some(existing) = db::find(records, name) {
        if existing.version == rel.version && !force {
            out(b"nap: "); out(name.as_bytes()); out(b" already installed\n");
            return Ok(());
        }
    }

    inflight.push(name.to_string());
    // Deps first (each dep is a package name; take latest).
    for dep in rel.deps.iter() {
        if db::find(records, dep).is_none() {
            install(dep, None, false, records, inflight)?;
        }
    }
    inflight.retain(|n| n != name);

    // Download fully into RAM, verify sha256 BEFORE touching disk.
    out(b"nap: downloading "); out(name.as_bytes()); out(b"\n");
    let (ip, port) = net::split_base(&repo_base())?;
    // url is absolute (http://ip:port/media/..); reuse its path part.
    let path = rel.url.strip_prefix("http://")
        .and_then(|s| s.find('/').map(|i| &s[i..])).ok_or("install: bad url")?;
    let resp = net::http_get(&ip, port, path, &ip)?;
    if resp.status != 200 { return Err("install: archive download failed"); }
    if sha256_hex(&resp.body) != rel.sha256 { return Err("install: sha256 mismatch"); }

    let entries = read_store_zip(&resp.body)?;
    let mut written: Vec<String> = Vec::new();
    for e in entries.iter() {
        let (dst, link) = target(&meta.kind, name, &e.name);
        // parent dir
        if let Some(slash) = dst.rfind('/') { db::mkdirs(&dst[..slash]); }
        if let Err(why) = db::write_file(&dst, &e.data) {
            // rollback partial files
            for w in written.iter() { let c = crate::nanos::cstr(w); unsafe { crate::nanos::unlink(c.as_ptr()); } }
            return Err(why);
        }
        written.push(dst.clone());
        if let Some((lpath, ltarget)) = link {
            db::mkdirs("/disks/main/bin");
            let lp = crate::nanos::cstr(&lpath);
            unsafe { crate::nanos::unlink(lp.as_ptr()); }   // replace if dangling
            let tg = crate::nanos::cstr(&ltarget);
            if unsafe { crate::nanos::symlink(tg.as_ptr(), lp.as_ptr()) } >= 0 {
                written.push(lpath);
            }
        }
    }

    records.retain(|r| r.name != name);   // replace existing record on upgrade/reinstall
    records.push(db::Record {
        name: name.to_string(), version: rel.version.clone(), kind: meta.kind.clone(),
        files: written, deps: rel.deps.clone(),
    });
    db::save(records)?;
    out(b"nap: installed "); out(name.as_bytes()); out(b"@"); out(rel.version.as_bytes()); out(b"\n");
    Ok(())
}

pub fn remove(name: &str, force: bool, records: &mut Vec<db::Record>) -> Result<(), &'static str> {
    if db::find(records, name).is_none() { return Err("nap: not installed"); }
    if !force {
        let dependents: Vec<&String> = records.iter()
            .filter(|r| r.name != name && r.deps.iter().any(|d| d == name))
            .map(|r| &r.name).collect();
        if !dependents.is_empty() { return Err("nap: other packages depend on this (use --force)"); }
    }
    if let Some(rec) = db::find(records, name) {
        for f in rec.files.iter() { let c = crate::nanos::cstr(f); unsafe { crate::nanos::unlink(c.as_ptr()); } }
    }
    records.retain(|r| r.name != name);
    db::save(records)?;
    out(b"nap: removed "); out(name.as_bytes()); out(b"\n");
    Ok(())
}

pub fn upgrade(name: Option<&str>, records: &mut Vec<db::Record>) -> Result<(), &'static str> {
    let names: Vec<String> = match name {
        Some(n) => alloc::vec![n.to_string()],
        None => records.iter().map(|r| r.name.clone()).collect(),
    };
    for n in names.iter() {
        let meta = fetch_meta(n)?;
        let cur = db::find(records, n).map(|r| r.version.clone()).unwrap_or_default();
        if meta.latest != cur {
            let mut inflight = Vec::new();
            install(n, None, true, records, &mut inflight)?;
        } else {
            out(n.as_bytes()); out(b" up to date\n");
        }
    }
    Ok(())
}

pub fn list(records: &[db::Record]) {
    if records.is_empty() { out(b"no packages installed\n"); return; }
    for r in records {
        out(r.name.as_bytes()); out(b"  "); out(r.version.as_bytes());
        out(b"  ("); out(r.kind.as_bytes()); out(b")\n");
    }
    let _ = err;   // silence unused in some builds
}
```

- [ ] **Step 2: Implement `cli.rs`**

`client/nap/src/cli.rs`:

```rust
//! Argument parsing and command dispatch. Reads argv (NUL-terminated C strings).

use alloc::string::String;
use alloc::vec::Vec;
use crate::nanos::{out, err, exit};
use crate::{db, install};

unsafe fn argv_to_vec(argc: i32, argv: *const *const u8) -> Vec<String> {
    let mut v = Vec::new();
    for i in 0..argc as isize {
        let p = *argv.offset(i);
        let mut len = 0; while *p.offset(len) != 0 { len += 1; }
        let slice = core::slice::from_raw_parts(p, len as usize);
        v.push(String::from(core::str::from_utf8(slice).unwrap_or("")));
    }
    v
}

fn split_name_version(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('@') { Some((n, v)) => (n, Some(v)), None => (arg, None) }
}

pub fn run(argc: i32, argv: *const *const u8) -> i32 {
    let args = unsafe { argv_to_vec(argc, argv) };
    if args.len() < 2 {
        err(b"usage: nap <install|remove|list|upgrade> [name[@version]] [--force]\n");
        return 2;
    }
    let force = args.iter().any(|a| a == "--force");
    let cmd = args[1].as_str();
    let mut records = db::load();
    let res: Result<(), &'static str> = match cmd {
        "install" => {
            if args.len() < 3 { Err("usage: nap install <name[@version]>") }
            else {
                let (n, v) = split_name_version(&args[2]);
                let mut inflight = Vec::new();
                install::install(n, v, force, &mut records, &mut inflight)
            }
        }
        "remove" => {
            if args.len() < 3 { Err("usage: nap remove <name>") }
            else { install::remove(&args[2], force, &mut records) }
        }
        "list" => { install::list(&records); Ok(()) }
        "upgrade" => {
            let name = args.get(2).filter(|a| !a.starts_with("--")).map(|s| s.as_str());
            install::upgrade(name, &mut records)
        }
        _ => Err("nap: unknown command"),
    };
    match res {
        Ok(()) => 0,
        Err(msg) => { err(msg.as_bytes()); err(b"\n"); 1 }
    }
}
```

- [ ] **Step 3: Cross-build**

Run:
```bash
cd ~/Projects/nano-packages/client/nap
cargo build -Z build-std=core,alloc -Z json-target-spec --target ../i686-nanos.json --release
```
Expected: PASS (no errors; warnings ok).

- [ ] **Step 4: Commit**

```bash
cd ~/Projects/nano-packages
git add client && git commit -m "feat(client): install/remove/upgrade/list orchestration + CLI"
```

---

# PHASE D — End-to-end integration & persistence proof

### Task D1: Build a real test package and serve it

**Files:**
- Create: a throwaway `hello.nxe` bundle to publish.

- [ ] **Step 1: Get a tiny .nxe to ship**

Use NanOS's existing `hello`-style binary, or copy any small built `.nxe` (e.g. `free.nxe`) from
`~/Projects/NanOS/bin/`. Make a bundle dir:

```bash
mkdir -p /tmp/hellopkg && cp ~/Projects/NanOS/bin/free.nxe /tmp/hellopkg/hello.nxe
```

- [ ] **Step 2: Run the server and publish**

```bash
cd ~/Projects/nano-packages/server
python manage.py migrate
python manage.py pack_bundle /tmp/hellopkg --name hello --version 1.0.0 --kind app --deps ""
python manage.py runserver 0.0.0.0:8000
```

- [ ] **Step 3: Verify with curl (host)**

Run: `curl -s http://127.0.0.1:8000/api/v1/packages/hello/ | python -m json.tool`
Expected: JSON with `name=hello`, one release `1.0.0`, a `url`, 64-char `sha256`, `size`>0.

- [ ] **Step 4: Commit any helper scripts**

```bash
cd ~/Projects/nano-packages
git add -A && git commit -m "test: publish hello test package (server side)" || true
```

### Task D2: E2E install on NanOS (QEMU) + persistence

**Files:** none (verification task).

- [ ] **Step 1: Rebuild image with nap and boot with the server running**

With `runserver 0.0.0.0:8000` alive on the host:
```bash
cd ~/Projects/NanOS && make image && make run
```

- [ ] **Step 2: Install inside NanOS**

In the NanOS shell:
```
nap install hello
nap list
hello
```
Expected: `nap: downloading hello` → `nap: installed hello@1.0.0`; `nap list` shows `hello  1.0.0  (app)`; running `hello` executes the shipped binary (free.nxe's output). Files exist at `/disks/main/apps/hello/hello.nxe` and symlink `/disks/main/bin/hello.nxe`.

- [ ] **Step 3: Prove persistence across reboot**

Reboot QEMU (`make run` again, or reset). In the shell:
```
nap list
hello
```
Expected: `hello` still listed and runnable — proving the install persisted to the ext disk
(the whole point: writable ext + JBD2).

- [ ] **Step 4: Negative + remove paths**

```
nap install hello
nap remove hello
nap list
```
Expected: second install → `already installed`; `remove` → `removed hello`; `list` → `no packages installed`; `/disks/main/bin/hello.nxe` gone.

- [ ] **Step 5: Commit a short E2E log to docs**

```bash
cd ~/Projects/nano-packages
# capture serial/QEMU output into docs/e2e-2026-06-13.txt, then:
git add -A && git commit -m "test(e2e): nap install/list/remove + reboot persistence verified" || true
```

### Task D3: README + spec/plan cross-links

**Files:**
- Create: `README.md`

- [ ] **Step 1: Write a top-level README**

`README.md`: one-paragraph overview (nap = NanOS package manager), the `server/` quickstart
(venv, migrate, pack_bundle, runserver), the `client/` build note (built by NanOS Makefile via
`NAP_CLIENT`), the command reference (`install/remove/list/upgrade`), and links to
`docs/specs/2026-06-13-nap-design.md` and this plan.

- [ ] **Step 2: Commit**

```bash
cd ~/Projects/nano-packages
git add README.md && git commit -m "docs: top-level README (server + client quickstart)"
```

---

## Self-Review notes (addressed)

- **Spec coverage:** install/remove/list/upgrade (C5/D2), versions (`@version` in cli, `pick`),
  deps resolution (install recursion, A2 `deps`), STORE zip (B3 + pack_bundle A4), server-side
  metadata (A3), sha256 verify (C5 + B2), atomic download-then-write + rollback (C5), `/disks/main`
  paths + symlink target convention (C5 `target`), config/env repo (install `repo_base`), HTTP-only
  (C3) — all mapped to tasks.
- **Out of scope (per spec §7):** no TLS, no search/update/index, no DEFLATE, no signatures, no
  version constraints — none planned. Good.
- **Type consistency:** `db::Record` fields (name/version/kind/files/deps) used identically in
  db.rs, install.rs, cli.rs. `napcore::http::Response{status,body}` used in net.rs + install.rs.
  `read_store_zip -> Vec<Entry{name,data}>` consumed in install.rs. Consistent.
- **Known follow-ups (not blockers):** `getaddrinfo`/DNS deferred (numeric IP only). Version
  ordering for `latest` is by `created_at` (server decides), matching the spec's "upgrade compares
  to server latest".
```
