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

    def test_save_without_archive_does_not_crash(self):
        pkg = Package.objects.create(name="noarch", kind="lib")
        rel = Release.objects.create(package=pkg, version="0.1.0")  # no archive
        rel.refresh_from_db()
        self.assertEqual(rel.sha256, "")
        self.assertEqual(rel.size, 0)
