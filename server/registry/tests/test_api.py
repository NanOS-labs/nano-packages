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
        data = ReleaseSerializer(self.r1).data
        self.assertTrue(data["url"].endswith(".zip"))
