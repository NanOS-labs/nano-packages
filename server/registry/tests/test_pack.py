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
